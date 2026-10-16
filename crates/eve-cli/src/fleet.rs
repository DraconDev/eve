//! `eve fleet …`: run a headless fleet and read it back.
//!
//! One `Fleet` owns N isolated sessions under one observer; `run`
//! spawns them, joins them, persists every [`SessionReport`][eve-fleet]
//! beside the session roots, and prints text rows, while `status`
//! re-reads the persisted rows without touching a journal. No
//! frontend surface by design: fleet status is rows for operators
//! who ask (fleet-share-v0).
//!
//! Three rules the rest of this file exists to keep:
//!
//! - **A refused fleet writes nothing.** Parse and bound failures
//!   exit before a thread starts or a record lands. Exit 2 is "did
//!   not run"; exit 1 is "ran, and something in it failed"; exit 0
//!   is "every session opened clean".
//! - **Status never creates.** `status` reads the persisted rows
//!   lock-free, so it is answered while a run is still writing, and
//!   an inspection never materialises a fleet.
//! - **The status file is the observer's memory.** Reports travel
//!   over an mpsc channel to the run process; persisting them is
//!   what lets a later `status` — possibly in another process —
//!   render the same rows.

use std::path::{Path, PathBuf};

use eve_fleet::{FleetSpec, RunOutcome, ScriptEvent, SessionReport};

/// Session count when `--sessions` is absent: enough to show the
/// observer multiplexing, small enough to stay instant.
const DEFAULT_SESSIONS: usize = 4;
/// Turn budget per session when `--turns` is absent.
const DEFAULT_TURNS: u32 = 4;
/// Fixture tool every session commits when `--tools` is absent.
const DEFAULT_TOOL: &str = "fleet/echo";
/// Persisted rows beside the `s-{i}` session roots.
const STATUS_FILE: &str = "fleet-status.tsv";

const USAGE: &str = "usage: eve fleet run --dir <dir> [--sessions N] [--turns M] [--tools a,b] | eve fleet status --dir <dir>";

/// What one invocation of `eve fleet` is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verb {
    /// Spawn the fleet headless, persist and print its rows.
    Run,
    /// Re-read persisted rows without touching a journal.
    Status,
}

impl Verb {
    fn parse(word: &str) -> Option<Self> {
        match word {
            "run" => Some(Self::Run),
            "status" => Some(Self::Status),
            _ => None,
        }
    }
}

/// A parsed argv line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
    pub(crate) verb: Verb,
    /// The fleet dir: session roots live under it, rows beside them.
    pub(crate) dir: PathBuf,
    /// Session count (`run` only).
    pub(crate) sessions: usize,
    /// Turn budget per session (`run` only).
    pub(crate) turns: u32,
    /// Fixture tool names every session commits (`run` only).
    pub(crate) tools: Vec<String>,
}

/// `eve fleet run --dir <dir> [--sessions N] [--turns M] [--tools a,b]`
/// or `eve fleet status --dir <dir>`, parsed without touching the
/// filesystem. Every shape outside that grammar is a usage error, so
/// a mistyped flag can never be read as a fleet dir.
pub(crate) fn plan(args: &[String]) -> Result<Plan, String> {
    let Some(head) = args.first() else {
        return Err(USAGE.to_string());
    };
    let Some(verb) = Verb::parse(head) else {
        return Err(format!("unknown fleet verb {head:?}; {USAGE}"));
    };
    let mut positional: Vec<String> = Vec::new();
    let mut dir: Option<String> = None;
    let mut sessions = DEFAULT_SESSIONS;
    let mut turns = DEFAULT_TURNS;
    let mut tools: Option<Vec<String>> = None;
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--dir" => {
                index += 1;
                let Some(dir_arg) = args.get(index) else {
                    return Err(format!("--dir needs a directory; {USAGE}"));
                };
                if dir.is_some() {
                    return Err(format!("--dir given twice; {USAGE}"));
                }
                dir = Some(dir_arg.clone());
            }
            "--sessions" => {
                if verb != Verb::Run {
                    return Err(format!("--sessions does not apply to status; {USAGE}"));
                }
                index += 1;
                let Some(count) = args.get(index) else {
                    return Err(format!("--sessions needs a count; {USAGE}"));
                };
                sessions = count
                    .parse()
                    .map_err(|_| format!("--sessions needs a number; {USAGE}"))?;
                if sessions == 0 || sessions > eve_fleet::MAX_SESSIONS {
                    return Err(format!(
                        "--sessions must be 1..={}; {USAGE}",
                        eve_fleet::MAX_SESSIONS
                    ));
                }
            }
            "--turns" => {
                if verb != Verb::Run {
                    return Err(format!("--turns does not apply to status; {USAGE}"));
                }
                index += 1;
                let Some(budget) = args.get(index) else {
                    return Err(format!("--turns needs a budget; {USAGE}"));
                };
                turns = budget
                    .parse()
                    .map_err(|_| format!("--turns needs a number; {USAGE}"))?;
                if turns == 0 {
                    return Err(format!("--turns must be at least 1; {USAGE}"));
                }
            }
            "--tools" => {
                if verb != Verb::Run {
                    return Err(format!("--tools does not apply to status; {USAGE}"));
                }
                index += 1;
                let Some(names) = args.get(index) else {
                    return Err(format!("--tools needs a comma list; {USAGE}"));
                };
                let parsed: Vec<String> = names
                    .split(',')
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_string)
                    .collect();
                if parsed.is_empty() {
                    return Err(format!("--tools needs at least one name; {USAGE}"));
                }
                tools = Some(parsed);
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown fleet option {other:?}; {USAGE}"));
            }
            other => {
                positional.push(other.to_string());
            }
        }
        index += 1;
    }
    if !positional.is_empty() {
        return Err(USAGE.to_string());
    }
    // The fleet dir is always explicit: a run journals N sessions
    // under it, and a default would scatter `s-{i}` roots wherever
    // the operator happened to stand.
    let Some(dir) = dir else {
        return Err(format!("--dir is required; {USAGE}"));
    };
    Ok(Plan {
        verb,
        dir: PathBuf::from(dir),
        sessions,
        turns,
        tools: tools.unwrap_or_else(|| vec![DEFAULT_TOOL.to_string()]),
    })
}

