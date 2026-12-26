//! Fresh sessions end to end. Helpers: the model asks, they work at the same
//! time, and one answer comes back with their cost. Goals: work goes on until
//! a session of its own agrees that it is done.

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

fn request(stream: &mut TcpStream) -> String {
    let mut raw = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let text = String::from_utf8_lossy(&raw).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head
                .to_ascii_lowercase()
                .lines()
                .find_map(|line| line.strip_prefix("content-length: ")?.trim().parse().ok())
                .unwrap_or(0usize);
            if body.len() >= length {
                return body.to_string();
            }
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return text,
            Ok(read) => raw.extend_from_slice(&chunk[..read]),
        }
    }
}

fn answer(stream: &mut TcpStream, delta: &str, finish: &str) {
    let body = format!(
        "data: {{\"choices\":[{{\"delta\":{delta},\"finish_reason\":\"{finish}\"}}],\"usage\":{{\"prompt_tokens\":100,\"completion_tokens\":10,\"total_tokens\":110}}}}\n\ndata: [DONE]\n\n"
    );
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// A model that hands out two tasks, then says what it got back. Helpers are
/// answered only once both have asked, which proves they work side by side.
/// With `hang` they are never answered.
fn model(hang: bool) -> (String, Receiver<(&'static str, String)>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    let (sender, seen): (Sender<(&'static str, String)>, _) = channel();
    std::thread::spawn(move || {
        let mut waiting = Vec::new();
        for stream in listener.incoming() {
            let mut stream = stream.expect("accept");
            let body = request(&mut stream);
            if body.contains("You are a helper to another session") {
                let _ = sender.send(("helper", body.clone()));
                waiting.push((stream, body));
                if waiting.len() == 2 && !hang {
                    for (mut stream, body) in waiting.drain(..) {
                        let said = if body.contains("Task: count the doors") {
                            "{\"content\":\"seven doors\"}"
                        } else {
                            "{\"content\":\"blue walls\"}"
                        };
                        answer(&mut stream, said, "stop");
                    }
                }
            } else if body.contains("[helper 1: ") {
                let _ = sender.send(("end", body));
                answer(&mut stream, "{\"content\":\"all done\"}", "stop");
            } else {
                let _ = sender.send(("start", body));
                answer(
                    &mut stream,
                    "{\"tool_calls\":[{\"index\":0,\"id\":\"call-h\",\"function\":{\"name\":\"tool__helpers\",\"arguments\":\"{\\\"tasks\\\":[\\\"count the doors\\\",\\\"name the colour\\\"]}\"}}]}",
                    "tool_calls",
                );
            }
        }
    });
    (url, seen)
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("eve-helpers-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("project")).expect("project");
    dir
}

fn eve(home: &Path, url: &str, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_eve"));
    command
        .current_dir(home.join("project"))
        .args(args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("EVE_CREDENTIALS_FILE", home.join("config/credentials.env"))
        .env("EVE_PROVIDER_MOCK_API_KEY", "loopback-key")
        .env("EVE_PROVIDER_MOCK_BASE_URL", url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

#[test]
fn helpers_work_side_by_side_and_answer_the_chat_that_asked() {
    let home = scratch("work");
    let (url, seen) = model(false);
    let root = home.join("session");
    let session = root.to_str().expect("path");
    let output = eve(
        &home,
        &url,
        &[
            "exec",
            "--session-root",
            session,
            "--provider",
            "mock",
            "--model",
            "m1",
            "--",
            "look around",
        ],
    )
    .output()
    .expect("eve runs");
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && said.contains("all done"),
        "{said}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let asked: Vec<(&str, String)> = seen.try_iter().collect();
    let order: Vec<&str> = asked.iter().map(|(kind, _)| *kind).collect();
    assert_eq!(order, ["start", "helper", "helper", "end"]);
    assert!(
        asked[0].1.contains(r#""items":{"type":"string"}"#),
        "the model is told the tasks are a list"
    );
    for (_, body) in &asked[1..3] {
        assert!(body.contains("fs__read"), "a helper can read");
        for closed in ["tool__helpers", "tool__shell", "tool__edit", "fs__write"] {
            assert!(!body.contains(closed), "a helper is not offered {closed}");
        }
        assert!(!body.contains("look around"), "nor told about this chat");
    }
    let end = &asked[3].1;
    assert!(end.contains("[helper 1: count the doors]"), "{end}");
    assert!(
        end.contains("seven doors") && end.contains("blue walls"),
        "{end}"
    );

    // Two rounds here and one in each helper, all billed to this chat.
    let usage = eve(&home, &url, &["usage", session])
        .output()
        .expect("eve runs");
    let usage = String::from_utf8_lossy(&usage.stdout).into_owned();
    assert!(usage.contains("prompt tokens: 400"), "{usage}");
    // And the chat still opens with its helpers beside it.
    let again = eve(
        &home,
        &url,
        &["list", root.join("segments").to_str().expect("path")],
    )
    .output()
    .expect("eve runs");
    assert!(again.status.success());
    let _ = std::fs::remove_dir_all(&home);
}

/// The processes whose environment says `parent` started them as helpers,
/// with the plugin processes each helper started in turn.
#[cfg(target_os = "linux")]
fn helpers_of(parent: u32) -> usize {
    let mark = format!("EVE_HELPER_PARENT={parent}\0");
    std::fs::read_dir("/proc")
        .expect("proc")
        .flatten()
        .filter_map(|entry| std::fs::read(entry.path().join("environ")).ok())
        .filter(|env| String::from_utf8_lossy(env).contains(&mark))
        .count()
}

#[cfg(target_os = "linux")]
#[test]
fn helpers_end_when_the_chat_is_stopped_or_killed() {
    for kill in [false, true] {
        let home = scratch(if kill { "killed" } else { "stopped" });
        let (url, seen) = model(true);
        let mut child = eve(
            &home,
            &url,
            &[
                "exec",
                "--provider",
                "mock",
                "--model",
                "m1",
                "--",
                "look around",
            ],
        )
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("eve starts");
        for _ in 0..3 {
            seen.recv_timeout(Duration::from_secs(20))
                .expect("both helpers ask");
        }
        assert!(helpers_of(child.id()) >= 2);
        if kill {
            child.kill().expect("kill");
        } else {
            let pid = rustix::process::Pid::from_child(&child);
            rustix::process::kill_process(pid, rustix::process::Signal::INT).expect("stop");
        }
        child.wait().expect("ends");
        let started = Instant::now();
        while helpers_of(child.id()) > 0 {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "helpers outlived their chat (killed: {kill})"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = std::fs::remove_dir_all(&home);
    }
}

/// A model that plays both parts of a goal from two scripts: what the working
/// session does each time it is asked, and what the checker answers.
/// A worker line that starts with `$` is a command to run.
fn goal_model(worker: &[&str], checker: &[&str]) -> (String, Receiver<(&'static str, String)>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    let (sender, seen) = channel();
    let mut worker: Vec<String> = worker.iter().rev().map(|line| line.to_string()).collect();
    let mut checker: Vec<String> = checker.iter().rev().map(|line| line.to_string()).collect();
    std::thread::spawn(move || {
        for (id, stream) in listener.incoming().enumerate() {
            let mut stream = stream.expect("accept");
            let body = request(&mut stream);
            let checking = body.contains("You check another session's work");
            let _ = sender.send((if checking { "check" } else { "work" }, body));
            let line = if checking { &mut checker } else { &mut worker }
                .pop()
                .unwrap_or_else(|| "out of script".to_string());
            match line.strip_prefix('$').filter(|_| !checking) {
                Some(command) => {
                    let arguments = format!("{{\"command\":{}}}", quoted(command));
                    let call = format!(
                        "{{\"tool_calls\":[{{\"index\":0,\"id\":\"call-{id}\",\"function\":{{\"name\":\"tool__shell\",\"arguments\":{}}}}}]}}",
                        quoted(&arguments)
                    );
                    answer(&mut stream, &call, "tool_calls");
                }
                None => answer(
                    &mut stream,
                    &format!("{{\"content\":{}}}", quoted(&line)),
                    "stop",
                ),
            }
        }
    });
    (url, seen)
}

fn quoted(text: &str) -> String {
    let text = text
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n");
    format!("\"{text}\"")
}

struct GoalRun {
    home: PathBuf,
}

impl GoalRun {
    fn new(name: &str) -> Self {
        Self {
            home: scratch(name),
        }
    }

    fn session(&self) -> PathBuf {
        self.home.join("session")
    }

    fn say(&self, url: &str, goal: bool, text: &str) -> (bool, String) {
        let session = self.session();
        let mut args = vec!["exec", "--session-root", session.to_str().expect("path")];
        if goal {
            args.push("--goal");
        }
        args.extend(["--provider", "mock", "--model", "m1", "--", text]);
        let output = eve(&self.home, url, &args).output().expect("eve runs");
        (
            output.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        )
    }

    fn status(&self) -> String {
        let session = self.session();
        let output = eve(
            &self.home,
            "",
            &["goals", "progress", session.to_str().expect("path")],
        )
        .output()
        .expect("eve runs");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }
}

impl Drop for GoalRun {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

#[test]
fn a_goal_is_met_only_when_the_checker_and_the_check_agree() {
    let run = GoalRun::new("goal");
    let (url, seen) = goal_model(
        &[
            // Claims it without doing it: the check command overrules even a
            // checker that believes it.
            "All done!",
            "$touch made.txt",
            "Now it is there.",
            // Then the checker finds the second half missing.
            "$echo two >> made.txt",
            "Both parts are in.",
        ],
        &[
            "DONE\nlooks fine",
            "NOT DONE\nmade.txt is empty",
            "DONE - made.txt holds two",
        ],
    );
    let (ok, text) = run.say(
        &url,
        true,
        "Make made.txt with a line\nCheck: test -f made.txt",
    );
    assert!(ok && text.contains("Goal met"), "{text}");
    let asked: Vec<(&str, String)> = seen.try_iter().collect();
    let kinds: Vec<&str> = asked.iter().map(|(kind, _)| *kind).collect();
    assert_eq!(
        kinds,
        ["work", "check", "work", "work", "check", "work", "work", "check"]
    );
    assert!(asked[0].1.contains("You are working toward a goal"));
    assert!(asked[1].1.contains("It FAILED"), "{}", asked[1].1);
    assert!(asked[2].1.contains("`test -f made.txt` fails"));
    assert!(asked[4].1.contains("`touch made.txt`: succeeded"));
    assert!(
        !asked[4].1.contains("tool__shell"),
        "the checker only reads"
    );
    assert!(asked[5].1.contains("made.txt is empty"));
    assert!(run.status().contains("no active goal"), "{}", run.status());
}

#[test]
fn a_goal_waits_for_the_user_and_goes_on_with_the_answer() {
    let run = GoalRun::new("waits");
    let (url, seen) = goal_model(
        &[
            "Which colour do you want?",
            "$echo blue > c.txt",
            "Blue it is.",
        ],
        &["WAITING\nthe colour", "DONE\nc.txt says blue"],
    );
    let (ok, text) = run.say(&url, true, "Write my colour to c.txt");
    assert!(ok && text.contains("Which colour"), "{text}");
    assert_eq!(seen.try_iter().count(), 2, "it asks once and stops");
    assert!(run.status().contains("waiting for you"), "{}", run.status());

    let (ok, text) = run.say(&url, true, "blue");
    assert!(ok && text.contains("Goal met"), "{text}");
    let asked: Vec<(&str, String)> = seen.try_iter().collect();
    assert!(
        asked[0].1.contains("Write my colour to c.txt"),
        "the goal is remembered"
    );
    assert!(asked.last().expect("asked").1.contains("Write my colour"));
}

#[test]
fn a_goal_that_cannot_be_checked_or_stops_moving_stays_open() {
    let run = GoalRun::new("open");
    let (url, _seen) = goal_model(&["Done."], &["Looks great to me", "Yes!"]);
    let (ok, text) = run.say(&url, true, "Do the thing");
    assert!(!ok && text.contains("could not be checked"), "{text}");
    assert!(!run.status().contains("no active goal"));

    let (url, seen) = goal_model(
        &["Done.", "Really done.", "Still done."],
        &["NOT DONE\nnothing there", "NOT DONE\nnothing there"],
    );
    let (ok, text) = run.say(&url, true, "go on");
    assert!(!ok && text.contains("work has stopped"), "{text}");
    assert_eq!(seen.try_iter().count(), 4, "two rounds of talk, no more");
}

impl GoalRun {
    /// Types `lines` into `eve chat` and returns all it printed.
    fn chat(&self, url: &str, lines: &str) -> (Option<i32>, String) {
        let session = self.session();
        std::fs::create_dir_all(self.home.join("config")).expect("config");
        std::fs::write(
            self.home.join("config/catalog-mock.json"),
            r#"{"ids":["m1"]}"#,
        )
        .expect("model list");
        let mut child = eve(&self.home, url, &["chat", session.to_str().expect("path")])
            .stdin(Stdio::piped())
            .spawn()
            .expect("eve runs");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(lines.as_bytes())
            .expect("type");
        let output = child.wait_with_output().expect("eve ends");
        (
            output.status.code(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        )
    }
}

#[test]
fn a_goal_can_be_worked_on_in_the_line_chat() {
    let run = GoalRun::new("chat");
    let (url, seen) = goal_model(
        &[
            "$touch made.txt",
            "It is there.",
            "Which words?",
            "$echo hello >> made.txt",
            "Written.",
        ],
        &[
            "NOT DONE\nmade.txt is empty",
            "WAITING\nthe words",
            "DONE\nit says hello",
        ],
    );
    // The second start is refused: a goal is open. The plain message goes on
    // with it, and once it is met the chat is an ordinary one again.
    let (code, text) = run.chat(
        &url,
        "/policy ask\n\
         /goal start Put my words in made.txt Check: test -f made.txt\ny\n\
         /goal start Something else\nhello\ny\n/goal\n",
    );
    let asked: Vec<(&str, String)> = seen.try_iter().collect();
    let kinds: Vec<&str> = asked.iter().map(|(kind, _)| *kind).collect();
    assert_eq!(
        kinds,
        ["work", "work", "check", "work", "check", "work", "work", "check"],
        "{text}"
    );
    assert!(
        asked[2].1.contains("`test -f made.txt`. It passed"),
        "{text}"
    );
    assert!(asked[3].1.contains("made.txt is empty"));
    assert!(text.contains("command=touch made.txt?"), "{text}");
    assert!(text.contains("Which words?"), "{text}");
    assert!(text.contains("a goal is already open"), "{text}");
    assert!(text.contains("Goal met"), "{text}");
    assert!(text.contains("no active goal"), "{text}");
    assert_eq!(code, Some(1), "the refused start is a failed line");
}

/// Ctrl-C ends a chat, and the command the agent had started with it. The
/// command sends the signal itself, so it is certain to be running.
#[test]
fn ctrl_c_in_a_chat_stops_the_running_command_too() {
    let run = GoalRun::new("ctrl-c");
    let (url, seen) = goal_model(
        &["$touch began; kill -INT $PPID; sleep 3; touch outlived"],
        &[],
    );
    let begun = Instant::now();
    let (_, text) = run.chat(&url, "/policy allow\ndo the long job\n");
    assert!(begun.elapsed() < Duration::from_secs(20), "{text}");
    assert_eq!(seen.try_iter().count(), 1, "nothing more is asked: {text}");
    assert!(run.home.join("project/began").exists(), "{text}");
    std::thread::sleep(Duration::from_secs(4));
    assert!(
        !run.home.join("project/outlived").exists(),
        "the command ran on: {text}"
    );
}

/// A provider that is busy for a while is waited for, and the wait is told:
/// silence would read as a hang.
#[test]
fn a_wait_for_a_busy_provider_is_told() {
    let run = GoalRun::new("busy");
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    std::thread::spawn(move || {
        for (id, stream) in listener.incoming().enumerate() {
            let mut stream = stream.expect("accept");
            request(&mut stream);
            if id < 2 {
                let body = r#"{"error":{"message":"Slow down please"}}"#;
                let _ = write!(
                    stream,
                    "HTTP/1.1 429 Too Many Requests\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            } else {
                answer(&mut stream, "{\"content\":\"here at last\"}", "stop");
            }
        }
    });
    let (ok, text) = run.say(&url, false, "hi");
    assert!(ok && text.contains("here at last"), "{text}");
    // The first wait is a quarter of a second and is not worth a line.
    assert_eq!(text.matches("trying again in").count(), 1, "{text}");
    assert!(
        text.contains("trying again in 2s: rate limited (HTTP 429): Slow down please"),
        "{text}"
    );
}
