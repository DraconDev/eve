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
use std::time::{Duration, Instant};

/// The frame size every check here is made at. Fixed, because a golden
/// at a fixed size is reviewable and a test at "whatever the terminal
/// happens to be" is not.
const COLUMNS: u16 = 80;
const ROWS: u16 = 24;

/// How long a wait for evidence may take before the harness gives up
/// and reports what it saw.
const EVIDENCE_TIMEOUT: Duration = Duration::from_secs(20);

/// How long the teardown waits for the surface to print its own exit
/// status.
const EXIT_TIMEOUT: Duration = Duration::from_secs(30);

/// The key a masked-prompt case types. It is a canary, not a
/// credential: the case asserts that this text never reaches the
/// screen, and a real key would have no business being typed here.
const CANARY_KEY: &str = "CANARY-KEY-4F2C-NOT-A-CREDENTIAL";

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

/// The first `stty` on PATH, as an absolute path.
///
/// The shims below need the real thing by name: they put a `stty` of
/// their own in front of the PATH for the pane, and a shim that
/// called `stty` would call itself.
///
/// The path is deliberately *not* canonicalized. On this platform
/// `stty` is a symlink to the coreutils multicall, and resolving it
/// would hand the shim a `coreutils` that no longer knows it was
/// asked to be `stty` — a shim that fails every call leaves the
/// surface on its non-interactive path, which is a very different
/// surface than the one under test.
fn real_stty() -> String {
    for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
        let candidate = dir.join("stty");
        if candidate.is_file() {
            return candidate.to_string_lossy().into_owned();
        }
    }
    panic!(
        "stty not found in PATH. The interactive surface puts the terminal in raw \
         mode through stty, and the pty gate cannot drive a terminal it cannot \
         configure."
    );
}

