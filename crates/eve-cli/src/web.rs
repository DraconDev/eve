#[cfg(target_os = "linux")]
pub(crate) mod adapter;
mod board;
mod harness;
mod images;
mod mentions;
mod trace;

use crate::repo::changes as repo_changes;
use crate::web_state::{
    agents_json, configure_provider, extensions_json, json_string, load_project_data, models_json,
    mutate_profiles, mutate_sources, parse_session_policy, profiles_json, project_files_json,
    project_prefs_json, project_sources_json, project_trust, prompt_model, read_project_file,
    save_session_policy, search_workspace, servers_action, servers_json, session_prefs_json,
    set_session_model, settle_turn_boundary, update_prefs, validate_model_id, SearchProject,
};
use eve_core::inbox::{self, InboxMessage, UI_ANSWER_FILE, UI_FILE};
use eve_core::{Sequence, SessionId};
use eve_fanout::read_workers;
use eve_frontend::{events_json::event_to_json, Capability, FrontendHello, FrontendKind, Session};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{IsTerminal, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct Runs {
    next: u64,
    entries: BTreeMap<(String, String), Run>,
}

struct Run {
    board: Option<Arc<board::Binding>>,
    id: u64,
    started: std::time::Instant,
    child: Option<Child>,
    /// When the child was seen to exit with its result still being read.
    exited: Option<std::time::Instant>,
    state: &'static str,
    outbox_offset: u64,
    answered: Answered,
    session_dir: PathBuf,
    active_policy: &'static str,
    desired_policy: Option<&'static str>,
    result: std::sync::mpsc::Receiver<FinalResult>,
    outcome: FinalResult,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct PendingApproval {
    qid: String,
    scope: String,
    tool: String,
    detail: String,
    destructive: bool,
    reason: String,
    raw: String,
    /// A question for the user, with nothing to approve.
    question: Option<crate::ask::Question>,
}

impl PendingApproval {
    fn to_json(&self) -> String {
        format!(
            r#"{{"qid":{},"scope":{},"tool":{},"detail":{},"destructive":{},"reason":{},"raw":{}}}"#,
            json_string(&self.qid),
            json_string(&self.scope),
            json_string(&self.tool),
            json_string(&self.detail),
            self.destructive,
            json_string(&self.reason),
            json_string(&self.raw),
        )
    }
}

#[derive(Default, Debug, Clone)]
struct FinalResult {
    outcome: Option<&'static str>,
    category: Option<&'static str>,
    start: Option<u64>,
    end: Option<u64>,
}

// Drain even oversized replies. The journal owns the text. Only forward
// typed metadata, never arbitrary stderr, provider payloads or local paths.
fn read_result(mut stream: impl Read) -> FinalResult {
    const LIMIT: u64 = 2 * 1024 * 1024;
    let mut bytes = Vec::new();
    if stream
        .by_ref()
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() as u64 > LIMIT
    {
        let _ = std::io::copy(&mut stream, &mut std::io::sink());
        return FinalResult::default();
    }
    let Ok(doc) = eve_provider::parse_json(&bytes) else {
        return FinalResult::default();
    };
    let field = |key| doc.get(key).and_then(eve_provider::JVal::as_str);
    if field("schema") != Some("eve/final-result-v0") {
        return FinalResult::default();
    }
    let (outcome, category) = match field("outcome") {
        Some("completed") => ("completed", None),
        Some("partial") => ("partial", Some("output_limit")),
        Some("cancelled") => ("cancelled", None),
        Some("failed") => {
            let error = field("error").unwrap_or_default().to_ascii_lowercase();
            let category = if error.starts_with("the goal is not met")
                || error.starts_with("the work could not be checked")
            {
                "goal"
            } else if error.contains(crate::open_help::STRAY) {
                "stray_file"
            } else if error.contains(crate::open_help::DAMAGED) {
                "damaged"
            } else if error.contains("session kernel lock held")
                || error.contains("locked")
                || error.contains("already open")
                || error.contains("in use")
            {
                "session_locked"
            } else if error.contains("longer than the model takes") {
                "too_long"
            } else if error.contains("provider")
                || error.contains("login")
                || error.contains("credential")
            {
                "provider"
            } else if field("session_id").is_none() {
                "startup"
            } else {
                "execution"
            };
            ("failed", Some(category))
        }
        _ => return FinalResult::default(),
    };
    FinalResult {
        outcome: Some(outcome),
        category,
        start: doc.get("event_start").and_then(eve_provider::JVal::as_u64),
        end: doc.get("event_end").and_then(eve_provider::JVal::as_u64),
    }
}

fn stored_policy(path: &Path) -> &'static str {
    match eve_core::session_state::load(path) {
        Ok(None) => "allow-explicit",
        Ok(Some(state)) => match state.approval_default.as_str() {
            "allow-explicit" => "allow-explicit",
            "ask" | "allow" => "ask",
            _ => "deny",
        },
        Err(_) => "ask",
    }
}

impl Run {
    fn receipt(&self, pending: Option<&PendingApproval>) -> String {
        let approval = pending
            .filter(|pending| pending.question.is_none())
            .map(PendingApproval::to_json)
            .unwrap_or_else(|| "null".into());
        let question = pending
            .and_then(|pending| {
                let question = pending.question.as_ref()?;
                Some(format!(
                    r#"{{"qid":{},"ask":{}}}"#,
                    json_string(&pending.qid),
                    question.json()
                ))
            })
            .unwrap_or_else(|| "null".into());
        let goal = goal_running(&self.session_dir);
        let word = |s: Option<&str>| s.map(json_string).unwrap_or_else(|| "null".into());
        let number = |n: Option<u64>| n.map(|v| v.to_string()).unwrap_or_else(|| "null".into());
        // Both describe a run in flight. A settled run is the journal's story.
        let active = matches!(self.state, "running" | "stopping");
        let live = active
            .then(|| crate::live_text::read(&self.session_dir))
            .flatten()
            .map(|live| {
                format!(
                    r#"{{"after":{},"text":{},"clipped":{}}}"#,
                    live.after,
                    json_string(&live.text),
                    live.clipped
                )
            })
            .unwrap_or_else(|| "null".into());
        let elapsed =
            active.then(|| u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX));
        format!(
            r#"{{"run":{},"state":"{}","elapsed_ms":{},"live":{live},"pending_approval":{approval},"pending_question":{question},"goal":{goal},"active_policy":{},"next_policy":{},"outcome":{},"category":{},"event_start":{},"event_end":{}}}"#,
            self.id,
            self.state,
            number(elapsed),
            json_string(self.active_policy),
            word(
                self.desired_policy
                    .filter(|&next| next != self.active_policy)
            ),
            word(self.outcome.outcome),
            word(self.outcome.category),
            number(self.outcome.start),
            number(self.outcome.end)
        )
    }

    fn interrupt(&mut self) -> Result<(), Failure> {
        // A reaped child's process id may already belong to something else.
        let child = self
            .child
            .as_ref()
            .filter(|_| self.exited.is_none())
            .ok_or((409, "Already finished"))?;
        rustix::process::kill_process(
            rustix::process::Pid::from_child(child),
            rustix::process::Signal::INT,
        )
        .map_err(|_| (409, "Could not interrupt run"))?;
        self.state = "stopping";
        Ok(())
    }

    fn poll(&mut self) {
        let Some(child) = &mut self.child else { return };
        if let Ok(Some(status)) = child.try_wait() {
            // The reader normally delivers before wait. A long reply on a busy
            // machine can take longer to parse, and a completed run must not
            // be called failed for that, so later polls ask again. The grace
            // is bounded in case another process inherited a writer.
            let exited = *self.exited.get_or_insert_with(std::time::Instant::now);
            self.outcome = match self.result.recv_timeout(Duration::from_millis(100)) {
                Ok(outcome) => outcome,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                    if exited.elapsed() < RESULT_GRACE =>
                {
                    return;
                }
                Err(_) => FinalResult::default(),
            };
            self.child = None;
            self.state = match self.outcome.outcome {
                _ if self.board.is_some() && self.state == "stopping" => "interrupted",
                Some("partial") => "partial",
                Some("cancelled") => "interrupted",
                Some("completed") if status.success() => "completed",
                _ if self.state == "stopping" => "interrupted",
                _ => "failed",
            };
            if let Some(policy) = self.desired_policy.take() {
                if save_session_policy(&self.session_dir, policy).is_err() {
                    self.outcome.category = Some("policy_save");
                    self.state = "failed";
                }
            }
            self.active_policy = stored_policy(&self.session_dir);
        }
    }
}

fn parse_confirm_body(qid: &str, body: &str) -> PendingApproval {
    let trimmed = body.trim();
    let (without_risk, destructive) = match trimmed.strip_suffix(" [destructive]") {
        Some(rest) => (rest, true),
        None => (trimmed, false),
    };
    let (scope, rest) = if let Some(after) =
        without_risk.strip_prefix("y allow for this session / n deny: allow ")
    {
        ("Allow for this session", after)
    } else if let Some(after) = without_risk.strip_prefix("y allow once / n deny: allow ") {
        ("Allow once", after)
    } else {
        ("Allow once", without_risk)
    };
    let clean_target = rest.strip_suffix('?').unwrap_or(rest);
    let (tool, detail) = clean_target
        .split_once(' ')
        .map(|(t, d)| (t.to_string(), d.to_string()))
        .unwrap_or_else(|| ("approval".to_string(), clean_target.to_string()));
    let reason = if tool == "import" {
        "File import requires confirmation".to_string()
    } else if destructive {
        "Session policy requires approval · marked destructive".to_string()
    } else {
        "Session policy requires approval".to_string()
    };
    PendingApproval {
        qid: qid.to_string(),
        scope: scope.to_string(),
        tool,
        detail,
        destructive,
        reason,
        raw: trimmed.to_string(),
        question: None,
    }
}

