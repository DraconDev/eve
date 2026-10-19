//! The pty smoke gate: the real binary, in a real pseudo-terminal.
//!
//! Every other fixture in this workspace reads a pipe or a string.
//! That is deliberate for most things and wrong for this: only a
//! terminal proves the prompt loop prompts, answers, and leaves
//! cleanly when its stdin is a pty in canonical mode rather than a
//! pipe — line discipline, echo, and Ctrl-D-as-EOF all live in the
//! terminal, not in the process.
//!
//! So this drives the shipped binary under `tmux`, which is a terminal
//! emulator rather than a mock, types a prompt, and reads the pane back.
//!
//! **tmux is required, not optional.** There is no meaningful fallback:
//! without a pty there is nothing to look at, and a gate that prints
//! "skipped" and passes is the failure mode this repository keeps
//! warning about. If `tmux` is missing the test says so and fails, and CI
//! installs it (`.github/workflows/quality.yml`).
//!
//! Headless throughout — a detached session, no window — so it runs in CI
//! and leaves nothing behind.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The frame size every check here is made at. Fixed, because a golden
/// at a fixed size is reviewable and a test at "whatever the terminal
/// happens to be" is not.
const COLUMNS: u16 = 80;
const ROWS: u16 = 24;

/// One pty case at a time.
///
/// Every case here drives a real terminal emulator and a real process,
/// and the harness runs the cases in parallel threads. On a shared host
/// that contention is what made the group flaky: a case still waiting
/// for its own frame was competing with five other terminals for the
/// machine, and a late frame read as a missing one. The cases are
/// independent of each other, so running them one at a time costs wall
/// time and buys determinism.
static PTY_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn tmux() -> String {
    for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
        let candidate = dir.join("tmux");
        if candidate.is_file() {
            return candidate.to_string_lossy().into_owned();
        }
    }
    panic!(
        "tmux not found in PATH. The pty smoke gate drives the real binary through \
         a pseudo-terminal and there is no substitute for one; install tmux rather \
         than skipping this check, which would leave the surface's rendering \
         ungated on a real terminal."
    );
}

fn run(program: &str, args: &[&str]) -> String {
    let output = Command::new(program)
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("{program} failed to start: {error}"));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// One pty run: start the surface in a scratch directory, type a script
/// of keys, and read the pane back.
///
/// `keys` are sent one at a time with a gap, because the surface reads a
/// key, redraws, and only then asks for the next — a burst arrives as one
/// paste and is answered differently than the same keys typed.
///
/// The pane is captured *before* the teardown key is sent, so what is
/// asserted is a frame the operator can see rather than whatever the
/// terminal restored on the way out.
struct Run {
    screen: Vec<String>,
    exit: i32,
    captured_before_exit: bool,
}

fn run_surface(
    name: &str,
    dir: &Path,
    binary: &str,
    keys: &str,
    keys_at: &[(&str, f64)],
    wait_for: &[&str],
) -> Run {
    run_surface_leaving(name, dir, binary, keys, keys_at, true, wait_for)
}

