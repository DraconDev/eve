//! Helpers: fresh Eve sessions the model starts for read-only side work.
//!
//! A helper is `eve exec --sandbox read-only` in its own session, on the
//! same model and in the same project. It starts knowing only the task it
//! was given, works at the same time as the others in its call, and hands
//! back one reply. What it read on the way stays in its own journal, so the
//! asking chat pays for the answer and not for the search.
//!
//! Read-only here is Eve's own refusal to write, run commands or reach a
//! tool server. It is not isolation: the process runs as the user.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use eve_loop::CallUsage;
use eve_mcp::McpTool;
use eve_provider::{JVal, ThinkingLevel};

pub(crate) const TOOL: &str = "tool/helpers";

/// Set on a helper to the process that started it. A helper starts no
/// helpers of its own, and stops when that process is gone.
const PARENT_ENV: &str = "EVE_HELPER_PARENT";

const MAX_TASKS: usize = 4;
const TIME_LIMIT: Duration = Duration::from_secs(600);
/// Bytes of all replies together: one tool result has room for this much.
const MAX_REPLIES: usize = 32 << 10;
/// How long a stopped helper has to settle its own journal.
const STOP_GRACE: Duration = Duration::from_secs(3);

const DESCRIPTION: &str = "Give side work to helpers: fresh sessions that can read, list and search this project but not change it or run commands. Put 1 to 4 tasks in one call; they run at the same time, and you get every answer together. Use it for a wide search across many files, for several separate questions at once, or for a second pair of eyes on finished work. Do not use it for what one or two reads would answer. A helper knows nothing of this chat, so each task must say everything: what to find out, where to look, and what to report back.";

/// The tool as the model reads it: a list, which the gate carries as text.
pub(crate) fn tool() -> McpTool {
    let schema = format!(
        r#"{{"type":"object","properties":{{"tasks":{{"type":"array","items":{{"type":"string"}},"minItems":1,"maxItems":{MAX_TASKS},"description":"One complete task for each helper."}}}},"required":["tasks"]}}"#
    );
    McpTool {
        name: TOOL.to_string(),
        description: DESCRIPTION.to_string(),
        schema: eve_provider::parse_json(schema.as_bytes()).expect("the schema is valid"),
    }
}

/// Whether this process is itself a helper.
pub(crate) fn is_helper() -> bool {
    std::env::var_os(PARENT_ENV).is_some()
}

/// Ends a helper whose asker died: nobody is left to read its answer or to
/// stop it. Does nothing in any other process.
pub(crate) fn stop_with_parent() {
    let Some(parent) = std::env::var(PARENT_ENV)
        .ok()
        .and_then(|pid| pid.parse::<i32>().ok())
    else {
        return;
    };
    std::thread::spawn(move || loop {
        let now = rustix::process::getppid().map(|pid| pid.as_raw_nonzero().get());
        if now != Some(parent) {
            std::process::exit(1);
        }
        std::thread::sleep(Duration::from_secs(1));
    });
}

/// What the asking session lends its helpers.
#[derive(Debug, Clone)]
pub(crate) struct Setup {
    pub(crate) session_root: PathBuf,
    pub(crate) provider: String,
    pub(crate) model: String,
    pub(crate) thinking: ThinkingLevel,
    /// The spending flag and what is left of the limit, in micro-dollars.
    pub(crate) budget: Option<(&'static str, u64)>,
}

/// What came back: the text for the model and what each helper was billed.
#[derive(Debug, Default)]
pub(crate) struct Answer {
    pub(crate) text: String,
    pub(crate) usage: Vec<CallUsage>,
    /// Every helper failed.
    pub(crate) failed: bool,
}

/// The tasks of one call, from the arguments as the gate carried them.
pub(crate) fn tasks(args: &[u8]) -> Result<Vec<String>, String> {
    let text = std::str::from_utf8(args).map_err(|_| "tasks must be text".to_string())?;
    let args = eve_mcp::server_args(&tool(), text);
    let doc = eve_provider::parse_json_floats(args.as_bytes())
        .map_err(|_| "tasks must be a list of text".to_string())?;
    let tasks: Vec<String> = match doc.get("tasks") {
        Some(JVal::Str(one)) => vec![one.trim().to_string()],
        Some(JVal::Arr(items)) => items
            .iter()
            .filter_map(|item| item.as_str().map(|task| task.trim().to_string()))
            .collect(),
        _ => Vec::new(),
    };
    if tasks.is_empty() || tasks.iter().any(String::is_empty) {
        return Err("tasks must be a list of text, one complete task for each helper".to_string());
    }
    if tasks.len() > MAX_TASKS {
        return Err(format!(
            "at most {MAX_TASKS} helpers work at once; got {}",
            tasks.len()
        ));
    }
    Ok(tasks)
}

fn prompt(task: &str) -> String {
    format!(
        "You are a helper to another session. You can read, list and search this project; you cannot change it or run commands, so do not try. \
         Do exactly the task below and nothing more. Your reply goes back to that session, which sees none of your steps: \
         give the findings with file paths and line numbers, say how sure you are, and say plainly what you could not find or check.\n\n\
         Task: {task}"
    )
}

struct Running {
    child: Child,
    root: PathBuf,
    /// Set once it has ended: did it end by itself, in time?
    ended: Option<bool>,
}

/// Named as the session folder's own rules ask: a file they do not know would
/// close the asking session.
fn reply_file(root: &Path) -> PathBuf {
    root.join("reply.cache")
}

/// A new session folder under the asking session's `helpers/`.
fn new_root(session_root: &Path) -> Result<PathBuf, String> {
    let all = session_root.join("helpers");
    std::fs::create_dir_all(&all)
        .map_err(|error| format!("cannot create {}: {error}", all.display()))?;
    for number in 1..10_000 {
        let root = all.join(number.to_string());
        match std::fs::create_dir(&root) {
            Ok(()) => return Ok(root),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("cannot create {}: {error}", root.display())),
        }
    }
    Err("this chat has used up its helpers".to_string())
}