/// The answers this run has already seen, read from where the last poll
/// stopped.
///
/// The answers file is append-only and grows for the life of the session, so
/// re-reading it from offset zero on every poll made each `GET /api/v0/run`
/// cost the whole history. The client polls while a run is active, four times
/// a second, from every open tab: the cost was paid on the threads that serve
/// every other route, and it grew with every approval the session ever
/// recorded. The offset and the set it produced belong to the run, exactly as
/// the request side's `outbox_offset` does.
#[derive(Default)]
struct Answered {
    offset: u64,
    tokens: BTreeSet<String>,
}

impl Answered {
    /// Reads only the answers appended since the last call.
    fn absorb(&mut self, path: &Path, session_id: &str) {
        let Ok((answers, offset)) =
            inbox::read_ui_answers_from(&path.join(UI_ANSWER_FILE), self.offset)
        else {
            return;
        };
        if offset < self.offset {
            // The file was replaced or truncated, so the offset names a byte
            // that no longer starts a record this set describes. Re-read it
            // whole on the next poll rather than trust a stale tail.
            self.offset = 0;
            self.tokens.clear();
            return;
        }
        self.offset = offset;
        for answer in answers {
            if answer.session == session_id
                && (answer.token.starts_with(crate::ask::ID_PREFIX)
                    || crate::plain::answer_words(answer.text.trim()).is_some()
                    || answer.text.trim() == crate::plain::ALLOW_THE_REST)
            {
                self.tokens.insert(answer.token);
            }
        }
    }

    fn contains(&self, token: &str) -> bool {
        self.tokens.contains(token)
    }
}

fn pending_approvals_in_outbox(
    path: &Path,
    session_id: &str,
    offset: u64,
    answered: &Answered,
) -> Vec<PendingApproval> {
    let Ok((requests, _)) = inbox::read_ui_from(&path.join(UI_FILE), offset) else {
        return Vec::new();
    };
    requests
        .into_iter()
        .filter(|req| req.session == session_id && !answered.contains(&req.token))
        .filter_map(|req| {
            let (method, body) = req.text.split_once('\n').unwrap_or((req.text.as_str(), ""));
            match method {
                "confirm" => Some(parse_confirm_body(&req.token, body)),
                crate::ask::METHOD => Some(PendingApproval {
                    qid: req.token.clone(),
                    question: Some(crate::ask::Question::read(body)?),
                    ..PendingApproval::default()
                }),
                _ => None,
            }
        })
        .collect()
}