/// `leaving` sends Ctrl-D and reads the process's own exit status.
/// With it off, the pane is captured and the process is killed instead —
/// which is how a fixture looks at a frame *before* the teardown erases it.
///
/// `wait_for` names the text the frame must carry before the pane is
/// captured. The wait is for the evidence, not for an interval: the
/// sibling fixture that drives `/quit` already waits this way, and a
/// fixed interval reads a late reply on a busy host as a missing one.
/// The wait is bounded well inside the pane's own lifetime, and a
/// timeout still captures the pane, so a failure shows what was on
/// screen rather than nothing.
fn run_surface_leaving(
    name: &str,
    dir: &Path,
    binary: &str,
    keys: &str,
    keys_at: &[(&str, f64)],
    leaving: bool,
    wait_for: &[&str],
) -> Run {
    let tmux = tmux();
    let _serial = PTY_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let session = format!("eve-pty-{name}-{}", std::process::id());
    let _ = Command::new(&tmux)
        .args(["kill-session", "-t", &session])
        .output();
    std::fs::create_dir_all(dir).expect("the scratch session directory is created");

    // tmux runs the pane from its own working directory, so the binary
    // and the scratch root both have to be absolute.
    let binary = Path::new(binary)
        .canonicalize()
        .expect("the eve binary exists")
        .to_string_lossy()
        .into_owned();
    let dir = dir.canonicalize().expect("the scratch directory exists");
    let dir = dir.to_string_lossy().into_owned();
    let script = format!(
        "cd {dir} && EVE_HISTORY_FILE={dir}/history.txt {binary} chat; printf '__EVE_EXIT__%d__' $?; sleep 60"
    );

    let started = Command::new(&tmux)
        .args([
            "new-session",
            "-d",
            "-s",
            &session,
            "-x",
            &COLUMNS.to_string(),
            "-y",
            &ROWS.to_string(),
            "-c",
            &dir,
            "sh",
            "-c",
            &script,
        ])
        .output()
        .expect("tmux starts a detached session");
    assert!(
        started.status.success(),
        "tmux refused to start the surface: {}",
        String::from_utf8_lossy(&started.stderr)
    );

    let send = |keys_to_send: &str| {
        let _ = Command::new(&tmux)
            .args(["send-keys", "-t", &session, keys_to_send])
            .output();
    };
    let pane = || run(&tmux, &["capture-pane", "-p", "-t", &session]);

    // Wait for the prompt instead of sleeping a fixed interval: the
    // surface is ready when it prompts, and a key typed at an empty
    // pane lands in the shell behind it. The sibling fixture that
    // drives `/quit` already waits this way; the shared helper did
    // not, so a cold binary on a loaded host was read as a missing
    // reply rather than as a late one.
    let mut prompted = false;
    for _ in 0..80 {
        if pane().contains("eve>") {
            prompted = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    assert!(
        prompted,
        "the loop never prompted, so the keys may have been typed into the \
         shell instead of the loop:\n{}",
        pane()
    );

    let mut elapsed = 0.0f64;
    for character in keys.chars() {
        send(&character.to_string());
        std::thread::sleep(std::time::Duration::from_millis(60));
        elapsed += 0.06;
    }
    for (key, at) in keys_at {
        let wait = (*at - elapsed).max(0.0);
        std::thread::sleep(std::time::Duration::from_secs_f64(wait));
        send(key);
        elapsed = *at + 0.3;
    }

    // Let the last frame land before looking at it. This is deliberately
    // before the teardown: a pane captured after the surface has left
    // shows the shell that replaced it, which is how a fixture ends up
    // asserting about the wrong thing entirely.
    let mut text = pane();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !wait_for.iter().all(|needle| text.contains(needle))
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(250));
        text = pane();
    }
    let screen: Vec<String> = text.lines().map(str::to_string).collect();

    if !leaving {
        let _ = Command::new(&tmux)
            .args(["kill-session", "-t", &session])
            .output();
        return Run {
            screen,
            exit: 0,
            captured_before_exit: false,
        };
    }

    // Now leave, and read the exit status the pane printed. The poll
    // is long enough for a loaded host to finish the turn the teardown
    // interrupted.
    send("C-d");
    let mut exit = -1;
    for _ in 0..120 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        let pane = run(&tmux, &["capture-pane", "-p", "-t", &session]);
        if let Some(index) = pane.find("__EVE_EXIT__") {
            let rest = &pane[index + "__EVE_EXIT__".len()..];
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            exit = digits.parse().unwrap_or(-1);
            break;
        }
    }
    let _ = Command::new(&tmux)
        .args(["kill-session", "-t", &session])
        .output();
    Run {
        screen,
        exit,
        captured_before_exit: true,
    }
}

/// The scratch root for one run: a directory that starts with no journal,
/// so the surface has nothing to restore and every line on screen came
/// from this run.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("eve-pty-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// The prompt loop answers on a real terminal and leaves cleanly
/// on Ctrl-D.
///
/// The teardown is the point: this is the only place the loop's EOF
/// path runs against a real terminal, and a loop that exits with a
/// torn journal takes the operator's next session with it. The exit
/// status is read out of the pane the process printed it to, so it
/// is the process's own status and not the harness's.
#[test]
fn the_prompt_loop_answers_on_a_real_terminal_and_leaves_cleanly() {
    let run = run_surface(
        "open",
        &scratch("open"),
        env!("CARGO_BIN_EXE_eve"),
        "hello",
        &[("Enter", 0.6)],
        &["echo: hello"],
    );
    assert_eq!(
        run.exit,
        0,
        "Ctrl-D leaves the loop with status 0; the pane was:\n{}",
        run.screen.join("\n")
    );
    let pane = run.screen.join("\n");
    assert!(
        pane.contains("eve>"),
        "the loop printed its prompt on a real terminal:\n{pane}"
    );
    assert!(
        pane.contains("echo: hello"),
        "and the submitted line settled to a printed result:\n{pane}"
    );
}