fn start(setup: &Setup, project: &Path, prompt: &str, share: usize) -> Result<Running, String> {
    use std::os::unix::process::CommandExt as _;
    let root = new_root(&setup.session_root)?;
    let reply = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(reply_file(&root))
        .map_err(|error| format!("cannot save a helper's reply: {error}"))?;
    let program = std::env::current_exe().map_err(|error| format!("cannot find Eve: {error}"))?;
    let mut command = Command::new(program);
    command
        .current_dir(project)
        // A helper asks nobody anything and is no web run of its own.
        .env_remove("EVE_WEB_UI_APPROVAL")
        .env_remove("EVE_WEB_PROFILE_ID")
        .env_remove("EVE_WEB_ASK")
        .env(PARENT_ENV, std::process::id().to_string())
        .args(["exec", "--format", "final-json", "--sandbox", "read-only"])
        .arg("--session-root")
        .arg(&root)
        .args(["--provider", &setup.provider, "--model", &setup.model]);
    if setup.thinking != ThinkingLevel::Off {
        command.args(["--thinking", &setup.thinking.to_string()]);
    }
    if let Some((flag, left)) = setup.budget {
        let each = left / share as u64;
        command.args([
            flag,
            &format!("{}.{:06}", each / 1_000_000, each % 1_000_000),
        ]);
    }
    let child = command
        .arg("--")
        .arg(prompt)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(reply)
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("a helper did not start: {error}"))?;
    Ok(Running {
        child,
        root,
        ended: None,
    })
}

fn signal(running: &Running, signal: rustix::process::Signal) {
    let group = rustix::process::Pid::from_child(&running.child);
    let _ = rustix::process::kill_process_group(group, signal);
}

/// Asks every helper still working to stop, then makes sure.
fn stop_all(all: &mut [Running]) {
    use rustix::process::Signal;
    let left = |all: &mut [Running]| {
        all.iter_mut()
            .filter_map(|running| match running.ended {
                None => Some(matches!(running.child.try_wait(), Ok(None))),
                Some(_) => None,
            })
            .filter(|working| *working)
            .count()
    };
    for running in all.iter().filter(|running| running.ended.is_none()) {
        signal(running, Signal::TERM);
    }
    let started = Instant::now();
    while left(all) > 0 && started.elapsed() < STOP_GRACE {
        std::thread::sleep(Duration::from_millis(20));
    }
    for running in all.iter_mut().filter(|running| running.ended.is_none()) {
        if !matches!(running.child.try_wait(), Ok(Some(_))) {
            signal(running, Signal::KILL);
            let _ = running.child.kill();
            let _ = running.child.wait();
        }
        running.ended = Some(false);
    }
}

/// What one helper's own journal says it was billed, as one record.
fn billed(root: &Path) -> Option<CallUsage> {
    let segments = root.join("segments");
    let id = eve_core::segments::existing_session_in_dir(&segments)?;
    let mut sum: Option<CallUsage> = None;
    let _ = eve_core::segments::replay_session_dir(&segments, &id, |item| {
        if let eve_core::journal::ReplayItem::Record(record) = &item {
            let event = record.event();
            if event.kind == eve_core::EventKind::Usage {
                if let Some(one) = CallUsage::parse(&String::from_utf8_lossy(&event.payload)) {
                    match sum.as_mut() {
                        None => sum = Some(one),
                        Some(sum) => {
                            sum.prompt_tokens += one.prompt_tokens;
                            sum.completion_tokens += one.completion_tokens;
                            sum.total_tokens += one.total_tokens;
                            sum.cache_read_tokens += one.cache_read_tokens;
                            sum.cache_write_tokens += one.cache_write_tokens;
                            sum.latency_ms += one.latency_ms;
                            sum.attempts += one.attempts;
                            // One unpriced round leaves the total unknown.
                            sum.cost_usd_micro = sum
                                .cost_usd_micro
                                .zip(one.cost_usd_micro)
                                .map(|(all, one)| all + one);
                        }
                    }
                }
            }
        }
        true
    });
    sum
}