fn run_status(host: &Host, params: &Params, stop: bool) -> Result<String, Failure> {
    let bad = (400, "Missing run coordinates");
    let project_id = params.get("project").ok_or(bad)?.clone();
    let key_name = params.get("key").ok_or(bad)?.clone();
    let key = (project_id, key_name);
    let mut runs = host.runs.lock().expect("run table");
    let Some(run) = runs.entries.get_mut(&key) else {
        return if stop {
            Err((409, "Run unavailable"))
        } else {
            drop(runs);
            let goal = selected(host, params)
                .and_then(|p| session(&p, params).map(|(path, _)| goal_running(&path)))
                .unwrap_or_else(|_| "null".to_string());
            Ok(format!(
                r#"{{"state":"idle","pending_approval":null,"goal":{goal}}}"#
            ))
        };
    };
    run.poll();
    if stop {
        if params.get("run") != Some(&run.id.to_string()) || run.state != "running" {
            return Err((409, "Run changed or finished"));
        }
        run.interrupt()?;
    }
    let pending = if run.state == "running" {
        let expected = run.id;
        let offset = run.outbox_offset;
        // The answers state travels with the call instead of sitting under the
        // lock while the file is read: the lock is dropped before the read and
        // restored after it, so a slow disk cannot stall the other routes.
        let mut answered = std::mem::take(&mut run.answered);
        drop(runs);
        let (path, id) = match poll_session(host, params) {
            Ok(found) => found,
            // The first run of a new chat is known here before it has
            // written its record. It is at work, and has asked nothing yet.
            Err(missing) => {
                let mut runs = host.runs.lock().expect("run table");
                return match runs.entries.get_mut(&key) {
                    Some(run) if journal(&run.session_dir).is_none() => {
                        run.answered = answered;
                        Ok(run.receipt(None))
                    }
                    _ => Err(missing),
                };
            }
        };
        answered.absorb(&path, id.as_str());
        let mut pending_list = pending_approvals_in_outbox(&path, id.as_str(), offset, &answered);
        let latest = pending_list.pop();
        let mut runs = host.runs.lock().expect("run table");
        if let Some(r) = runs.entries.get_mut(&key) {
            r.answered = answered;
        }
        return Ok(runs
            .entries
            .get(&key)
            .map(|r| {
                r.receipt(
                    latest
                        .as_ref()
                        .filter(|_| r.id == expected && r.state == "running"),
                )
            })
            .unwrap_or_else(|| r#"{"state":"idle","pending_approval":null}"#.into()));
    } else {
        None
    };
    Ok(run.receipt(pending.as_ref()))
}

const INDEX: &str = include_str!("../../../dist/web/index.html");
const MAX_REQUEST_BYTES: usize = 16 * 1024;
/// A prompt is one argument to `eve exec`; Linux allows 128 KiB for that.
/// Matches PROMPT_LIMIT in app.js.
/// How long an exited run waits for its result to be read.
const RESULT_GRACE: Duration = Duration::from_secs(10);
const MAX_PROMPT_BYTES: usize = 32 * 1024;
const MAX_BODY_BYTES: usize = 8192;

fn query_params(query: &str) -> Option<BTreeMap<String, String>> {
    let mut params = BTreeMap::new();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=')?;
        if params
            .insert(percent_decode(key)?, percent_decode(value)?)
            .is_some()
        {
            return None;
        }
    }
    Some(params)
}

fn percent_decode(raw: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(raw.len());
    let mut chars = raw.as_bytes().iter().copied();
    while let Some(byte) = chars.next() {
        if byte == b'%' {
            bytes.push(hex_value(chars.next()?)? * 16 + hex_value(chars.next()?)?);
        } else if byte == b'+' {
            bytes.push(b' ');
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes).ok()
}
fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{json_string, parse_confirm_body, percent_decode, query_params};

    /// The answered set is built by reading forward, so a poll only pays for
    /// what arrived since the last one. A tail-only read would lose every
    /// earlier answer the moment a later one arrived, and the page would
    /// re-offer an approval the operator had already answered.
    #[test]
    fn answered_state_accumulates_across_polls_without_rereading_from_zero() {
        let root = std::env::temp_dir().join(format!("eve-web-answered-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("root");
        let answers = root.join(eve_core::inbox::UI_ANSWER_FILE);
        let answer = |token: &str, session: &str| eve_core::inbox::InboxMessage {
            token: token.to_string(),
            session: session.to_string(),
            text: "y".to_string(),
        };
        eve_core::inbox::append_ui_answer(&answers, &answer("q1", "chat")).expect("first answer");
        let mut answered = super::Answered::default();
        answered.absorb(&root, "chat");
        assert!(answered.contains("q1"), "the first answer is seen");
        let after_first = answered.offset;

        eve_core::inbox::append_ui_answer(&answers, &answer("q2", "chat")).expect("second answer");
        eve_core::inbox::append_ui_answer(&answers, &answer("q3", "other")).expect("other chat");
        answered.absorb(&root, "chat");
        assert!(
            answered.contains("q1"),
            "the earlier answer stays known: it is not re-read, so it must not be forgotten"
        );
        assert!(answered.contains("q2"), "and the new one is added");
        assert!(
            !answered.contains("q3"),
            "another chat's answer is not this run's"
        );
        assert!(
            answered.offset > after_first,
            "the offset advanced by the bytes that were read"
        );

        std::fs::remove_dir_all(&root).expect("cleanup");
    }
    #[test]
    fn an_exited_run_waits_for_its_result_before_it_is_called_failed() {
        let run = || {
            let mut child = std::process::Command::new("true").spawn().expect("child");
            child.wait().expect("exit");
            let (tx, result) = std::sync::mpsc::channel();
            let run = super::Run {
                board: None,
                id: 1,
                started: std::time::Instant::now(),
                child: Some(child),
                exited: None,
                state: "running",
                outbox_offset: 0,
                answered: super::Answered::default(),
                session_dir: std::env::temp_dir().join("eve-web-no-such-session"),
                active_policy: "ask",
                desired_policy: None,
                result,
                outcome: super::FinalResult::default(),
            };
            (tx, run)
        };
        let (tx, mut slow) = run();
        slow.poll();
        assert_eq!(slow.state, "running", "the reader has not delivered yet");
        assert!(slow.interrupt().is_err(), "a reaped child is not signalled");
        tx.send(super::FinalResult {
            outcome: Some("completed"),
            ..super::FinalResult::default()
        })
        .expect("deliver");
        slow.poll();
        assert_eq!(slow.state, "completed");
        assert!(slow.child.is_none());

        let (_held, mut stuck) = run();
        stuck.exited = std::time::Instant::now().checked_sub(super::RESULT_GRACE);
        stuck.poll();
        assert_eq!(stuck.state, "failed", "the wait is bounded");
    }

    #[test]
    fn a_busy_usual_port_gives_way_but_a_named_one_does_not() {
        let held = super::bind(Some(0), 0).expect("a free port");
        let busy = held.local_addr().expect("address").port();
        let other = super::bind(None, busy).expect("falls back");
        assert_ne!(other.local_addr().expect("address").port(), busy);
        assert!(super::bind(Some(busy), 0).is_err());
    }

    #[test]
    fn result_metadata_is_bounded_and_excludes_private_errors() {
        let failure = super::read_result(br#"{"schema":"eve/final-result-v0","outcome":"failed","error":"session kernel lock held: private details"}"#.as_slice());
        assert_eq!(failure.category, Some("session_locked"));
        assert!(!format!("{failure:?}").contains("private"));
        for (told, category) in [
            ("notes.md is not one of Eve's files, and", "stray_file"),
            (
                "This chat's record is damaged in locked/seg-000001.evej",
                "damaged",
            ),
        ] {
            let body = format!(
                r#"{{"schema":"eve/final-result-v0","outcome":"failed","error":"loop open failed: {told}"}}"#
            );
            assert_eq!(super::read_result(body.as_bytes()).category, Some(category));
        }
        let long = super::read_result(br#"{"schema":"eve/final-result-v0","outcome":"failed","error":"this message is longer than the model takes, so it was not sent"}"#.as_slice());
        assert_eq!(long.category, Some("too_long"));
        let mut oversized = std::io::Cursor::new(vec![b'a'; 2 * 1024 * 1024 + 100]);
        assert!(super::read_result(&mut oversized).outcome.is_none());
        assert_eq!(oversized.position(), oversized.get_ref().len() as u64);
        for invalid in ["", r#"{"schema":"other","outcome":"completed"}"#, "{"] {
            assert!(super::read_result(invalid.as_bytes()).outcome.is_none());
        }
    }

    #[test]
    fn workspace_json_escapes_path_delimiters() {
        assert_eq!(json_string("a\\b\n"), "\"a\\\\b\\n\"");
    }
    #[test]
    fn query_values_decode_without_accepting_invalid_utf8() {
        assert_eq!(percent_decode("a%2Fb+space"), Some("a/b space".into()));
        assert_eq!(percent_decode("%ff"), None);
        assert_eq!(
            query_params("project=one&session=s-1").expect("query"),
            [
                ("project".into(), "one".into()),
                ("session".into(), "s-1".into())
            ]
            .into_iter()
            .collect()
        );
    }
    #[test]
    fn confirm_body_parses_scope_tool_detail_and_risk() {
        let parsed = parse_confirm_body(
            "q-1",
            "y allow for this session / n deny: allow tool/shell rm -rf tmp? [destructive]",
        );
        assert_eq!(parsed.qid, "q-1");
        assert_eq!(parsed.scope, "Allow for this session");
        assert_eq!(parsed.tool, "tool/shell");
        assert_eq!(parsed.detail, "rm -rf tmp");
        assert!(parsed.destructive);
        assert!(parsed.reason.contains("destructive"));
    }
}

type Failure = (u16, &'static str);
type Params = BTreeMap<String, String>;
struct Host {
    #[cfg(target_os = "linux")]
    adapter: Mutex<Option<adapter::Fixture>>,
    runs: Mutex<Runs>,
    tails: Mutex<BTreeMap<PathBuf, Tail>>,
    root: PathBuf,
    address: String,
    token: String,
    demo: bool,
}

/// Tried first when the user names no port. The browser keeps permission for
/// notifications, and what the page saved, per address, port included.
const USUAL_PORT: u16 = 4173;

/// A port the user named is that port or an error; otherwise the usual one,
/// or any free one while another Eve has it.
fn bind(port: Option<u16>, usual: u16) -> std::io::Result<TcpListener> {
    match port {
        Some(port) => TcpListener::bind(("127.0.0.1", port)),
        None => {
            TcpListener::bind(("127.0.0.1", usual)).or_else(|_| TcpListener::bind(("127.0.0.1", 0)))
        }
    }
}

pub fn run(root: &Path, port: Option<u16>, demo: bool) {
    if let Err(err) = listen(root, port, demo) {
        eprintln!("eve web: {err}");
        std::process::exit(1)
    }
}
fn open_browser(url: String) {
    if !std::io::stdin().is_terminal()
        || !std::io::stdout().is_terminal()
        || std::env::var_os("EVE_NO_OPEN").is_some()
    {
        return;
    }

    // A desktop opener can stay alive until the browser closes. Reap it
    // independently so the first page request can be served immediately.
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::thread::spawn(move || {
        let result = Command::new(opener)
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if !result.is_ok_and(|status| status.success()) {
            eprintln!("eve web: {opener} failed. Open the full private URL above in your browser.");
        }
    });
}

fn listen(root: &Path, port: Option<u16>, demo: bool) -> std::io::Result<()> {
    let root = root.canonicalize()?;
    std::fs::read_dir(&root)?;
    let listener = bind(port, USUAL_PORT)?;
    let address = listener.local_addr()?.to_string();
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let token = eve_core::b64_encode(&bytes);
    let url = format!("http://{address}/#{token}");
    // One write: `eve web | head -1` takes the address and closes the pipe,
    // and a second line written after that would end the server. `println!`
    // would not do: stdout flushes at the newline inside the text.
    let startup = format!(
        "Eve web companion listening at {url}\nWorkspace root: {}\n",
        root.display()
    );
    let mut out = std::io::stdout().lock();
    out.write_all(startup.as_bytes())?;
    out.flush()?;
    drop(out);
    open_browser(url);
    if !demo {
        std::thread::spawn(|| {
            let _ = crate::external_auth::pi_catalog_models("subq");
        });
    }
    let host = Arc::new(Host {
        #[cfg(target_os = "linux")]
        adapter: Mutex::default(),
        runs: Mutex::default(),
        tails: Mutex::default(),
        root,
        address,
        token,
        demo,
    });
    // Reap even when the tab is closed. Never wait on a process holding the table lock.
    let monitor = Arc::downgrade(&host);
    std::thread::spawn(move || {
        while let Some(host) = monitor.upgrade() {
            host.runs
                .lock()
                .expect("run table")
                .entries
                .values_mut()
                .for_each(Run::poll);
            board::settle(&host);
            #[cfg(target_os = "linux")]
            adapter::tick(&host);
            drop(host);
            std::thread::sleep(Duration::from_millis(200));
        }
    });
    let mut workers = Vec::<std::thread::JoinHandle<()>>::new();
    for incoming in listener.incoming() {
        // One failed accept (a reset peer, a full descriptor table) concerns
        // one connection. Pause so a persistent failure cannot spin.
        let Ok(mut stream) = incoming else {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        workers.retain(|w| !w.is_finished());
        if workers.len() >= 24 {
            continue;
        }
        let host = host.clone();
        workers.push(std::thread::spawn(move || {
            if let Err((status, error)) = serve(&mut stream, &host) {
                respond(
                    &mut stream,
                    status,
                    "application/json",
                    format!("{{\"error\":{}}}", json_string(&error)).as_bytes(),
                );
            }
        }));
    }
    Ok(())
}

fn serve(stream: &mut TcpStream, host: &Host) -> Result<(), (u16, String)> {
    let bad = (400, "Invalid request".to_string());
    let denied = (403, "Open the private link printed by eve web".to_string());
    let limit = Duration::from_secs(5);
    stream
        .set_write_timeout(Some(limit))
        .map_err(|_| bad.clone())?;
    let start = std::time::Instant::now();
    let mut buf = [0u8; MAX_REQUEST_BYTES];
    let mut n = 0;
    let end = loop {
        stream
            .set_read_timeout(Some(limit.saturating_sub(start.elapsed())))
            .map_err(|_| bad.clone())?;
        let read = stream.read(&mut buf[n..]).map_err(|_| bad.clone())?;
        if read == 0 {
            return Err(bad);
        }
        n += read;
        if let Some(end) = buf[..n].windows(4).position(|x| x == b"\r\n\r\n") {
            break end;
        }
        if n == buf.len() {
            return Err((413, "Headers too large".to_string()));
        }
    };
    let mut lines = std::str::from_utf8(&buf[..end])
        .map_err(|_| bad.clone())?
        .split("\r\n");
    let mut request = lines
        .next()
        .ok_or_else(|| bad.clone())?
        .split_ascii_whitespace();
    let method = request.next().ok_or_else(|| bad.clone())?;
    let target = request.next().ok_or_else(|| bad.clone())?;
    if request.next() != Some("HTTP/1.1") || request.next().is_some() {
        return Err(bad);
    }
    let mut headers = BTreeMap::new();
    for line in lines {
        let (name, value) = line.split_once(':').ok_or_else(|| bad.clone())?;
        if name.trim() != name
            || headers
                .insert(name.to_ascii_lowercase(), value.trim())
                .is_some()
        {
            return Err(bad);
        }
    }
    if headers.contains_key("transfer-encoding") {
        return Err(bad);
    }
    if headers.get("host") != Some(&host.address.as_str()) {
        return Err(denied);
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if method == "GET" {
        let asset: Option<(&str, &[u8])> = match path {
            "/" | "/index.html" => Some(("text/html; charset=utf-8", INDEX.as_bytes())),
            "/app.js" => Some((
                "text/javascript",
                include_bytes!("../../../dist/web/app.js"),
            )),
            "/style.css" => Some(("text/css", include_bytes!("../../../dist/web/style.css"))),
            "/dusk.png" => Some(("image/png", include_bytes!("../../../docs/art/dusk.png"))),
            "/signal.svg" => Some((
                "image/svg+xml",
                include_bytes!("../../../dist/web/signal.svg"),
            )),
            "/eve-hero.png" => Some((
                "image/png",
                include_bytes!("../../../docs/art/eve-hero-v3.png"),
            )),
            "/eve-orbit.png" => Some((
                "image/png",
                include_bytes!("../../../docs/art/eve-hero-v1.png"),
            )),
            "/health" => Some(("application/json", br#"{"ok":true}"#)),
            _ => None,
        };
        if let Some((mime, bytes)) = asset {
            respond(stream, 200, mime, bytes);
            return Ok(());
        }
    }
    if headers.get("x-eve-token") != Some(&host.token.as_str()) {
        return Err(denied);
    }
    let params = query_params(query).ok_or_else(|| bad.clone())?;
    if (method, path) == ("GET", "/api/v0/image") {
        let (session, _) = poll_session(host, &params).map_err(into_api_err)?;
        let name = params.get("name").ok_or_else(|| bad.clone())?;
        let (mime, bytes) = images::kept(&session, name)?;
        respond(stream, 200, mime, &bytes);
        return Ok(());
    }
    let body = match (method, path) {
        ("GET", "/api/v0/workspace") => workspace(host),
        ("GET", "/api/v0/models") => models_route(host, &params).map_err(into_api_err)?,
        ("GET", "/api/v0/trace") => trace::read(host, &params).map_err(into_api_err)?,
        ("GET", "/api/v0/mentions") => mentions::candidates(host, &params).map_err(into_api_err)?,
        ("GET", "/api/v0/events") => events(host, &params).map_err(into_api_err)?,
        ("GET", "/api/v0/run") => run_status(host, &params, false).map_err(into_api_err)?,
        ("GET", "/api/v0/sources") => {
            let p = selected(host, &params).map_err(into_api_err)?;
            let direct = p.sessions.contains_key(".");
            project_sources_json(&p.dir, direct)
        }
        ("GET", "/api/v0/board") => board_route(host, &params).map_err(into_api_err)?,
        ("GET", "/api/v0/changes") => {
            let p = selected(host, &params).map_err(into_api_err)?;
            let tail = params.get("view").map(String::as_str).unwrap_or("status");
            let (title, text) = match repo_changes(&p.dir, tail) {
                // An ordinary folder is not an error.
                Err(error) if error.contains("not-a-repo") => (
                    "working tree status",
                    "This folder is not a git repository.".to_string(),
                ),
                read => read.map_err(|_| (500, "Cannot read working tree".to_string()))?,
            };
            format!(
                r#"{{"title":{},"view":{},"text":{}}}"#,
                json_string(title),
                json_string(tail),
                json_string(&text)
            )
        }
        ("GET", "/api/v0/file") => {
            let p = selected(host, &params).map_err(into_api_err)?;
            let name = params
                .get("name")
                .ok_or_else(|| (400, "Missing file name".to_string()))?;
            read_project_file(&p.dir, name).map_err(into_api_err)?
        }
        ("GET", "/api/v0/search") => {
            let query_text = params
                .get("q")
                .ok_or_else(|| (400, "Missing search query".to_string()))?;
            let projects = discover(&host.root)
                .into_iter()
                .map(|p| {
                    let name = p
                        .dir
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("/")
                        .to_owned();
                    let sessions = p.sessions.into_iter().collect::<Vec<_>>();
                    SearchProject {
                        id: p.id,
                        name,
                        dir: p.dir,
                        sessions,
                    }
                })
                .collect::<Vec<_>>();
            search_workspace(&projects, query_text).map_err(into_api_err)?
        }
        ("GET", "/api/v0/servers") => {
            let p = selected(host, &params).map_err(into_api_err)?;
            servers_json(&p.dir)?
        }
        ("GET", "/api/v0/extensions") => {
            let p = selected(host, &params).map_err(into_api_err)?;
            extensions_json(&p.dir)
        }
        #[cfg(target_os = "linux")]
        ("GET", "/api/v0/fixture") => adapter::route(host, &params, None).map_err(into_api_err)?,
        ("GET", "/api/v0/agents") => {
            let p = selected(host, &params).map_err(into_api_err)?;
            agents_json(&p.dir)
        }
        (
            "POST",
            "/api/v0/harness" | "/api/v0/board" | "/api/v0/prompt" | "/api/v0/stop"
            | "/api/v0/project" | "/api/v0/approval" | "/api/v0/branch" | "/api/v0/sources"
            | "/api/v0/prefs" | "/api/v0/model" | "/api/v0/provider" | "/api/v0/policy"
            | "/api/v0/profiles" | "/api/v0/fixture" | "/api/v0/image" | "/api/v0/servers"
            | "/api/v0/answer" | "/api/v0/goal",
        ) => {
            if headers.get("origin").copied() != Some(format!("http://{}", host.address).as_str()) {
                return Err(denied);
            }
            let len = headers
                .get("content-length")
                .ok_or_else(|| bad.clone())?
                .parse::<usize>()
                .map_err(|_| bad.clone())?;
            let most = match path {
                "/api/v0/prompt" => MAX_PROMPT_BYTES,
                "/api/v0/image" => crate::session::MAX_IMAGE_BYTES,
                _ => MAX_BODY_BYTES,
            };
            if len > most {
                return Err((413, format!("Payload exceeds {most} bytes")));
            }
            let mut body = vec![0; len];
            let prefix = &buf[end + 4..n];
            if prefix.len() > len {
                return Err(bad);
            }
            body[..prefix.len()].copy_from_slice(prefix);
            stream
                .read_exact(&mut body[prefix.len()..])
                .map_err(|_| bad.clone())?;
            if path == "/api/v0/image" {
                let p = selected(host, &params).map_err(into_api_err)?;
                let saved = images::save(&p.dir, &body)?;
                let reply = format!(r#"{{"path":{}}}"#, json_string(&saved));
                respond(stream, 202, "application/json", reply.as_bytes());
                return Ok(());
            }
            let text = std::str::from_utf8(&body).map_err(|_| bad.clone())?;
            match path {
                "/api/v0/stop" if text.is_empty() => {
                    run_status(host, &params, true).map_err(into_api_err)?
                }
                "/api/v0/harness" => harness::action(host, &params, text).map_err(into_api_err)?,
                #[cfg(target_os = "linux")]
                "/api/v0/fixture" => {
                    adapter::route(host, &params, Some(text)).map_err(into_api_err)?
                }
                "/api/v0/board" => board::action(host, &params, text).map_err(into_api_err)?,
                "/api/v0/project" => create_project(host, text).map_err(into_api_err)?,
                "/api/v0/prompt" => {
                    preflight_mentions(host, &params, text)?;
                    submit(host, &params, text).map_err(into_api_err)?
                }
                "/api/v0/approval" => submit_approval(host, &params, text).map_err(into_api_err)?,
                "/api/v0/answer" => submit_answer(host, &params, text).map_err(into_api_err)?,
                "/api/v0/goal" if text == "stop" => {
                    stop_goal(host, &params).map_err(into_api_err)?
                }
                "/api/v0/branch" if text.is_empty() => {
                    branch_session(host, &params).map_err(into_api_err)?
                }
                "/api/v0/sources" => {
                    let p = selected(host, &params).map_err(into_api_err)?;
                    let direct = p.sessions.contains_key(".");
                    mutate_sources(&p.dir, direct, text).map_err(into_api_err)?
                }
                "/api/v0/prefs" => {
                    let p = selected(host, &params).map_err(into_api_err)?;
                    let session_key = params.get("key").map(String::as_str);
                    if let Some(key) = session_key {
                        if key != "new" && !p.sessions.contains_key(key) {
                            return Err((404, "Session unavailable".to_string()));
                        }
                    }
                    update_prefs(&p.dir, session_key, text).map_err(into_api_err)?
                }
                "/api/v0/model" => set_model_route(host, &params, text)?,
                "/api/v0/provider" => configure_provider(text)?,
                "/api/v0/policy" => set_policy_route(host, &params, text)?,
                "/api/v0/servers" => {
                    let p = selected(host, &params).map_err(into_api_err)?;
                    servers_action(&p.dir, text)?
                }
                "/api/v0/profiles" => mutate_profiles(text)?,
                _ => return Err(bad),
            }
        }
        _ => return Err((404, "Unknown route".to_string())),
    };
    let status = if method == "POST" { 202 } else { 200 };
    respond(stream, status, "application/json", body.as_bytes());
    Ok(())
}

fn into_api_err((status, msg): Failure) -> (u16, String) {
    (status, msg.to_string())
}

fn models_route(host: &Host, params: &Params) -> Result<String, Failure> {
    let project = params.get("project");
    let key = params.get("key");
    let session_param = params.get("session");

    if project.is_none() && (key.is_some() || session_param.is_some()) {
        return Err((400, "Missing project parameter"));
    }
    if session_param.is_some() && key.is_none() {
        return Err((400, "Missing key parameter"));
    }
    if let Some(k) = key {
        if k != "new" && session_param.is_none() {
            return Err((400, "Missing session parameter"));
        }
        if k == "new" && session_param.is_some_and(|s| s != "new") {
            return Err((400, "Invalid session parameter for new session"));
        }
    }

    let mut project_dir_buf: Option<PathBuf> = None;
    let mut session_dir_buf: Option<PathBuf> = None;

    if project.is_some() {
        let p = selected(host, params)?;
        if let Some(k) = key {
            if k != "new" {
                let (sdir, _) = session(&p, params)?;
                session_dir_buf = Some(sdir);
            }
        }
        project_dir_buf = Some(p.dir);
    }

    Ok(models_json(
        host.demo,
        project_dir_buf.as_deref(),
        session_dir_buf.as_deref(),
    ))
}

fn set_model_route(host: &Host, params: &Params, body: &str) -> Result<String, (u16, String)> {
    if host.demo {
        return Err((
            409,
            "Demo mode (--demo) runs local echo only. Restart eve web without --demo to switch live models."
                .to_string(),
        ));
    }
    let p = selected(host, params).map_err(into_api_err)?;
    let key = params
        .get("key")
        .ok_or_else(|| (400, "Missing session key".to_string()))?;
    let session_dir = if key == "new" {
        if params.get("session").map(String::as_str) != Some("new") {
            return Err((400, "Invalid new session".to_string()));
        }
        if p.sessions.contains_key(".") || directory(&p.dir.join("segments")) {
            return Err((
                409,
                "This project uses a direct journal and cannot add a sibling session".to_string(),
            ));
        }
        None
    } else {
        if params.get("session").is_none() {
            return Err((400, "Missing session id".to_string()));
        }
        let (path, id) = session(&p, params).map_err(into_api_err)?;
        if id.as_str() != "chat" {
            return Err((409, "Read-only journal".to_string()));
        }
        Some(path)
    };

    let mut runs = host.runs.lock().expect("run table");
    if let Some(run) = runs.entries.get_mut(&(p.id.clone(), key.clone())) {
        run.poll();
        if matches!(run.state, "running" | "stopping") {
            return Err((
                409,
                "Wait for the active run to finish before switching models".to_string(),
            ));
        }
    }
    set_session_model(&p.dir, session_dir.as_deref(), body)
}

fn set_policy_route(host: &Host, params: &Params, body: &str) -> Result<String, (u16, String)> {
    let p = selected(host, params).map_err(into_api_err)?;
    let key = params
        .get("key")
        .ok_or_else(|| (400, "Missing session key".to_string()))?;
    let (session_dir, session_id) = if key == "new" {
        if params.get("session").map(String::as_str) != Some("new") {
            return Err((400, "Invalid new session".to_string()));
        }
        if p.sessions.contains_key(".") || directory(&p.dir.join("segments")) {
            return Err((
                409,
                "This project uses a direct journal and cannot add a sibling session".to_string(),
            ));
        }
        (None, None)
    } else {
        if params.get("session").is_none() {
            return Err((400, "Missing session id".to_string()));
        }
        let (path, id) = session(&p, params).map_err(into_api_err)?;
        if id.as_str() != "chat" {
            return Err((409, "Read-only journal".to_string()));
        }
        (Some(path), Some(id.clone()))
    };

    let policy = parse_session_policy(body)?;
    // Serialize with submit, poll and stop so the signal and any answer
    // refer to exactly the same owned child.
    let mut runs = host.runs.lock().expect("run table");
    let expected = params.get("expected_policy");
    if let Some(previous) = expected {
        // A chat that does not exist yet has no stored policy to have changed,
        // so the expectation is vacuous rather than violated. Reading "no
        // session yet" as "the policy changed" answered 409 to a request that
        // could never pass, on a route whose contract says the host re-checks
        // the expected policy before accepting the action.
        if let Some(dir) = session_dir.as_deref() {
            if stored_policy(dir) != previous.as_str() {
                return Err((409, "Policy changed. Reopen Tools to review it.".into()));
            }
        }
    }
    let mut active = policy;
    let mut deferred = false;
    if let Some(run) = runs.entries.get_mut(&(p.id, key.clone())) {
        run.poll();
        if run.child.is_some() {
            if expected.is_some() {
                return Err((
                    409,
                    "Wait for the run to finish before applying profile policy".into(),
                ));
            }
            if run.state == "stopping" {
                return Err((
                    409,
                    "Wait for the run to stop before changing policy".into(),
                ));
            }
            active = run.active_policy;
            deferred = policy != active || run.desired_policy.is_some();
            if deferred {
                if policy != "allow-explicit" {
                    run.interrupt().map_err(into_api_err)?;
                }
                run.desired_policy = Some(policy);
                if let (Some(path), Some(id)) = (&session_dir, session_id) {
                    run.answered.absorb(path, id.as_str());
                    if let Some(item) = pending_approvals_in_outbox(
                        path,
                        id.as_str(),
                        run.outbox_offset,
                        &run.answered,
                    )
                    .pop()
                    {
                        let message = InboxMessage {
                            token: item.qid,
                            session: id.as_str().to_string(),
                            text: if policy == "allow-explicit" {
                                crate::plain::ALLOW_THE_REST
                            } else {
                                "n"
                            }
                            .into(),
                        };
                        inbox::append_ui_answer(&path.join(UI_ANSWER_FILE), &message).map_err(
                            |_| (500, "Policy queued but approval answer failed".into()),
                        )?;
                        if policy == "allow-explicit" {
                            // The run stops asking with this answer, so
                            // nothing waits for the next turn.
                            run.active_policy = policy;
                            active = policy;
                            deferred = false;
                        }
                    }
                }
            }
        } else if let Some(path) = &session_dir {
            save_session_policy(path, policy)?;
            run.active_policy = policy;
            if run.outcome.category == Some("policy_save") {
                run.outcome.category = None;
            }
        }
    } else if let Some(path) = &session_dir {
        save_session_policy(path, policy)?;
    }
    Ok(format!(
        r#"{{"saved":{},"policy":"{policy}","yolo":{},"active_policy":"{active}","next_policy":{}}}"#,
        !deferred,
        policy == "allow-explicit",
        if deferred {
            json_string(policy)
        } else {
            "null".into()
        }
    ))
}

fn respond(stream: &mut TcpStream, status: u16, mime: &str, body: &[u8]) {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        422 => "Unprocessable Content",
        424 => "Failed Dependency",
        _ => "Error",
    };
    let _=write!(stream,"HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nContent-Type: {mime}\r\nConnection: close\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'self'; style-src 'self'; script-src 'self'; object-src 'none'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n\r\n",body.len()).and_then(|()|stream.write_all(body));
}

struct Project {
    id: String,
    dir: PathBuf,
    sessions: BTreeMap<String, SessionId>,
}

fn directory(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_dir())
}

fn children(path: &Path) -> impl Iterator<Item = String> {
    std::fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
}

fn journal(path: &Path) -> Option<SessionId> {
    let segments = path.join("segments");
    if !directory(path) || !directory(&segments) {
        return None;
    }
    for entry in std::fs::read_dir(&segments).ok()? {
        let entry = entry.ok()?;
        if !entry.file_type().ok()?.is_file() {
            return None;
        }
    }
    let (ids, _) = eve_core::segments::sessions_in_dir(&segments);
    if ids.len() == 1 {
        ids.into_iter().next()
    } else {
        None
    }
}

fn project(id: String, dir: PathBuf) -> Project {
    let mut sessions = BTreeMap::new();
    if let Some(session) = journal(&dir) {
        sessions.insert(".".into(), session);
    } else {
        for name in children(&dir).filter(|n| n == ".eve-chat" || n.starts_with(".eve-chat-")) {
            if let Some(session) = journal(&dir.join(&name)) {
                sessions.insert(name, session);
            }
        }
    }
    Project { id, dir, sessions }
}

fn discover(root: &Path) -> Vec<Project> {
    let here = project(".".into(), root.to_owned());
    if here.sessions.contains_key(".") {
        return vec![here];
    }
    let mut projects = children(root)
        .filter(|name| !name.starts_with('.'))
        .filter_map(|name| {
            let dir = root.join(&name);
            if !directory(&dir.join(".git"))
                && !directory(&dir.join("segments"))
                && !directory(&dir.join(".eve-chat"))
                && !children(&dir).any(|n| n.starts_with(".eve-chat-"))
            {
                return None;
            }
            Some(project(name, dir))
        })
        .collect::<Vec<_>>();
    projects.sort_by(|a, b| a.id.cmp(&b.id));
    if projects.is_empty() || !here.sessions.is_empty() || directory(&root.join(".git")) {
        projects.insert(0, here)
    }
    projects
}

fn create_project(host: &Host, name: &str) -> Result<String, Failure> {
    if name.is_empty()
        || name.len() > 80
        || name.starts_with('.')
        || name.trim() != name
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || " -_.".contains(c))
        || directory(&host.root.join("segments"))
    {
        return Err((400, "Choose a simple folder name in a workspace"));
    }
    let dir = host.root.join(name);
    std::fs::create_dir(&dir).map_err(|_| (409, "Cannot create folder or name already taken"))?;
    std::fs::create_dir(dir.join(".eve-chat"))
        .map_err(|_| (500, "Folder created but chat setup failed"))?;
    Ok(format!(r#"{{"project":{}}}"#, json_string(name)))
}

fn last_modified(path: &Path) -> u64 {
    std::fs::read_dir(path.join("segments"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            entry
                .metadata()
                .ok()?
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
        })
        .map(|d| d.as_secs())
        .max()
        .unwrap_or_default()
}

fn workspace(host: &Host) -> String {
    let live: std::collections::BTreeSet<(String, String)> = {
        let mut runs = host.runs.lock().expect("run table");
        runs.entries
            .iter_mut()
            .filter_map(|(key, run)| {
                run.poll();
                matches!(run.state, "running" | "stopping").then(|| key.clone())
            })
            .collect()
    };
    let projects = discover(&host.root)
        .into_iter()
        .map(|p| {
            let stored = load_project_data(&p.dir);
            let trust = project_trust(&p.dir);
            let sessions = p
                .sessions
                .iter()
                .map(|(key, id)| {
                    let path = p.dir.join(key);
                    let cached = eve_core::session_state::load(&path)
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    let title = cached.name.as_deref().unwrap_or_else(|| {
                        if key == "." {
                            id.as_str()
                        } else {
                            key.trim_start_matches(".eve-")
                        }
                    });
                    let high_water = session_high_water(&path, id);
                    let approval_default = if cached.approval_default.is_empty() {
                        "allow-explicit"
                    } else {
                        cached.approval_default.as_str()
                    };
                    format!(
                        r#"{{"key":{},"id":{},"title":{},"model":{},"provider":{},"approval":{},"modified":{},"running":{},"high_water":{}}}"#,
                        json_string(key),
                        json_string(id.as_str()),
                        json_string(title),
                        json_string(cached.model.as_deref().unwrap_or_default()),
                        json_string(cached.provider.as_deref().unwrap_or_default()),
                        json_string(approval_default),
                        last_modified(&path),
                        live.contains(&(p.id.clone(), key.clone())),
                        high_water
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| "null".into())
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            format!(
                r#"{{"id":{},"name":{},"root":{},"trust":{},"sources_count":{},"prefs":{},"session_prefs":{},"files":[{}],"sessions":[{}]}}"#,
                json_string(&p.id),
                json_string(p.dir.file_name().and_then(|s| s.to_str()).unwrap_or("/")),
                json_string(&p.dir.to_string_lossy()),
                json_string(trust),
                stored.sources.len(),
                project_prefs_json(&stored.prefs),
                session_prefs_json(&stored.sessions),
                project_files_json(&p.dir),
                sessions
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        r#"{{"root":{},"demo":{},"version":{},"profiles":{},"projects":[{}]}}"#,
        json_string(&host.root.to_string_lossy()),
        host.demo,
        json_string(env!("CARGO_PKG_VERSION")),
        profiles_json(),
        projects
    )
}

fn session_high_water(path: &Path, id: &SessionId) -> Option<u64> {
    let hello = FrontendHello {
        name: "eve-web-workspace".into(),
        kind: FrontendKind::Rpc,
        contract_version: eve_frontend::CONTRACT_VERSION,
        want: vec![Capability::SessionInfo],
    };
    let (reader, _) = Session::handshake(&path.join("segments"), id.clone(), &hello).ok()?;
    reader.info().ok()?.high_water
}

fn board_route(host: &Host, params: &Params) -> Result<String, Failure> {
    let p = selected(host, params)?;
    if params.get("key").map(String::as_str) == Some("new") {
        return Ok(format!(
            r#"{{"project":{},"session":"new","workers":[],"tasks":[],"source":"durable-handoff-journal"}}"#,
            json_string(&p.id)
        ));
    }
    let (root, session_id) = session(&p, params)?;
    let workers =
        read_workers(&root, session_id).map_err(|_| (500, "Worker journal unavailable"))?;
    let goals = goal_projection(&root);
    let rows = workers.into_iter().map(|w| {
        let review = match w.review {
            Some(eve_fanout::WorkerReview::Pending) => "pending".to_string(),
            Some(eve_fanout::WorkerReview::Completed { approved, .. }) => if approved { "approved" } else { "rejected" }.to_string(),
            Some(eve_fanout::WorkerReview::Failed { .. }) => "failed".to_string(),
            None => "none".to_string(),
        };
        format!(r#"{{"child_session":{},"state":{},"summary":{},"reason":{},"output_bytes":{},"review":{}}}"#,
            json_string(&w.child_session), json_string(w.state.token()), json_string(&w.summary),
            json_string(&w.reason), w.output_bytes, json_string(&review))
    }).collect::<Vec<_>>().join(",");
    Ok(format!(
        r#"{{"project":{},"session":{},"workers":[{}],"tasks":[{}],"goals":{},"source":"durable-handoff-journal"}}"#,
        json_string(&p.id),
        json_string(session_id.as_str()),
        rows,
        board::read(host, &p.id, &root)?,
        goals
    ))
}

/// Projects the session-owned goal journal without taking its writer lock.
/// The live session holds that lock, so the browser supervisor must inspect
/// the durable segment stream directly and report an unavailable/corrupt
/// ledger honestly instead of creating a second writer.
fn goal_projection(root: &Path) -> String {
    if !root.join("goals").is_dir() {
        return r#"{"present":false,"state":"none","terminal":null}"#.into();
    }
    let mut active: Option<(String, String, u8, String, String, Option<String>)> = None;
    let mut terminal: Option<String> = None;
    let id = SessionId::new("chat").expect("static goal session id");
    // Returning false only stops the replay, so remember why it stopped:
    // the state before a malformed record is not the current state.
    let mut intact = true;
    let result = eve_core::segments::replay_session_dir(&root.join("goals"), &id, |item| {
        intact = (|| {
            let eve_core::journal::ReplayItem::Record(record) = item else {
                return true;
            };
            let event = record.event();
            if event.kind != eve_core::EventKind::Custom
                || event
                    .plugin
                    .as_ref()
                    .is_none_or(|p| p.as_str() != eve_goals::PLUGIN_ID)
            {
                return true;
            }
            let Some(body) = event
                .payload
                .strip_prefix(eve_goals::GOAL_SCHEMA.as_bytes())
                .and_then(|v| v.strip_prefix(b"\n"))
                .and_then(|v| std::str::from_utf8(v).ok())
            else {
                return false;
            };
            let mut fields = BTreeMap::new();
            for field in body.split_whitespace() {
                let Some((key, value)) = field.split_once('=') else {
                    return false;
                };
                if fields.insert(key, value).is_some() {
                    return false;
                }
            }
            let decode = |key: &str| -> Option<String> {
                let raw = fields.get(key)?;
                if raw.len() % 2 != 0 {
                    return None;
                }
                let bytes = (0..raw.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&raw[i..i + 2], 16).ok())
                    .collect::<Option<Vec<_>>>()?;
                String::from_utf8(bytes).ok()
            };
            let Some(kind) = fields.get("kind") else {
                return false;
            };
            let Some(goal) = decode("goal") else {
                return false;
            };
            match *kind {
                "opened" => {
                    let Some(objective) = decode("objective") else {
                        return false;
                    };
                    active = Some((goal, objective, 0, String::new(), String::new(), None));
                    terminal = None;
                }
                "progress" => {
                    let Some((current_goal, objective, percent, current, next, checkpoint)) =
                        active.as_mut()
                    else {
                        return false;
                    };
                    if *current_goal != goal {
                        return false;
                    }
                    let Some(raw_percent) =
                        fields.get("percent").and_then(|v| v.parse::<u8>().ok())
                    else {
                        return false;
                    };
                    let Some(new_current) = decode("current") else {
                        return false;
                    };
                    let Some(new_next) = decode("next") else {
                        return false;
                    };
                    *percent = raw_percent;
                    *current = new_current;
                    *next = new_next;
                    *checkpoint = fields.get("checkpoint").and_then(|_| decode("checkpoint"));
                    let _ = objective;
                }
                "completed" | "blocked" => {
                    if active
                        .as_ref()
                        .is_none_or(|(current_goal, ..)| current_goal != &goal)
                    {
                        return false;
                    }
                    terminal = Some((*kind).to_string());
                    active = None;
                }
                _ => return false,
            }
            true
        })();
        intact
    });
    if result.is_err() || !intact {
        return r#"{"present":true,"state":"unavailable","reason":"Goal journal unavailable or corrupt"}"#.into();
    }
    match active {
        Some((goal, objective, percent, current, next, checkpoint)) => format!(
            r#"{{"present":true,"state":"active","goal":{},"objective":{},"percent":{},"current":{},"next":{},"checkpoint":{}}}"#,
            json_string(&goal),
            json_string(&objective),
            percent,
            json_string(&current),
            json_string(&next),
            checkpoint.map_or_else(|| "null".into(), |v| json_string(&v))
        ),
        None => format!(
            r#"{{"present":{},"state":{},"terminal":{}}}"#,
            terminal.is_some(),
            json_string(terminal.as_deref().unwrap_or("none")),
            terminal.map_or_else(|| "null".into(), |v| json_string(&v))
        ),
    }
}

fn selected(host: &Host, params: &Params) -> Result<Project, Failure> {
    discover(&host.root)
        .into_iter()
        .find(|p| params.get("project") == Some(&p.id))
        .ok_or((404, "Project unavailable"))
}
fn session<'a>(p: &'a Project, params: &Params) -> Result<(PathBuf, &'a SessionId), Failure> {
    let missing = (404, "Session unavailable");
    let key = params.get("key").ok_or(missing)?;
    let id = p.sessions.get(key).ok_or(missing)?;
    if params.get("session").map(String::as_str) != Some(id.as_str()) {
        return Err(missing);
    }
    Ok((p.dir.join(key), id))
}

// Resolve only the selected journal on the poll path. Match discovery's
// direct-journal precedence, single directory components and symlink checks.
fn poll_session(host: &Host, params: &Params) -> Result<(PathBuf, SessionId), Failure> {
    let missing = (404, "Session unavailable");
    let project = params.get("project").ok_or(missing)?;
    let key = params.get("key").ok_or(missing)?;
    let mut dir = host.root.clone();
    if project != "." {
        if project.is_empty()
            || project.starts_with('.')
            || project.contains('/')
            || journal(&dir).is_some()
        {
            return Err(missing);
        }
        dir.push(project);
        if !directory(&dir) {
            return Err(missing);
        }
    }
    if key != "." {
        if !(key == ".eve-chat" || key.starts_with(".eve-chat-"))
            || key.contains('/')
            || journal(&dir).is_some()
        {
            return Err(missing);
        }
        dir.push(key);
    }
    let id = journal(&dir).ok_or(missing)?;
    if params.get("session").map(String::as_str) != Some(id.as_str()) {
        return Err(missing);
    }
    Ok((dir, id))
}

#[derive(PartialEq, Eq)]
struct SegmentStamp {
    name: std::ffi::OsString,
    identity: (u64, u64),
    size: u64,
    changed: (i64, i64),
    modified: std::time::SystemTime,
}
struct Tail {
    id: SessionId,
    cursor: u64,
    files: Vec<SegmentStamp>,
}

fn segment_stamps(path: &Path) -> Option<Vec<SegmentStamp>> {
    use std::os::unix::fs::MetadataExt;
    let mut files = Vec::new();
    for entry in std::fs::read_dir(path.join("segments")).ok()? {
        let entry = entry.ok()?;
        let meta = entry.metadata().ok()?;
        if !meta.is_file() || files.len() >= 512 {
            return None;
        }
        files.push(SegmentStamp {
            name: entry.file_name(),
            identity: (meta.dev(), meta.ino()),
            size: meta.len(),
            changed: (meta.ctime(), meta.ctime_nsec()),
            modified: meta.modified().ok()?,
        });
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    Some(files)
}

fn events(host: &Host, params: &Params) -> Result<String, Failure> {
    let (path, id) = poll_session(host, params)?;
    let after = params
        .get("after")
        .map(|s| {
            s.parse()
                .ok()
                .and_then(|n| Sequence::new(n).ok())
                .ok_or((400, "Invalid cursor"))
        })
        .transpose()?;
    let before = segment_stamps(&path);
    if let (Some(cursor), Some(files)) = (after, &before) {
        if host
            .tails
            .lock()
            .expect("journal tails")
            .get(&path)
            .is_some_and(|tail| {
                tail.id == id && tail.cursor == cursor.get() && &tail.files == files
            })
        {
            return Ok(r#"{"events":[],"truncated":false}"#.into());
        }
    }
    let hello = FrontendHello {
        name: "eve-web".into(),
        kind: FrontendKind::Rpc,
        contract_version: eve_frontend::CONTRACT_VERSION,
        want: vec![Capability::History],
    };
    let (reader, _) = Session::handshake(&path.join("segments"), id.clone(), &hello)
        .map_err(|_| (500, "Session unavailable"))?;
    let replay = reader.replay(after).map_err(|e| match e {
        eve_frontend::HostError::RecoveryPending => (503, "Waiting for journal recovery"),
        _ => (
            500,
            "This chat cannot be read. Start a new one to carry on; eve doctor says what is wrong.",
        ),
    })?;
    let mut body = String::from(r#"{"events":["#);
    let mut more = replay.truncated;
    for (index, event) in replay.events.iter().enumerate() {
        if body.len() > 1024 * 1024 {
            more = true;
            break;
        }
        if index > 0 {
            body.push(',')
        }
        body.push_str(&event_to_json(event));
    }
    // Cache only a complete, stable replay. Never suppress recovery notices.
    if !more && replay.recovery_notices.is_empty() {
        let cursor = replay
            .events
            .last()
            .map(|e| e.sequence)
            .or_else(|| after.map(|a| a.get()));
        if let (Some(cursor), Some(files)) = (cursor, before) {
            if segment_stamps(&path).as_ref() == Some(&files) {
                let mut tails = host.tails.lock().expect("journal tails");
                if tails.len() >= 128 {
                    tails.clear();
                }
                tails.insert(path, Tail { id, cursor, files });
            }
        }
    }
    Ok(format!(r#"{body}],"truncated":{more}}}"#))
}

fn submit_approval(host: &Host, params: &Params, body: &str) -> Result<String, Failure> {
    let p = selected(host, params)?;
    let (path, id) = session(&p, params)?;
    if id.as_str() != "chat" {
        return Err((409, "Read-only journal"));
    }
    let qid = params
        .get("qid")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_whitespace))
        .ok_or((400, "Missing approval question id"))?;
    let decision = match body.trim() {
        "y" | "yes" => "y",
        "n" | "no" => "n",
        _ => return Err((400, "Approval decision must be y or n")),
    };
    let mut runs = host.runs.lock().expect("run table");
    let run = runs
        .entries
        .get_mut(&(p.id.clone(), params["key"].clone()))
        .ok_or((409, "No active run"))?;
    record_approval(run, &path, qid, decision)
}

fn record_approval(
    run: &mut Run,
    path: &Path,
    qid: &str,
    decision: &str,
) -> Result<String, Failure> {
    run.poll();
    if run.state != "running" {
        return Err((409, "Run is no longer accepting approvals"));
    }
    run.answered.absorb(path, "chat");
    let pending = pending_approvals_in_outbox(path, "chat", run.outbox_offset, &run.answered);
    if !pending
        .iter()
        .any(|item| item.qid == qid && item.question.is_none())
    {
        return Err((409, "Approval request is no longer pending"));
    }
    let message = InboxMessage {
        token: qid.to_string(),
        session: "chat".into(),
        text: decision.to_string(),
    };
    inbox::append_ui_answer(&path.join(UI_ANSWER_FILE), &message)
        .map_err(|_| (500, "Cannot record approval decision"))?;
    Ok(format!(
        r#"{{"accepted":true,"qid":{},"decision":"{decision}"}}"#,
        json_string(qid)
    ))
}

/// The user's answer to a question the model asked.
fn submit_answer(host: &Host, params: &Params, body: &str) -> Result<String, Failure> {
    let p = selected(host, params)?;
    let (path, id) = session(&p, params)?;
    if id.as_str() != "chat" {
        return Err((409, "Read-only journal"));
    }
    let qid = params.get("qid").ok_or((400, "Missing question id"))?;
    let answer = body.trim();
    if answer.is_empty() || answer.contains('\0') {
        return Err((400, "Write or choose an answer"));
    }
    if answer.len() > crate::ask::MAX_ANSWER {
        return Err((413, "That answer is too long"));
    }
    let mut runs = host.runs.lock().expect("run table");
    let run = runs
        .entries
        .get_mut(&(p.id.clone(), params["key"].clone()))
        .ok_or((409, "No active run"))?;
    run.poll();
    run.answered.absorb(&path, "chat");
    let waits = run.state == "running"
        && pending_approvals_in_outbox(&path, "chat", run.outbox_offset, &run.answered)
            .iter()
            .any(|item| &item.qid == qid && item.question.is_some());
    if !waits {
        return Err((409, "That question is no longer open"));
    }
    inbox::append_ui_answer(
        &path.join(UI_ANSWER_FILE),
        &InboxMessage {
            token: qid.clone(),
            session: "chat".into(),
            text: answer.to_string(),
        },
    )
    .map_err(|_| (500, "Cannot record the answer"))?;
    Ok(r#"{"accepted":true}"#.to_string())
}

/// The goal a chat is working on by itself, or `null`.
fn goal_running(root: &Path) -> String {
    let Some(marked) = crate::goal_run::marked(root) else {
        return "null".to_string();
    };
    let goal = goal_projection(root);
    let active = eve_provider::parse_json(goal.as_bytes())
        .ok()
        .is_some_and(|doc| {
            let field = |key| doc.get(key).and_then(eve_provider::JVal::as_str);
            field("state") == Some("active") && field("goal") == Some(&marked)
        });
    if active {
        goal
    } else {
        "null".to_string()
    }
}

/// Gives up a chat's goal. The chat and its files stay as they are.
fn stop_goal(host: &Host, params: &Params) -> Result<String, Failure> {
    let p = selected(host, params)?;
    let (path, _) = session(&p, params)?;
    if goal_running(&path) == "null" {
        return Err((409, "This chat has no open goal"));
    }
    launch(host, params, "/goal block Stopped by you", None, true)
}

fn branch_session(host: &Host, params: &Params) -> Result<String, Failure> {
    let p = selected(host, params)?;
    if p.sessions.contains_key(".") || directory(&p.dir.join("segments")) {
        return Err((
            409,
            "Direct journal projects cannot create sibling branches",
        ));
    }
    let (src_path, id) = session(&p, params)?;
    let upto_raw = params.get("upto").ok_or((400, "Missing upto sequence"))?;
    let upto = upto_raw
        .parse::<u64>()
        .ok()
        .and_then(|n| Sequence::new(n).ok())
        .ok_or((400, "Invalid upto sequence"))?;
    let branch_upto = settle_turn_boundary(&src_path.join("segments"), id, upto)?;

    let _guard = host.runs.lock().expect("run table");
    let mut free = None;
    for i in 1..1000 {
        let name = format!(".eve-chat-{i}");
        let target = p.dir.join(&name);
        if !target.exists() {
            free = Some((name, target));
            break;
        }
    }
    let (new_key, target_path) = free.ok_or((409, "No free branch slot"))?;
    let frames = crate::session::fork_session_path(&src_path, &target_path, id, Some(branch_upto))
        .map_err(|_| (500, "Branch failed"))?;

    if let Ok(Some(mut state)) = eve_core::session_state::load(&src_path) {
        let base_name = state
            .name
            .unwrap_or_else(|| params.get("key").cloned().unwrap_or_else(|| "chat".into()));
        let mut branch_name = format!("{base_name} (branch)");
        branch_name.truncate(branch_name.floor_char_boundary(240));
        state.name = Some(branch_name);
        let _ = eve_core::session_state::save(&target_path, &state);
    }

    Ok(format!(
        r#"{{"key":{},"session":{},"frames":{frames},"upto":{}}}"#,
        json_string(&new_key),
        json_string(id.as_str()),
        branch_upto.get()
    ))
}

fn parse_prompt_model_override(
    demo: bool,
    params: &Params,
) -> Result<Option<(String, String)>, Failure> {
    let raw_provider = params.get("provider");
    let raw_model = params.get("model");
    match (raw_provider, raw_model) {
        (None, None) => Ok(None),
        (Some(_), None) | (None, Some(_)) => Err((
            400,
            "Both provider and model query parameters must be supplied together",
        )),
        (Some(p), Some(m)) => {
            let p_trimmed = p.trim();
            if p_trimmed.is_empty() || p_trimmed.starts_with('-') {
                return Err((400, "Invalid provider query parameter"));
            }
            let provider = eve_config::credentials::normalize_provider(p_trimmed)
                .ok_or((400, "Invalid provider query parameter"))?;
            let model = validate_model_id(m).ok_or((400, "Invalid model query parameter"))?;
            if demo {
                return Err((
                    409,
                    "Demo mode (--demo) cannot target a live provider or model",
                ));
            }
            Ok(Some((provider, model)))
        }
    }
}

/// Refuse a prompt whose `@` references would fail mid-run.
///
/// The child resolves mentions itself — `session::expand_mentions`
/// backs the terminal and `exec` alike — so this is not a second
/// implementation of the rules, it is the same function run before a
/// process exists. What it buys is the refusal's shape: a message
/// beside the composer naming the reference, and a turn that was never
/// started, instead of a run that fails afterwards under a generic
/// category.
fn preflight_mentions(host: &Host, params: &Params, prompt: &str) -> Result<(), (u16, String)> {
    let prompt = prompt.trim();
    // Slash lines and `!escapes` are not prompts; `launch` refuses
    // them for their own reason and their `@` is not a mention.
    if prompt.is_empty() || crate::session::is_command(prompt) {
        return Ok(());
    }
    let project = selected(host, params).map_err(into_api_err)?;
    crate::session::expand_mentions(&project.dir, prompt)
        .map(|_| ())
        .map_err(|error| (422, error))
}

fn submit(host: &Host, params: &Params, prompt: &str) -> Result<String, Failure> {
    launch(host, params, prompt, None, false)
}

fn launch(
    host: &Host,
    params: &Params,
    prompt: &str,
    board: Option<Arc<board::Binding>>,
    recovery: bool,
) -> Result<String, Failure> {
    let prompt = prompt.trim();
    if !recovery && crate::session::is_command(prompt) {
        return Err((
            400,
            "A message that starts with ! or a /command runs only in the terminal. To send it as text, put a word in front.",
        ));
    }
    if prompt.is_empty() || prompt.contains('\0') {
        return Err((400, "Enter a text prompt."));
    }
    let explicit_model = parse_prompt_model_override(host.demo, params)?;
    let p = selected(host, params)?;
    let mut runs = host.runs.lock().expect("run table");
    if runs.entries.values().filter(|r| r.child.is_some()).count() >= 8 {
        return Err((409, "Eight runs active. Wait for a run to finish."));
    }
    let resolve = |session: Option<&Path>| {
        if host.demo {
            Ok(None)
        } else {
            prompt_model(&p.dir, session, explicit_model).map(Some)
        }
    };
    let new_policy = if params.get("key").is_some_and(|s| s == "new") {
        params
            .get("policy")
            .map(
                |raw_policy| match raw_policy.trim().to_ascii_lowercase().as_str() {
                    "allow-explicit" | "yolo" => Ok("allow-explicit"),
                    "ask" => Ok("ask"),
                    "deny" => Ok("deny"),
                    _ => Err((400, "Invalid policy query parameter")),
                },
            )
            .transpose()?
    } else {
        None
    };
    let new_thinking = params
        .get("thinking")
        .map(|raw| {
            eve_provider::ThinkingLevel::parse(raw).ok_or((400, "Invalid thinking query parameter"))
        })
        .transpose()?
        .filter(|level| *level != eve_provider::ThinkingLevel::Off);
    let (key, path, model_override) = if let Some(binding) = &board {
        if runs
            .entries
            .iter()
            .any(|((project, _), r)| project == &p.id && r.child.is_some())
        {
            return Err((409, "Project busy"));
        }
        (
            binding.key.clone(),
            p.dir.join(&binding.key),
            resolve(Some(&binding.parent))?,
        )
    } else if params.get("key").is_some_and(|s| s == "new") {
        if params.get("session").map(String::as_str) != Some("new") {
            return Err((400, "Invalid new session"));
        }
        if p.sessions.contains_key(".") || directory(&p.dir.join("segments")) {
            return Err((
                409,
                "This project uses a direct journal and cannot add a sibling session",
            ));
        }
        let model = resolve(None)?;
        let mut fresh = None;
        for i in 0..1000 {
            let name = if i == 0 {
                ".eve-chat".to_owned()
            } else {
                format!(".eve-chat-{i}")
            };
            let path = p.dir.join(&name);
            match std::fs::create_dir(&path) {
                Ok(()) => {
                    fresh = Some((name, path));
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => return Err((500, "Cannot create session")),
            }
        }
        let (key, path) = fresh.ok_or((409, "No free session name"))?;
        (key, path, model)
    } else {
        let (path, id) = session(&p, params)?;
        if id.as_str() != "chat" {
            return Err((409, "Read-only journal"));
        }
        if params["key"].starts_with(".eve-chat-board-") {
            return Err((409, "Use board controls"));
        }
        let model = resolve(Some(&path))?;
        (params["key"].clone(), path, model)
    };
    if board.is_none()
        && runs
            .entries
            .iter()
            .any(|((project, _), r)| project == &p.id && r.board.is_some())
    {
        return Err((409, "Board worker active"));
    }
    let coordinates = (p.id, key.clone());
    if let Some(run) = runs.entries.get_mut(&coordinates) {
        run.poll();
        if run.child.is_some() {
            return Err((409, "Run already active"));
        }
    }
    // A new chat brings its level with the first prompt; an existing one
    // keeps the level it was given.
    let thinking = if params.get("key").is_some_and(|s| s == "new") {
        new_thinking
    } else {
        crate::web_state::session_thinking(&p.dir, &key)
    };
    let outbox_offset = std::fs::metadata(path.join(UI_FILE))
        .map(|m| m.len())
        .unwrap_or(0);
    if params.get("key").is_some_and(|s| s == "new") {
        if let Some(policy_word) = new_policy {
            let mut state = eve_core::session_state::load(&path)
                .ok()
                .flatten()
                .unwrap_or_default();
            state.approval_default = policy_word.to_string();
            eve_core::session_state::save(&path, &state)
                .map_err(|_| (500, "Cannot save initial session policy"))?;
        }
        if let Some(level) = thinking {
            crate::web_state::update_prefs(
                &p.dir,
                Some(&key),
                &format!(r#"{{"thinking":"{level}"}}"#),
            )?;
        }
    }
    crate::live_text::forget(&path);
    let mut cmd = Command::new(std::env::current_exe().map_err(|_| (500, "Cannot locate Eve"))?);
    cmd.current_dir(&p.dir)
        .env("EVE_WEB_UI_APPROVAL", "1")
        .env(
            "EVE_WEB_PROFILE_ID",
            crate::web_state::load_profiles_data().active_id,
        )
        .env("EVE_UI_ANSWER_WAIT_SECS", "300")
        .args(["exec", "--format", "final-json", "--session-root"])
        .arg(&path);
    if board.is_none() {
        crate::ask::allow(&mut cmd);
    }
    // An open goal goes on with whatever the user says next.
    if board.is_none()
        && !recovery
        && !host.demo
        && (params.get("goal").is_some_and(|goal| goal == "1") || goal_running(&path) != "null")
    {
        cmd.arg("--goal");
    }
    if host.demo {
        cmd.arg("--demo");
    } else if let Some((provider, model)) = model_override {
        cmd.args(["--provider", &provider, "--model", &model]);
        // A chat can move to a model that takes no level. The page shows
        // the control as unavailable there, and the turn runs without it.
        if let Some(level) =
            thinking.filter(|_| crate::external_auth::takes_thinking(&provider, &model))
        {
            cmd.args(["--thinking", &level.to_string()]);
        }
    }
    let active_policy = stored_policy(&path);
    let mut child = cmd
        .arg("--")
        .arg(prompt)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| (500, "Cannot start Eve"))?;
    let output = child.stdout.take().expect("piped exec result");
    let (tx, result) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(read_result(output));
    });
    runs.next += 1;
    let id = runs.next;
    runs.entries.insert(
        coordinates,
        Run {
            id,
            started: std::time::Instant::now(),
            board,
            child: Some(child),
            exited: None,
            state: "running",
            outbox_offset,
            answered: Answered::default(),
            session_dir: path,
            desired_policy: None,
            active_policy,
            result,
            outcome: FinalResult::default(),
        },
    );
    Ok(format!(
        r#"{{"accepted":true,"run":{id},"key":{}}}"#,
        json_string(&key)
    ))
}