/// The pane and whatever tmux said about it. A capture of a session
/// that is not there is an empty string, not an error, so the stderr
/// is the only thing that says why the pane was empty.
fn run_pane(tmux: &str, session: &str) -> (String, String) {
    let output = Command::new(tmux)
        .args(["capture-pane", "-p", "-t", session])
        .output()
        .unwrap_or_else(|error| panic!("tmux capture-pane failed to start: {error}"));
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// A piece of text the pane has to carry.
///
/// The count matters: a recalled line looks exactly like the line
/// that was submitted, so the recall is only visible as a second copy
/// of it on the screen.
#[derive(Clone, Copy)]
struct Evidence {
    text: &'static str,
    count: usize,
}

impl Evidence {
    fn once(text: &'static str) -> Self {
        Self { text, count: 1 }
    }

    fn times(text: &'static str, count: usize) -> Self {
        Self { text, count }
    }
}

fn has_evidence(pane: &str, evidence: &[Evidence]) -> bool {
    evidence
        .iter()
        .all(|want| pane.matches(want.text).count() >= want.count)
}

/// One step of the scripted interaction.
///
/// The script is evidence-driven: a step waits for what the next one
/// reacts to, rather than for a fixed interval. An interval is a
/// guess about the surface's speed, and the guess is what made this
/// group flaky.
enum Step {
    /// Press one key.
    Press(&'static str),
    /// Type text, one character at a time. A burst arrives as one
    /// paste and is answered differently than the same keys typed.
    Type(&'static str),
    /// Wait for the pane to show this text.
    Wait(&'static str),
    /// Wait this many seconds. Only for stepping into a window the
    /// harness has widened on purpose.
    Sleep(f64),
}

/// What happens to the surface once the frame has been captured.
enum Teardown {
    /// Send Ctrl-D and read the loop's own exit status.
    Leave,
    /// Kill the session. The frame being asserted is the last one,
    /// and a teardown key would erase it.
    Keep,
    /// Leave the loop on its own and read the exit status it printed.
    Wait,
}

/// One pty case: what to do, and what to look for.
struct Case<'a> {
    /// The steps of the interaction.
    script: &'a [Step],
    /// Extra environment for the pane.
    env: &'a [(&'a str, String)],
    /// What to do with the surface after the capture.
    teardown: Teardown,
    /// The evidence the final capture waits for.
    wait_for: &'a [Evidence],
}

/// One pty run: the captured frame, and what the harness learned
/// while getting it.
struct Run {
    /// The frame, as the operator saw it.
    screen: Vec<String>,
    /// The loop's own exit status, when the teardown waited for it.
    exit: i32,
    /// How long the capture waited for the evidence, in seconds, and
    /// whether the pane was empty when it gave up. An empty pane is a
    /// session that ended, not a surface that said nothing, and the
    /// two want different fixes.
    waited: f64,
    pane_empty: bool,
    /// What tmux said about the pane.
    pane_error: String,
}

/// Wait until the pane carries every piece of evidence, bounded.
///
/// Returns the last pane, how long the wait took, whether the pane
/// was empty, and whatever tmux said about it. A session that is
/// gone ends the wait early: there is nothing left to wait for, and
/// the twenty seconds of waiting for it are only a slower way to
/// report the same dead pane.
fn wait_for_evidence(
    tmux: &str,
    session: &str,
    evidence: &[Evidence],
    timeout: Duration,
) -> (String, f64, bool, String) {
    let started = Instant::now();
    let deadline = started + timeout;
    loop {
        let (text, error) = run_pane(tmux, session);
        if has_evidence(&text, evidence) || !error.is_empty() || Instant::now() >= deadline {
            let empty = text.is_empty();
            return (text, started.elapsed().as_secs_f64(), empty, error);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Wait for the surface to print its own exit status into the pane.
fn wait_for_exit(tmux: &str, session: &str) -> i32 {
    let deadline = Instant::now() + EXIT_TIMEOUT;
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(250));
        let (text, _) = run_pane(tmux, session);
        if let Some(index) = text.find("__EVE_EXIT__") {
            let rest = &text[index + "__EVE_EXIT__".len()..];
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            return digits.parse().unwrap_or(-1);
        }
    }
    -1
}

fn run_surface(name: &str, dir: &Path, binary: &str, case: Case<'_>) -> Run {
    let tmux = tmux();
    let _serial = PTY_SERIAL.lock().unwrap_or_else(|error| error.into_inner());
    let session = format!("eve-pty-{name}-{}", std::process::id());
    let _ = Command::new(&tmux)
        .args(["kill-session", "-t", &session])
        .output();
    // A failure must not leave a stray session behind the suite: a
    // pane that outlives its case keeps a terminal, a surface, and a
    // shell alive for the rest of the run.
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

    // Point the credential store (and with it the catalog cache and
    // the per-project last-model memory, which live in the same
    // directory) at scratch. Without this the surface resolves them
    // against the operator's real `~/.config/eve`, so every case here
    // wrote a `last-model--<scratch>...json` file into the developer's
    // home: 1,500 of them accumulated in this repo's checkout alone,
    // one per run, and nothing ever prunes them.
    let mut environment =
        format!("EVE_HISTORY_FILE={dir}/history.txt EVE_CREDENTIALS_FILE={dir}/credentials.env");
    for (key, value) in case.env {
        environment.push_str(&format!(" {key}={value}"));
    }
    // The trailing `sleep` in the pane script is the session's
    // lifetime, and it has to outlast every wait this harness makes:
    // a session that ends first takes its pane with it, and a capture
    // of a gone pane is an empty string rather than an error.
    let script =
        format!("cd {dir} && {environment} {binary} chat; printf '__EVE_EXIT__%d__' $?; sleep 300");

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

    // Wait for the prompt instead of sleeping a fixed interval: the
    // surface is ready when it prompts, and a key typed at an empty
    // pane lands in the shell behind it.
    let mut prompted = false;
    for _ in 0..80 {
        if run_pane(&tmux, &session).0.contains("eve>") {
            prompted = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    assert!(
        prompted,
        "the loop never prompted, so the keys may have been typed into the \
         shell instead of the loop:\n{}",
        run_pane(&tmux, &session).0
    );

    for step in case.script {
        match *step {
            Step::Press(key) => send(key),
            Step::Type(text) => {
                for character in text.chars() {
                    send(&character.to_string());
                    std::thread::sleep(Duration::from_millis(60));
                }
            }
            Step::Wait(shows) => {
                let (text, waited, empty, error) =
                    wait_for_evidence(&tmux, &session, &[Evidence::once(shows)], EVIDENCE_TIMEOUT);
                assert!(
                    !empty && has_evidence(&text, &[Evidence::once(shows)]),
                    "the pane never showed {shows:?} \
                     (waited {waited:.1}s, pane empty: {empty}, tmux said: {error:?}):\n{text}"
                );
            }
            Step::Sleep(seconds) => std::thread::sleep(Duration::from_secs_f64(seconds)),
        }
    }

    // Let the last frame land before looking at it. This is deliberately
    // before the teardown: a pane captured after the surface has left
    // shows the shell that replaced it, which is how a fixture ends up
    // asserting about the wrong thing entirely.
    let (text, waited, pane_empty, pane_error) =
        wait_for_evidence(&tmux, &session, case.wait_for, EVIDENCE_TIMEOUT);
    let screen: Vec<String> = text.lines().map(str::to_string).collect();

    let exit = match case.teardown {
        Teardown::Keep => -1,
        Teardown::Leave => {
            send("C-d");
            wait_for_exit(&tmux, &session)
        }
        Teardown::Wait => wait_for_exit(&tmux, &session),
    };
    // The session goes either way: the pane belongs to the harness,
    // and a stray session outlives the case that made it. The guard
    // sees to it even when an assertion unwinds past this point.
    let _ = Command::new(&tmux)
        .args(["kill-session", "-t", &session])
        .output();

    Run {
        screen,
        exit,
        waited,
        pane_empty,
        pane_error,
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

/// Write a `stty` shim and return the directory it lives in.
///
/// The shim is what the pane finds as `stty`: the surface configures
/// the terminal through it, so a shim can widen the window the
/// surface is vulnerable in, or make one of its calls fail.
fn write_shim(dir: &Path, script: &str) -> PathBuf {
    let shim = dir.join("shim");
    std::fs::create_dir_all(&shim).expect("the shim directory is created");
    let path = shim.join("stty");
    std::fs::write(&path, script).expect("the stty shim is written");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("the stty shim is executable");
    }
    shim
}

/// A `stty` that lingers after every mode change.
///
/// The surface puts the terminal in raw mode for the line it is
/// reading and restores the operator's own settings when the line is
/// done. A `/login` line is followed by a second read — the masked key
/// prompt — and the surface has to stay in raw mode across the two.
/// If it does not, the terminal is briefly back in canonical mode,
/// and a Ctrl-C that lands in that gap is not a cancel: the tty turns
/// it into a SIGINT for the whole foreground process group.
///
/// The gap is a couple of milliseconds wide, which is not something a
/// test can aim at. This shim makes it wide: it runs the real `stty`
/// first and *then* lingers, so the surface sits in the operator's
/// settings for a whole second after every mode change. A Ctrl-C
/// stepped into that window lands in it on purpose.
fn stty_shim(dir: &Path) -> PathBuf {
    let real = real_stty();
    let script = [
        "#!/bin/sh",
        "case \"$1\" in",
        "  -g|size) exec {real} \"$@\" ;;",
        "esac",
        "{real} \"$@\" || exit $?",
        "sleep 1",
        "",
    ]
    .iter()
    .map(|line| line.replace("{real}", &real))
    .collect::<Vec<_>>()
    .join("\n");
    write_shim(dir, &script)
}

/// A `stty` that refuses the second raw-mode request.
///
/// The surface asks for raw mode once per edited line. The masked key
/// read used to ask for it a second time, and when that second
/// request failed it fell back to reading the key with a plain line
/// read — in the operator's own terminal mode, where the tty echoes
/// what is typed. A key that reaches the screen in cleartext is a
/// credential in the scrollback.
///
/// This shim counts its raw-mode requests and refuses the second one,
/// so the case can watch what the surface does with a terminal it
/// cannot put into raw mode.
fn stty_shim_refusing_second_raw(dir: &Path) -> PathBuf {
    let real = real_stty();
    let counter = dir.join("raw-count");
    let script = [
        "#!/bin/sh",
        "case \"$1\" in",
        "  -g|size) exec {real} \"$@\" ;;",
        "  raw)",
        "    count=$(cat \"{counter}\" 2>/dev/null || echo 0)",
        "    count=$((count + 1))",
        "    echo \"$count\" > \"{counter}\"",
        "    if [ \"$count\" -eq 2 ]; then exit 1; fi",
        "    ;;",
        "esac",
        "{real} \"$@\" || exit $?",
        "",
    ]
    .iter()
    .map(|line| {
        line.replace("{real}", &real)
            .replace("{counter}", &counter.to_string_lossy())
    })
    .collect::<Vec<_>>()
    .join("\n");
    write_shim(dir, &script)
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
        Case {
            script: &[
                Step::Type("hello"),
                Step::Wait("eve> hello"),
                Step::Press("Enter"),
            ],
            env: &[],
            teardown: Teardown::Leave,
            wait_for: &[Evidence::once("echo: hello")],
        },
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
#[test]
fn slash_quit_leaves_the_loop_with_status_zero() {
    let run = run_surface(
        "quit",
        &scratch("quit"),
        env!("CARGO_BIN_EXE_eve"),
        Case {
            script: &[
                Step::Type("/quit"),
                Step::Wait("eve> /quit"),
                Step::Press("Enter"),
            ],
            env: &[],
            teardown: Teardown::Wait,
            wait_for: &[Evidence::once("__EVE_EXIT__")],
        },
    );
    assert_eq!(
        run.exit,
        0,
        "`/quit` left the loop with status 0; the pane was:\n{}",
        run.screen.join("\n")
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
/// (`Teardown::Keep`), because the helper's Ctrl-D teardown would
/// be correct editor behavior (ignored on a non-empty line) and
/// still erase the frame being asserted.
#[test]
fn tab_completes_a_partial_slash_command_on_a_real_terminal() {
    let run = run_surface(
        "tab",
        &scratch("tab"),
        env!("CARGO_BIN_EXE_eve"),
        Case {
            script: &[
                Step::Type("/mod"),
                Step::Wait("eve> /mod"),
                Step::Press("Tab"),
            ],
            env: &[],
            teardown: Teardown::Keep,
            wait_for: &[Evidence::once("eve> /model")],
        },
    );
    let pane = run.screen.join("\n");
    assert!(
        pane.contains("eve> /model"),
        "Tab extended /mod to the shared /model prefix on the prompt line:\n{pane}"
    );
    assert!(
        pane.contains("Tab/Enter picks"),
        "the startup hint names how a suggestion is taken, or completion stays invisible:\n{pane}"
    );
}

/// Typing a partial slash command — no Tab — already shows the
/// matching options under the prompt on a real terminal.
///
/// The prompt line itself only ever holds `/mo` here, so seeing
/// `/model` on its own line proves the auto-shown list rendered.
#[test]
fn typing_a_slash_command_shows_options_without_tab() {
    let run = run_surface(
        "opts",
        &scratch("opts"),
        env!("CARGO_BIN_EXE_eve"),
        Case {
            script: &[Step::Type("/mo")],
            env: &[],
            teardown: Teardown::Keep,
            wait_for: &[Evidence::once("┌")],
        },
    );
    let pane = run.screen.join("\n");
    assert!(
        run.screen
            .iter()
            .any(|line| line.contains("┌") && line.contains("commands")),
        "the menu is a titled block:\n{pane}"
    );
    assert!(
        run.screen
            .iter()
            .any(|line| line.contains('│') && line.contains("/model")),
        "the candidates are inside the block:\n{pane}"
    );
}

/// A secret-shaped file is never offered by the mention picker.
///
/// The first cut of the picker listed every directory entry, so it
/// recommended `.env` and `id_rsa` — names the resolver refuses on
/// submit, because mention content ships to the provider with no
/// approval prompt. A picker that recommends a file the resolver then
/// rejects is worse than no picker.
#[test]
fn the_mention_picker_never_offers_a_secret_shaped_file() {
    let dir = scratch("mention-secret");
    std::fs::create_dir_all(&dir).expect("scratch directory");
    std::fs::write(dir.join(".env"), "KEY=secret\n").expect("scratch .env");
    std::fs::write(dir.join("id_rsa"), "PRIVATE\n").expect("scratch key");
    std::fs::write(dir.join("README.md"), "ok\n").expect("scratch file");
    let run = run_surface(
        "mention-secret",
        &dir,
        env!("CARGO_BIN_EXE_eve"),
        Case {
            script: &[Step::Type("@")],
            env: &[],
            teardown: Teardown::Keep,
            wait_for: &[Evidence::once("┌ files ·")],
        },
    );
    let pane = run.screen.join("\n");
    assert!(
        run.screen
            .iter()
            .any(|line| line.contains('│') && line.contains("@README.md")),
        "the ordinary file is offered:\n{pane}"
    );
    for refused in ["@.env", "@id_rsa"] {
        assert!(
            !run.screen.iter().any(|line| line.contains(refused)),
            "{refused} is refused on submit and must not be offered:\n{pane}"
        );
    }
}

/// Typing `@` opens a picker over the project's files, and Enter
/// takes the pick.
///
/// The mention *resolved* — the resolver strips the `@` and inlines
/// the file — but there was no picker: the completer kept the `@`
/// attached, so `@src/ma` looked for a directory named `@src` and
/// found nothing. Typing `@` and a file name offered no candidates
/// at all.
#[test]
fn typing_a_mention_offers_the_projects_files() {
    let dir = scratch("mention");
    std::fs::create_dir_all(dir.join("src")).expect("scratch src directory");
    std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").expect("scratch file");
    let run = run_surface(
        "mention",
        &dir,
        env!("CARGO_BIN_EXE_eve"),
        Case {
            script: &[Step::Type("@src/ma")],
            env: &[],
            teardown: Teardown::Keep,
            wait_for: &[Evidence::once("┌ files ·")],
        },
    );
    let pane = run.screen.join("\n");
    assert!(
        run.screen.iter().any(|line| line.contains("┌ files ·")),
        "the mention picker is titled:\n{pane}"
    );
    assert!(
        run.screen
            .iter()
            .any(|line| line.contains('│') && line.contains("@src/main.rs")),
        "the project's file is offered:\n{pane}"
    );
}

/// The word motions work on a real terminal.
///
/// The editor had no word-wise movement at all: Ctrl-Right arrived,
/// was consumed, and did nothing, and a long argument cost one
/// keypress per character. These are the bindings an operator's
/// fingers reach for before they read any listing, so they have to
/// work on the terminal and not only in a unit test.
///
/// The editor repaints the prompt line in place, so the pane shows
/// the *current* buffer and nothing else: the marker character is
/// typed last, and its position in the line is what says where the
/// caret was.
#[test]
fn the_word_motions_work_on_a_real_terminal() {
    let run = run_surface(
        "wordmove",
        &scratch("wordmove"),
        env!("CARGO_BIN_EXE_eve"),
        Case {
            script: &[
                Step::Type("alpha beta gamma"),
                // Alt-B: the caret moves back one word, to the start of
                // "gamma".
                Step::Press("M-b"),
                Step::Type("X"),
            ],
            env: &[],
            teardown: Teardown::Keep,
            wait_for: &[Evidence::once("eve> alpha beta Xgamma")],
        },
    );
    let pane = run.screen.join("\n");
    assert!(
        pane.contains("eve> alpha beta Xgamma"),
        "Alt-B moved the caret back one word:\n{pane}"
    );
}

/// The word kills work on a real terminal.
///
/// `Ctrl-W` on a line whose last word is "gamma" leaves the word and
/// the space before it, and the caret where the word was — so a
/// marker typed next lands exactly there.
#[test]
fn the_word_kills_work_on_a_real_terminal() {
    let run = run_surface(
        "wordkill",
        &scratch("wordkill"),
        env!("CARGO_BIN_EXE_eve"),
        Case {
            script: &[
                Step::Type("alpha beta gamma"),
                Step::Press("C-w"),
                Step::Type("X"),
            ],
            env: &[],
            teardown: Teardown::Keep,
            wait_for: &[Evidence::once("eve> alpha beta X")],
        },
    );
    let pane = run.screen.join("\n");
    assert!(
        pane.contains("eve> alpha beta X"),
        "Ctrl-W killed the word before the caret:\n{pane}"
    );
}

/// A slash command's argument choices show under the prompt
/// without Tab, on a real terminal.
///
/// Every argument source used to report "not a menu", so the only list
/// `/` ever painted was the command names. A bare `/policy` left the
/// operator to remember whether the rules were allow/ask/deny, and the
/// choice was only discoverable by pressing Tab. The menu is exactly
/// the surface that does not require remembering, so an argument that
/// names a finite set paints one — with a title that names the set
/// rather than the misleading "commands".
#[test]
fn typing_a_command_argument_shows_its_choices() {
    let run = run_surface(
        "argopts",
        &scratch("argopts"),
        env!("CARGO_BIN_EXE_eve"),
        Case {
            script: &[Step::Type("/policy ")],
            env: &[],
            teardown: Teardown::Keep,
            wait_for: &[Evidence::once("┌ policies ·")],
        },
    );
    let pane = run.screen.join("\n");
    assert!(
        run.screen.iter().any(|line| line.contains("┌ policies ·")),
        "the argument menu titles its own list:\n{pane}"
    );
    for choice in ["allow", "ask", "deny"] {
        assert!(
            run.screen
                .iter()
                .any(|line| line.contains('│') && line.contains(choice)),
            "the choices are inside the block, missing {choice}:\n{pane}"
        );
    }
    // The footer says what the list is, not just what the names are.
    assert!(
        pane.contains("approval policy"),
        "the footer describes the choice:\n{pane}"
    );
}

/// The fullscreen menu still lists the commands with a `commands`
/// title, so the new argument menus did not take over the command list.
#[test]
fn the_command_menu_still_titles_itself_commands() {
    let run = run_surface(
        "cmdopts",
        &scratch("cmdopts"),
        env!("CARGO_BIN_EXE_eve"),
        Case {
            script: &[Step::Type("/po")],
            env: &[],
            teardown: Teardown::Keep,
            wait_for: &[Evidence::once("┌ commands ·")],
        },
    );
    let pane = run.screen.join("\n");
    assert!(
        run.screen
            .iter()
            .any(|line| line.contains("┌ commands ·") && line.contains("of")),
        "the command menu keeps its own title:\n{pane}"
    );
    assert!(
        !pane.contains("┌ policies ·"),
        "a partial command name is not an argument menu:\n{pane}"
    );
}

/// First paint on a real terminal is the styled startup board,
/// and a slash-command answer renders as a `▌` pretty board —
/// the visibility layer pipes never see.
#[test]
fn startup_board_and_pretty_boards_render_on_a_real_terminal() {
    let run = run_surface(
        "board",
        &scratch("board"),
        env!("CARGO_BIN_EXE_eve"),
        Case {
            script: &[
                Step::Type("/status"),
                Step::Wait("eve> /status"),
                Step::Press("Enter"),
            ],
            env: &[],
            teardown: Teardown::Keep,
            wait_for: &[Evidence::once("▌ posture:")],
        },
    );
    let pane = run.screen.join("\n");
    assert!(
        pane.contains('╭') && pane.contains("eve 0.1.0"),
        "the startup board renders at first paint:\n{pane}"
    );
    // The board files its facts, and the standing notice is one of
    // them: a surface that describes Eve's own authority says so.
    assert!(
        pane.contains("model") && pane.contains("not a sandbox"),
        "the startup board carries the facts:\n{pane}"
    );
    assert!(
        pane.contains("▌ posture:"),
        "the /status answer renders as a pretty board:\n{pane}"
    );
}

/// In-chat `/login` prompts for a masked key and Ctrl-C aborts
/// it cleanly — the login the startup board points at, available
/// without leaving the session.
///
/// The credential store is pointed at a scratch file: this case
/// aborts the login, so nothing should be written, and a fixture
/// that stores a key in the operator's real store because it
/// misfired is not a fixture worth having.
#[test]
fn in_chat_login_masks_the_key_and_ctrl_c_aborts() {
    let dir = scratch("login");
    let credentials = dir.join("credentials.env");
    let run = run_surface(
        "login",
        &dir,
        env!("CARGO_BIN_EXE_eve"),
        Case {
            script: &[
                Step::Type("/login minimax"),
                Step::Wait("eve> /login minimax"),
                Step::Press("Enter"),
                Step::Wait("minimax key:"),
                Step::Press("C-c"),
            ],
            env: &[(
                "EVE_CREDENTIALS_FILE",
                credentials.to_string_lossy().into_owned(),
            )],
            teardown: Teardown::Keep,
            wait_for: &[Evidence::once("login aborted: nothing stored")],
        },
    );
    let pane = run.screen.join("\n");
    // The scripted wait above proves the masked prompt appeared before
    // Ctrl-C; after cancellation, the final screen need only show the
    // settled abort result.
    assert!(
        pane.contains("login aborted: nothing stored"),
        "Ctrl-C aborts the login:\n{pane}"
    );
    assert!(
        !run.pane_empty && run.pane_error.is_empty(),
        "the session survived the abort (waited {:.1}s, tmux said: {:?}):\n{pane}",
        run.waited,
        run.pane_error
    );
    assert!(!credentials.exists(), "an aborted login stores nothing");
}

/// A failed in-chat login fails the run.
///
/// The line surface's `/login` is the one credential operation an
/// operator can start from inside a session, and it ends the process
/// with the same status the argv surface gives it: `eve login` exits
/// non-zero when nothing was stored, and so does `eve chat` whose
/// `/login` stored nothing. A run that reported success after a
/// refused key would be a run that lied about the one thing the
/// operator asked for — and the two surfaces would disagree about
/// whether the same operation happened at all.
#[test]
fn a_failed_in_chat_login_fails_the_run() {
    let dir = scratch("login-failed");
    let credentials = dir.join("credentials.env");
    let run = run_surface(
        "login-failed",
        &dir,
        env!("CARGO_BIN_EXE_eve"),
        Case {
            script: &[
                Step::Type("/login openai"),
                Step::Wait("eve> /login openai"),
                Step::Press("Enter"),
                Step::Wait("openai key:"),
                // An empty key: the provider needs one, so the
                // operation is refused.
                Step::Press("Enter"),
            ],
            env: &[(
                "EVE_CREDENTIALS_FILE",
                credentials.to_string_lossy().into_owned(),
            )],
            teardown: Teardown::Leave,
            wait_for: &[Evidence::once("empty key: nothing stored")],
        },
    );
    let pane = run.screen.join("\n");
    assert!(
        pane.contains("empty key: nothing stored"),
        "the refused key is reported (waited {:.1}s, pane empty: {}, tmux said: {:?}):\n{pane}",
        run.waited,
        run.pane_empty,
        run.pane_error
    );
    assert!(!credentials.exists(), "a refused key stores nothing");
    assert_ne!(
        run.exit, 0,
        "a login that stored nothing is a failed run, the way `eve login` \
         is:\n{pane}"
    );
}

/// A Ctrl-C that lands while the surface is between the submitted
/// line and the masked key prompt aborts the login; it does not
/// take the session down.
///
/// This is the transition, not the prompt. The surface reads the
/// `/login` line, and then reads the key behind a mask — two reads,
/// one interaction. If the terminal is back in the operator's own
/// settings between them, a Ctrl-C there is not a cancel: the tty
/// turns the byte into a SIGINT for the foreground process group,
/// and the session goes down with the shell behind it.
///
/// The gap is milliseconds wide, so the pane runs against a `stty`
/// that lingers after every mode change and makes the window a
/// second long. The Ctrl-C is stepped into that window, and the
/// case fails if the session dies: a cancel that takes the
/// operator's session with it is not a cancel.
#[test]
fn a_ctrl_c_in_the_login_transition_aborts_the_login_and_keeps_the_session() {
    let dir = scratch("transition");
    let credentials = dir.join("credentials.env");
    let shim = stty_shim(&dir);
    let run = run_surface(
        "transition",
        &dir,
        env!("CARGO_BIN_EXE_eve"),
        Case {
            script: &[
                Step::Type("/login minimax"),
                Step::Wait("eve> /login minimax"),
                Step::Press("Enter"),
                // Into the window the shim opened: the surface is
                // between the two reads, with the terminal back in
                // the operator's settings, for a whole second.
                Step::Sleep(0.3),
                Step::Press("C-c"),
            ],
            env: &[
                ("PATH", format!("{}:$PATH", shim.display())),
                (
                    "EVE_CREDENTIALS_FILE",
                    credentials.to_string_lossy().into_owned(),
                ),
            ],
            teardown: Teardown::Keep,
            wait_for: &[
                Evidence::once("minimax key:"),
                Evidence::once("login aborted: nothing stored"),
            ],
        },
    );
    let pane = run.screen.join("\n");
    assert!(
        !run.pane_empty && run.pane_error.is_empty(),
        "the session survived a Ctrl-C in the login transition \
         (waited {:.1}s, tmux said: {:?}):\n{pane}",
        run.waited,
        run.pane_error
    );
    assert!(
        pane.contains("login aborted: nothing stored"),
        "the Ctrl-C aborted the login instead of signalling the process group:\n{pane}"
    );
    assert!(!credentials.exists(), "an aborted login stores nothing");
}

/// The masked key prompt never puts the key on the screen, even
/// when the surface cannot put the terminal into raw mode for it.
///
/// The surface asks for raw mode once per edited line. The masked
/// key read used to ask for it a second time, and when that second
/// request failed it fell back to reading the key with a plain line
/// read — in the operator's own terminal mode, where the tty echoes
/// what is typed. A key that reaches the screen in cleartext is a
/// credential in the scrollback.
///
/// The pane runs against a `stty` that refuses the second raw-mode
/// request, and the case types a canary: it must not reach the
/// screen.
#[test]
fn the_masked_key_prompt_never_echoes_the_key() {
    let dir = scratch("masked");
    let credentials = dir.join("credentials.env");
    let shim = stty_shim_refusing_second_raw(&dir);
    let run = run_surface(
        "masked",
        &dir,
        env!("CARGO_BIN_EXE_eve"),
        Case {
            script: &[
                Step::Type("/login minimax"),
                Step::Wait("eve> /login minimax"),
                Step::Press("Enter"),
                Step::Wait("minimax key:"),
                Step::Type(CANARY_KEY),
                Step::Press("Enter"),
            ],
            env: &[
                ("PATH", format!("{}:$PATH", shim.display())),
                (
                    "EVE_CREDENTIALS_FILE",
                    credentials.to_string_lossy().into_owned(),
                ),
            ],
            teardown: Teardown::Keep,
            wait_for: &[Evidence::once("minimax key:")],
        },
    );
    let pane = run.screen.join("\n");
    assert!(
        !pane.contains(CANARY_KEY),
        "the key was not echoed on the screen (waited {:.1}s, pane empty: {}, \
         tmux said: {:?}):\n{pane}",
        run.waited,
        run.pane_empty,
        run.pane_error
    );
}

/// Up-arrow on a real terminal recalls the last submitted line,
/// and the history that served it is an owner-only bounded file.
///
/// The file half matters as much as the recall half: prompt
/// history is a record of everything the operator asked, so its
/// mode is asserted here, at the surface that creates it, rather
/// than only in the store's unit tests. The run is killed after
/// capture (`Teardown::Keep`) so the recalled line stays on the
/// prompt being asserted; the history file was written at submit
/// time, before the kill.
///
/// The recall is only visible as a *second* copy of the submitted
/// line: the prompt it was submitted on still reads `eve> hello`,
/// and so does the prompt it was recalled onto.
#[test]
fn up_arrow_recalls_history_and_the_history_file_is_owner_only() {
    let dir = scratch("hist");
    let run = run_surface(
        "hist",
        &dir,
        env!("CARGO_BIN_EXE_eve"),
        Case {
            script: &[
                Step::Type("hello"),
                Step::Wait("eve> hello"),
                Step::Press("Enter"),
                Step::Wait("echo: hello"),
                Step::Press("Up"),
            ],
            env: &[],
            teardown: Teardown::Keep,
            wait_for: &[Evidence::times("eve> hello", 2)],
        },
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