/// A finished helper's answer, or why it has none.
fn reply(running: &Running) -> Result<String, String> {
    if running.ended == Some(false) {
        return Err(format!(
            "it was stopped after {} minutes",
            TIME_LIMIT.as_secs() / 60
        ));
    }
    let text = std::fs::read_to_string(reply_file(&running.root)).unwrap_or_default();
    let doc = eve_provider::parse_json_floats(text.trim().as_bytes())
        .map_err(|_| "it ended without a result".to_string())?;
    let said = |key: &str| {
        doc.get(key)
            .and_then(JVal::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };
    match (said("reply"), said("error")) {
        (Some(reply), None) => Ok(reply),
        (_, Some(error)) => Err(error),
        (None, None) => Err("it said nothing".to_string()),
    }
}

fn cut(text: &str, most: usize) -> String {
    if text.len() <= most {
        return text.to_string();
    }
    let mut end = most;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[…the rest of this answer was cut]", &text[..end])
}

/// What a set of fresh sessions said, in the order they were asked.
pub(crate) struct Replies {
    pub(crate) said: Vec<Result<String, String>>,
    pub(crate) usage: Vec<CallUsage>,
    pub(crate) stopped: bool,
}

/// Asks one fresh read-only session per prompt, all at the same time, and
/// waits for them. `stop` is asked while they work; a stop ends them all.
pub(crate) fn ask(
    setup: &Setup,
    project: &Path,
    prompts: &[String],
    stop: &mut dyn FnMut() -> bool,
) -> Result<Replies, String> {
    let mut all: Vec<Running> = Vec::new();
    for prompt in prompts {
        match start(setup, project, prompt, prompts.len()) {
            Ok(running) => all.push(running),
            Err(error) => {
                stop_all(&mut all);
                return Err(error);
            }
        }
    }
    let started = Instant::now();
    let mut stopped = false;
    while all.iter().any(|running| running.ended.is_none()) {
        for running in all.iter_mut().filter(|running| running.ended.is_none()) {
            match running.child.try_wait() {
                Ok(None) => {}
                Ok(Some(_)) => running.ended = Some(true),
                Err(_) => running.ended = Some(false),
            }
        }
        if stop() {
            stopped = true;
            stop_all(&mut all);
        } else if started.elapsed() >= TIME_LIMIT {
            stop_all(&mut all);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(Replies {
        said: all.iter().map(reply).collect(),
        usage: all
            .iter()
            .filter_map(|running| billed(&running.root))
            .collect(),
        stopped,
    })
}

/// Runs one tool call's tasks and puts the answers together for the model.
pub(crate) fn run(
    setup: &Setup,
    project: &Path,
    tasks: &[String],
    stop: &mut dyn FnMut() -> bool,
) -> Result<Answer, String> {
    let prompts: Vec<String> = tasks.iter().map(|task| prompt(task)).collect();
    let replies = ask(setup, project, &prompts, stop)?;
    let mut answer = Answer {
        usage: replies.usage,
        failed: replies.stopped || replies.said.iter().all(Result::is_err),
        ..Answer::default()
    };
    if replies.stopped {
        answer.text = "cancelled".to_string();
        return Ok(answer);
    }
    for (index, (said, task)) in replies.said.iter().zip(tasks).enumerate() {
        let title: String = task.split_whitespace().collect::<Vec<_>>().join(" ");
        let title: String = title.chars().take(100).collect();
        let text = match said {
            Ok(text) => cut(text, MAX_REPLIES / tasks.len()),
            Err(error) => format!("This helper failed: {error}"),
        };
        if index > 0 {
            answer.text.push_str("\n\n");
        }
        answer
            .text
            .push_str(&format!("[helper {}: {title}]\n{text}", index + 1));
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tasks_read_as_the_gate_carries_them() {
        let read = |sent: &str| tasks(eve_mcp::gate_args(&tool(), sent).as_bytes());
        assert_eq!(
            read(r#"{"tasks":["find a"," find b "]}"#).expect("reads"),
            ["find a", "find b"]
        );
        // A model that sends one task without the list still gets a helper.
        assert_eq!(read(r#"{"tasks":"find a"}"#).expect("reads"), ["find a"]);
        assert!(read(r#"{"tasks":[]}"#).is_err());
        assert!(read(r#"{"tasks":["a",""]}"#).is_err());
        assert!(read(r#"{"tasks":["a","b","c","d","e"]}"#).is_err());
    }

    #[test]
    fn the_catalog_takes_the_tool() {
        let descriptor = eve_mcp::descriptor("x", &tool());
        assert_eq!(descriptor.description, DESCRIPTION, "nothing was cut");
    }

    #[test]
    fn a_long_answer_is_cut_on_a_character() {
        let long = "é".repeat(10);
        assert!(cut(&long, 5).starts_with("éé\n[…"));
        assert_eq!(cut("short", 5), "short");
    }
}