fn outcome_word(outcome: &Option<RunOutcome>) -> &'static str {
    match outcome {
        None => "-",
        Some(RunOutcome::Completed) => "Completed",
        Some(RunOutcome::Cancelled) => "Cancelled",
        Some(RunOutcome::TurnLimit) => "TurnLimit",
        Some(RunOutcome::QuotaExhausted) => "QuotaExhausted",
    }
}

fn parse_outcome(word: &str) -> Result<Option<RunOutcome>, String> {
    match word {
        "-" => Ok(None),
        "Completed" => Ok(Some(RunOutcome::Completed)),
        "Cancelled" => Ok(Some(RunOutcome::Cancelled)),
        "TurnLimit" => Ok(Some(RunOutcome::TurnLimit)),
        "QuotaExhausted" => Ok(Some(RunOutcome::QuotaExhausted)),
        other => Err(format!("fleet status: bad outcome {other:?}")),
    }
}

/// One text row per session: pixels never enter, fleet mode is
/// headless by construction.
pub(crate) fn render_row(report: &SessionReport) -> String {
    if !report.opened {
        return format!(
            "{} NOT-OPENED error={}",
            report.session,
            report.error.as_deref().unwrap_or("unknown")
        );
    }
    format!(
        "{} opened outcome={} turns={} settled={} failed={} denied={}",
        report.session,
        outcome_word(&report.outcome),
        report.turns_completed,
        report.calls_settled,
        report.calls_failed,
        report.calls_denied
    )
}

/// Rows in session order plus one summary line: opened count,
/// outcome buckets, and session errors.
pub(crate) fn render_report(reports: &[SessionReport]) -> String {
    let mut rows: Vec<String> = reports.iter().map(render_row).collect();
    let opened = reports.iter().filter(|report| report.opened).count();
    let completed = reports
        .iter()
        .filter(|report| report.outcome == Some(RunOutcome::Completed))
        .count();
    let failed_calls: u32 = reports.iter().map(|report| report.calls_failed).sum();
    let denied_calls: u32 = reports.iter().map(|report| report.calls_denied).sum();
    let errored = reports
        .iter()
        .filter(|report| report.error.is_some())
        .count();
    rows.push(format!(
        "fleet: {}/{} opened, {} completed, {} failed calls, {} denied calls, {} session errors",
        opened,
        reports.len(),
        completed,
        failed_calls,
        denied_calls,
        errored
    ));
    rows.join("\n")
}

fn escape(field: &str) -> String {
    let mut out = String::with_capacity(field.len());
    for byte in field.bytes() {
        match byte {
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\t' => out.push_str("\\t"),
            other => out.push(other as char),
        }
    }
    out
}

fn unescape(field: &str) -> Result<String, String> {
    let mut out = String::with_capacity(field.len());
    let mut bytes = field.bytes();
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            out.push(byte as char);
            continue;
        }
        match bytes.next() {
            Some(b'\\') => out.push('\\'),
            Some(b'n') => out.push('\n'),
            Some(b't') => out.push('\t'),
            Some(other) => {
                return Err(format!("fleet status: bad escape \\{}", other as char));
            }
            None => return Err("fleet status: trailing backslash".to_string()),
        }
    }
    Ok(out)
}