/// `/quit` leaves the loop with status 0, the way Ctrl-D does.
///
/// The command is the point, not the exit: a slash line runs inside
/// the same `run_slash` the loop calls for every `/` line, so this
/// proves the quit signal survived that path. The status is read
/// from the pane's own printed value, so a loop that exited via a
/// different route would print a different number and fail here
/// rather than pass by luck.
///
/// Its own run rather than a `run_surface` variant: the helper
/// hard-codes `C-d` as its teardown key, and a fixture that sent
/// `/quit` would then send `C-d` into the pane the command had
/// already emptied.
#[test]
fn slash_quit_leaves_the_loop_with_status_zero() {
    let tmux = tmux();
    let _serial = PTY_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let binary = Path::new(env!("CARGO_BIN_EXE_eve"))
        .canonicalize()
        .expect("the eve binary exists")
        .to_string_lossy()
        .into_owned();
    let dir = scratch("quit");
    std::fs::create_dir_all(&dir).expect("the scratch session directory is created");
    let session = format!("eve-pty-quit-{}", std::process::id());
    let _ = Command::new(&tmux)
        .args(["kill-session", "-t", &session])
        .output();
    let dir = dir.canonicalize().expect("the scratch directory exists");
    let dir = dir.to_string_lossy().into_owned();
    let script = format!(
        "cd {dir} && EVE_HISTORY_FILE={dir}/history.txt {binary} chat; printf '__EVE_EXIT__%d__' $?; sleep 60"
    );

    let started = Command::new(&tmux)
        .args([
            "new-session",
            "-d",
            "-s",
            &session,
            "-x",
            &COLUMNS.to_string(),
            "-y",
            &ROWS.to_string(),
            "-c",
            &dir,
            "sh",
            "-c",
            &script,
        ])
        .output()
        .expect("tmux starts a detached session");
    assert!(
        started.status.success(),
        "tmux refused to start the loop: {}",
        String::from_utf8_lossy(&started.stderr)
    );
    // A failure must not leave a stray server entry behind the suite.
    struct Guard<'a> {
        tmux: &'a str,
        session: String,
    }
    impl Drop for Guard<'_> {
        fn drop(&mut self) {
            let _ = Command::new(self.tmux)
                .args(["kill-session", "-t", &self.session])
                .output();
        }
    }
    let _guard = Guard {
        tmux: &tmux,
        session: session.clone(),
    };

    let send = |keys_to_send: &str| {
        let _ = Command::new(&tmux)
            .args(["send-keys", "-t", &session, keys_to_send])
            .output();
    };
    // Wait for the prompt instead of sleeping a fixed interval: a
    // cold binary prompts when it is ready, and a `/quit` typed at
    // an empty pane can land in the shell behind it.
    let pane = || run(&tmux, &["capture-pane", "-p", "-t", &session]);
    let mut prompted = false;
    for _ in 0..80 {
        let text = pane();
        if text.contains("eve>") {
            prompted = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    assert!(
        prompted,
        "the loop never prompted, so `/quit` may have been typed \
         into the shell instead of the loop:\n{}",
        pane()
    );

    // The command is typed a character at a time, the way the helper
    // sends its own scripts: a burst arrives as one paste and is
    // answered differently than the same keys typed.
    for character in "/quit".chars() {
        send(&character.to_string());
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
    send("Enter");

    let mut exit = -1;
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        let text = pane();
        if let Some(index) = text.find("__EVE_EXIT__") {
            let rest = &text[index + "__EVE_EXIT__".len()..];
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            exit = digits.parse().unwrap_or(-1);
            break;
        }
    }
    assert_eq!(
        exit,
        0,
        "`/quit` left the loop with status 0; the pane was:\n{}",
        pane()
    );
}

/// Tab on a real terminal extends a partial slash command to the
/// shared prefix, on the prompt line itself.
///
/// `/mod` has two candidates (`model`, `models`), so what one Tab
/// proves is the common-prefix rule: the line becomes `/model`,
/// not a submission and not a guess. Only a pty can prove this —
/// in canonical mode the Tab byte would sit in the line buffer
/// until Enter, and over a pipe there is no Tab at all. The pane
/// is captured with the completed line still on the prompt
/// (`leaving=false`), because the helper's Ctrl-D teardown would
/// be correct editor behavior (ignored on a non-empty line) and
/// still erase the frame being asserted.
#[test]
fn tab_completes_a_partial_slash_command_on_a_real_terminal() {
    let run = run_surface_leaving(
        "tab",
        &scratch("tab"),
        env!("CARGO_BIN_EXE_eve"),
        "/mod",
        &[("Tab", 0.6)],
        false,
        &["eve> /model"],
    );
    let pane = run.screen.join("\n");
    assert!(
        pane.contains("eve> /model"),
        "Tab extended /mod to the shared /model prefix on the prompt line:\n{pane}"
    );
    assert!(
        pane.contains("Tab completes"),
        "the startup hint names Tab, or completion stays invisible:\n{pane}"
    );
}

/// Typing a partial slash command — no Tab — already shows the
/// matching options under the prompt on a real terminal.
///
/// The prompt line itself only ever holds `/mo` here, so seeing
/// `/model` on its own line proves the auto-shown list rendered.
#[test]
fn typing_a_slash_command_shows_options_without_tab() {
    let run = run_surface_leaving(
        "opts",
        &scratch("opts"),
        env!("CARGO_BIN_EXE_eve"),
        "/mo",
        &[],
        false,
        &["▌"],
    );
    let pane = run.screen.join("\n");
    assert!(
        run.screen
            .iter()
            .any(|line| line.contains('▌') && line.contains("/model")),
        "options appear as a menu under the prompt as the command is typed:\n{pane}"
    );
}

/// First paint on a real terminal is the styled startup board,
/// and a slash-command answer renders as a `▌` pretty board —
/// the visibility layer pipes never see.
#[test]
fn startup_board_and_pretty_boards_render_on_a_real_terminal() {
    let run = run_surface_leaving(
        "board",
        &scratch("board"),
        env!("CARGO_BIN_EXE_eve"),
        "/status",
        &[("Enter", 1.5)],
        false,
        &["▌ posture:"],
    );
    let pane = run.screen.join("\n");
    assert!(
        pane.contains('╭') && pane.contains("eve 0.1.0"),
        "the startup board renders at first paint:\n{pane}"
    );
    assert!(
        pane.contains("▌ posture:"),
        "the /status answer renders as a pretty board:\n{pane}"
    );
}

/// In-chat `/login` prompts for a masked key and Ctrl-C aborts
/// it cleanly — the login the startup board points at, available
/// without leaving the session.
#[test]
fn in_chat_login_masks_the_key_and_ctrl_c_aborts() {
    let run = run_surface_leaving(
        "login",
        &scratch("login"),
        env!("CARGO_BIN_EXE_eve"),
        "/login minimax",
        &[("Enter", 1.2), ("C-c", 1.2)],
        false,
        &["minimax key:", "login aborted: nothing stored"],
    );
    let pane = run.screen.join("\n");
    assert!(
        pane.contains("minimax key:"),
        "the masked key prompt appears:\n{pane}"
    );
    assert!(
        pane.contains("login aborted: nothing stored"),
        "Ctrl-C aborts the login:\n{pane}"
    );
}

/// Up-arrow on a real terminal recalls the last submitted line,
/// and the history that served it is an owner-only bounded file.
///
/// The file half matters as much as the recall half: prompt
/// history is a record of everything the operator asked, so its
/// mode is asserted here, at the surface that creates it, rather
/// than only in the store's unit tests. The run is killed after
/// capture (`leaving=false`) so the recalled line stays on the
/// prompt being asserted; the history file was written at submit
/// time, before the kill.
#[test]
fn up_arrow_recalls_history_and_the_history_file_is_owner_only() {
    let dir = scratch("hist");
    let run = run_surface_leaving(
        "hist",
        &dir,
        env!("CARGO_BIN_EXE_eve"),
        "hello",
        &[("Enter", 0.6), ("Up", 3.0)],
        false,
        &["eve> hello"],
    );
    let pane = run.screen.join("\n");
    let last_prompt = run
        .screen
        .iter()
        .rev()
        .find(|line| line.contains("eve>"))
        .cloned()
        .unwrap_or_default();
    assert!(
        last_prompt.contains("eve> hello"),
        "up-arrow recalled the submitted line onto the prompt: {last_prompt:?}\n{pane}"
    );

    let history_path = dir.join("history.txt");
    let history =
        std::fs::read_to_string(&history_path).expect("the interactive run wrote its history file");
    assert!(
        history.lines().any(|line| line == "hello"),
        "submitted line persisted to history: {history:?}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&history_path)
            .expect("history file metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "history file is owner-only");
    }
}