fn split_fields(line: &str) -> Result<Vec<String>, String> {
    // Split on unescaped tabs: an escaped byte (including an escaped
    // tab) belongs to its field, never to the separator.
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut bytes = line.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'\\' {
            let Some(next) = bytes.next() else {
                return Err("fleet status: trailing backslash".to_string());
            };
            current.push(byte as char);
            current.push(next as char);
            continue;
        }
        if byte == b'\t' {
            fields.push(std::mem::take(&mut current));
            continue;
        }
        current.push(byte as char);
    }
    fields.push(current);
    Ok(fields)
}

/// Encodes reports as tab-separated rows: session, opened, outcome,
/// turns, settled, failed, denied, error. The error is escaped, so a
/// session failure naming a weird path can never break the parse.
fn encode_reports(reports: &[SessionReport]) -> String {
    let mut text = String::from("# eve fleet status: session\\topened\\toutcome\\tturns\\tsettled\\tfailed\\tdenied\\terror\n");
    for report in reports {
        text.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            escape(&report.session),
            u8::from(report.opened),
            outcome_word(&report.outcome),
            report.turns_completed,
            report.calls_settled,
            report.calls_failed,
            report.calls_denied,
            escape(report.error.as_deref().unwrap_or(""))
        ));
    }
    text
}

fn parse_number(word: &str, what: &str) -> Result<u32, String> {
    word.parse()
        .map_err(|_| format!("fleet status: bad {what} {word:?}"))
}

fn decode_reports(text: &str) -> Result<Vec<SessionReport>, String> {
    let mut reports = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields = split_fields(line)?;
        if fields.len() != 8 {
            return Err(format!(
                "fleet status: line {} has {} fields, expected 8",
                index + 1,
                fields.len()
            ));
        }
        let opened = match fields[1].as_str() {
            "0" => false,
            "1" => true,
            other => return Err(format!("fleet status: bad opened flag {other:?}")),
        };
        let error = unescape(&fields[7])?;
        reports.push(SessionReport {
            session: unescape(&fields[0])?,
            opened,
            outcome: parse_outcome(&fields[2])?,
            turns_completed: parse_number(&fields[3], "turns")?,
            calls_settled: parse_number(&fields[4], "settled")?,
            calls_failed: parse_number(&fields[5], "failed")?,
            calls_denied: parse_number(&fields[6], "denied")?,
            error: if error.is_empty() { None } else { Some(error) },
        });
    }
    Ok(reports)
}

fn status_path(dir: &Path) -> PathBuf {
    dir.join(STATUS_FILE)
}

/// Persists rows atomically (exclusive sibling temp + rename): a
/// killed run never leaves a half status file, and `status` reads a
/// complete write or nothing.
fn persist_reports(dir: &Path, reports: &[SessionReport]) -> Result<(), String> {
    let path = status_path(dir);
    let text = encode_reports(reports);
    let pid = std::process::id();
    for attempt in 0..100 {
        let tmp = path.with_extension(format!("{pid}-{attempt}.tmp"));
        // The temp is `O_EXCL` and pid-qualified so concurrent runs
        // never share — or hijack — each other's status file.
        let file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!("fleet: write {}: {error}", path.display()));
            }
        };
        let write = (|| -> std::io::Result<()> {
            use std::io::Write;
            let mut file = file;
            file.write_all(text.as_bytes())?;
            drop(file);
            std::fs::rename(&tmp, &path)?;
            Ok(())
        })();
        if write.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        return write.map_err(|error| format!("fleet: write {}: {error}", path.display()));
    }
    Err(format!("fleet: write {}: temp contention", path.display()))
}

/// The canned smoke script: identical in every session, one text
/// turn plus one echo call per fixture tool, then the end. Empty-JSON
/// args pass the gate against the fixture tools' empty schemas, so
/// every call settles and the rows show it.
fn smoke_script(tools: &[String]) -> Vec<ScriptEvent> {
    let mut script = vec![ScriptEvent::Text("fleet smoke".to_string())];
    for (index, tool) in tools.iter().enumerate() {
        script.push(ScriptEvent::ToolCall {
            id: format!("smoke-{index}"),
            name: tool.clone(),
            args: b"{}".to_vec(),
        });
    }
    script.push(ScriptEvent::TurnEnd);
    script.push(ScriptEvent::RunEnd);
    script
}

fn run_fleet(plan: &Plan) -> i32 {
    let spec = FleetSpec {
        sessions: plan.sessions,
        turns_each: plan.turns,
        tools: plan.tools.clone(),
        script: smoke_script(&plan.tools),
    };
    let (handle, mut observer) = match eve_fleet::spawn(&plan.dir, &spec) {
        Ok(fleet) => fleet,
        Err(error) => {
            eprintln!("fleet run: {error}");
            return 2;
        }
    };
    handle.join();
    let mut reports = observer.poll();
    // poll() drains arrival order; rows render in session order.
    reports.sort_by(|a, b| a.session.cmp(&b.session));
    if let Err(error) = persist_reports(&plan.dir, &reports) {
        eprintln!("{error}");
        return 1;
    }
    println!("{}", render_report(&reports));
    // Exit 0 is every session opened clean; an unopened session or a
    // session error is a run with a failure, not a refusal.
    if reports
        .iter()
        .all(|report| report.opened && report.error.is_none())
    {
        0
    } else {
        1
    }
}

fn run_status(plan: &Plan) -> i32 {
    let path = status_path(&plan.dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("fleet status: read {}: {error}", path.display());
            return 1;
        }
    };
    match decode_reports(&text) {
        Ok(reports) => {
            println!("{}", render_report(&reports));
            0
        }
        Err(error) => {
            eprintln!("{error}");
            1
        }
    }
}

/// Entry point for `eve fleet …`. Exit 0 is every session opened
/// clean, 1 is a run with a failure (or a read that failed), 2 is a
/// refusal that wrote nothing.
pub(crate) fn run(args: Vec<String>) -> ! {
    let plan = match plan(&args) {
        Ok(plan) => plan,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    let code = match plan.verb {
        Verb::Run => run_fleet(&plan),
        Verb::Status => run_status(&plan),
    };
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    #[test]
    fn plan_needs_a_verb_and_a_dir() {
        assert!(plan(&args(&[])).is_err());
        assert!(plan(&args(&["sail"])).is_err());
        assert!(plan(&args(&["run"])).is_err());
        assert!(plan(&args(&["status"])).is_err());
        assert!(plan(&args(&["run", "--dir", "f", "--dir", "g"])).is_err());
    }

    #[test]
    fn plan_bounds_sessions_and_rejects_status_flags() {
        assert!(plan(&args(&["run", "--dir", "f", "--sessions", "0"])).is_err());
        assert!(plan(&args(&["run", "--dir", "f", "--sessions", "65"])).is_err());
        assert!(plan(&args(&["run", "--dir", "f", "--turns", "0"])).is_err());
        assert!(plan(&args(&["run", "--dir", "f", "--tools", ""])).is_err());
        assert!(plan(&args(&["status", "--dir", "f", "--sessions", "2"])).is_err());
        assert!(plan(&args(&["run", "--dir", "f", "stowaway"])).is_err());
        let parsed = plan(&args(&[
            "run",
            "--dir",
            "f",
            "--sessions",
            "3",
            "--turns",
            "7",
            "--tools",
            "a/b, c/d",
        ]))
        .expect("parses");
        assert_eq!(parsed.sessions, 3);
        assert_eq!(parsed.turns, 7);
        assert_eq!(parsed.tools, vec!["a/b".to_string(), "c/d".to_string()]);
    }

    #[test]
    fn rows_render_opened_unopened_and_summary() {
        let reports = vec![
            SessionReport {
                session: "s-0".to_string(),
                opened: true,
                outcome: Some(RunOutcome::Completed),
                turns_completed: 1,
                calls_settled: 1,
                calls_failed: 0,
                calls_denied: 0,
                error: None,
            },
            SessionReport {
                session: "s-1".to_string(),
                opened: false,
                outcome: None,
                turns_completed: 0,
                calls_settled: 0,
                calls_failed: 0,
                calls_denied: 0,
                error: Some("open: lock held".to_string()),
            },
        ];
        let text = render_report(&reports);
        assert!(text.contains("s-0 opened outcome=Completed turns=1 settled=1 failed=0 denied=0"));
        assert!(text.contains("s-1 NOT-OPENED error=open: lock held"));
        assert!(text.contains("fleet: 1/2 opened"));
    }

    #[test]
    fn status_rows_round_trip_through_escape() {
        let reports = vec![SessionReport {
            session: "s-0".to_string(),
            opened: false,
            outcome: None,
            turns_completed: 0,
            calls_settled: 0,
            calls_failed: 0,
            calls_denied: 0,
            // Tabs, newlines, and backslashes in errors must survive.
            error: Some("open: weird\tpath\nwith\\both".to_string()),
        }];
        let decoded = decode_reports(&encode_reports(&reports)).expect("round trips");
        assert_eq!(decoded, reports);
        assert!(decode_reports("s-0\t1\tCompleted\t1\t0\t0\t0\n").is_err());
        assert!(decode_reports("s-0\t2\tCompleted\t1\t0\t0\t0\t\n").is_err());
        assert!(decode_reports("s-0\t1\tExploded\t1\t0\t0\t0\t\n").is_err());
    }
}
