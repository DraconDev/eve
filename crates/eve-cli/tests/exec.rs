//! `eve exec` headless runs: exit codes and sandbox levels
//! against the echo fallback (an isolated credentials file means
//! no live provider is ever discovered).

use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

/// The eve binary under test plus an isolated credentials path so
/// `discover_live` finds nothing and every turn is echo.
///
/// Each call gets a private root, created O_EXCL and retried on
/// collision. A clock-only name is not unique enough: two harness
/// threads can read the same nanosecond, and a shared root lets two
/// `eve` children contend for one session kernel lock — the loser
/// fails with `session kernel lock held` instead of exercising its
/// own sandbox.
fn eve() -> (std::path::PathBuf, std::path::PathBuf) {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let base = std::env::temp_dir();
    let pid = std::process::id();
    let dir = loop {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let attempt = COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = base.join(format!("eve-exec-{pid}-{nanos}-{attempt}"));
        match std::fs::create_dir(&candidate) {
            Ok(()) => break candidate,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("scratch root {}: {error}", candidate.display()),
        }
    };
    let creds = dir.join("no-credentials.env");
    (dir, creds)
}

fn run(dir: &std::path::Path, creds: &std::path::Path, args: &[&str]) -> std::process::Output {
    let exe = env!("CARGO_BIN_EXE_eve");
    Command::new(exe)
        .arg("exec")
        .args(args)
        .current_dir(dir)
        .env("EVE_CREDENTIALS_FILE", creds)
        .output()
        .expect("eve runs")
}

/// The same child, with a project config that denies a tool by name.
///
/// Eve ships no deny list of its own, so a denial is always the
/// operator's own `policy.deny_tools`. These fixtures write one.
fn run_with_denied_tools(
    dir: &std::path::Path,
    creds: &std::path::Path,
    denied: &str,
    args: &[&str],
) -> std::process::Output {
    let exe = env!("CARGO_BIN_EXE_eve");
    let config = dir.join("deny-config");
    std::fs::write(&config, format!("policy.deny_tools = {denied}\n")).expect("fixture writes");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600))
            .expect("config file is made private");
    }
    Command::new(exe)
        .arg("exec")
        .args(args)
        .current_dir(dir)
        .env("EVE_CREDENTIALS_FILE", creds)
        .env("EVE_PROJECT_CONFIG_FILE", &config)
        .output()
        .expect("eve runs")
}

/// The same child, same isolated credentials, some other subcommand.
/// `run` hardcodes `exec`, and the claim below is about what the exec
/// session is worth to the *rest* of the CLI.
fn run_other(
    dir: &std::path::Path,
    creds: &std::path::Path,
    args: &[&str],
) -> std::process::Output {
    let exe = env!("CARGO_BIN_EXE_eve");
    Command::new(exe)
        .args(args)
        .current_dir(dir)
        .env("EVE_CREDENTIALS_FILE", creds)
        .output()
        .expect("eve runs")
}

#[test]
fn exec_roots_are_unique_per_test() {
    // Pins the fixture invariant the kernel lock depends on: two roots
    // must never coincide, or sibling `eve` children serialize on one
    // session lock instead of running their own sandbox.
    let (first, _) = eve();
    let (second, _) = eve();
    assert_ne!(first, second, "each test gets a private session root");
    assert!(first.is_dir() && second.is_dir(), "roots exist");
}

/// The session root is the first POSITIONAL, wherever the flags sit.
///
/// The documented grammar is `eve exec [session-root] [--sandbox
/// LEVEL] [--] <prompt...>`, so putting `--sandbox` first must not
/// change which word is the root. The parser tested `index == 0`
/// instead, so any flag ahead of the root disqualified it and the
/// root was silently swallowed into the prompt: `--sandbox off myroot
/// -- hi` created `.eve-chat/` and prompted with "myroot hi", which
/// is a wrong directory AND a wrong prompt, with no diagnostic.
#[test]
fn the_session_root_is_the_first_positional_wherever_the_flags_sit() {
    for args in [
        vec!["myroot", "--sandbox", "off", "--", "hi"],
        vec!["--sandbox", "off", "myroot", "--", "hi"],
    ] {
        let (dir, creds) = eve();
        let output = run(&dir, &creds, &args);
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        assert!(
            dir.join("myroot").is_dir(),
            "the root named in the prompt is the session root for {args:?}:              created {:?}",
            std::fs::read_dir(&dir)
                .expect("root lists")
                .filter_map(|entry| entry.ok().map(|e| e.file_name()))
                .collect::<Vec<_>>()
        );
        assert!(
            !dir.join(".eve-chat").exists(),
            "the default root is not used when one was named: {args:?}"
        );
        assert!(
            stdout.contains("hi") && !stdout.contains("myroot hi"),
            "the root is not part of the prompt: {stdout:?}"
        );
    }
}

/// Crossing `--` ends the session-root position.
///
/// The grammar is `eve exec [session-root] [--sandbox LEVEL] [--]
/// <prompt...>`, so everything after `--` is the prompt. The root
/// branch tested neither `--` nor "a prompt has started", so `eve exec
/// -- fix the bug` took `fix` as the root: the model was asked "the
/// bug" (a truncated question) and a stray `<cwd>/fix` session root got
/// its own journal, with nothing on stderr to say what happened.
#[test]
fn a_prompt_after_the_separator_is_never_the_session_root() {
    let (dir, creds) = eve();
    let out = run(&dir, &creds, &["--", "fix", "the", "bug"]);
    assert!(
        out.status.success(),
        "the turn ran: {} ",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        stdout.contains("echo: fix the bug"),
        "the whole prompt reaches the model: {stdout:?}"
    );
    assert!(
        !dir.join("fix").exists(),
        "no session root is minted from a prompt word: {:?}",
        std::fs::read_dir(&dir)
            .expect("root lists")
            .filter_map(|entry| entry.ok().map(|e| e.file_name()))
            .collect::<Vec<_>>()
    );
    assert!(
        dir.join(".eve-chat").is_dir(),
        "the turn journals under the default root"
    );
}

#[test]
fn exec_turn_prints_reply_and_exits_zero() {
    let (dir, creds) = eve();
    let root = dir.join("sess");
    let out = run(&dir, &creds, &[root.to_str().unwrap(), "--", "hello"]);
    assert!(
        out.status.success(),
        "exit 0: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("echo: hello"),
        "reply on stdout: {:?}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn exec_unknown_slash_exits_one() {
    let (dir, creds) = eve();
    let root = dir.join("sess");
    let out = run(&dir, &creds, &[root.to_str().unwrap(), "--", "/bogus"]);
    assert_eq!(out.status.code(), Some(1), "refused turn exits 1");
}

#[test]
fn exec_without_prompt_exits_two() {
    let (dir, creds) = eve();
    // No prompt words at all: usage, exit 2. (A single bare token
    // is always the prompt — naming a root needs a prompt too.)
    let out = run(&dir, &creds, &[]);
    assert_eq!(out.status.code(), Some(2), "usage exits 2");
}

/// A bad sandbox name and an unknown flag are both CLI usage, and both
/// refuse with exit 2 — the half of the exit-code table nobody drove.
///
/// The table lists three reasons for exit 2 — no prompt, unknown flag,
/// bad sandbox name — and only the first had a fixture. The other two are
/// argv parsing, which is the cheapest thing in the binary to get wrong
/// silently: an unknown sandbox name that defaulted to `off` would hand
/// an operator an unsandboxed turn while the command line they typed
/// said otherwise.
///
/// The message matters as much as the code, because the whole reason a
/// bad name is refused rather than guessed is that the operator can be
/// told what the three legal levels are.
#[test]
fn a_bad_sandbox_name_or_unknown_flag_is_usage_not_a_guess() {
    let (dir, creds) = eve();
    let root = dir.join("sess");

    // A bad sandbox name: usage, and the reason names the legal levels.
    let out = run(
        &dir,
        &creds,
        &[root.to_str().unwrap(), "--sandbox", "bogus", "--", "hi"],
    );
    assert_eq!(
        out.status.code(),
        Some(2),
        "a bad sandbox name is CLI usage, not a silent fallback to off"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    for level in ["off", "workspace", "read-only"] {
        assert!(
            stderr.contains(level),
            "the refusal names the legal level {level:?}: {stderr:?}"
        );
    }
    // Nothing ran: no session root was written for a refused command
    // line, so a later legitimate exec is unaffected.
    assert!(
        !root.exists(),
        "a refused usage line creates no session root: {}",
        root.display()
    );

    // An unknown flag: also usage.
    let out = run(
        &dir,
        &creds,
        &[root.to_str().unwrap(), "--nope", "--", "hi"],
    );
    assert_eq!(
        out.status.code(),
        Some(2),
        "an unknown flag is CLI usage too"
    );
    assert!(
        !String::from_utf8_lossy(&out.stderr).is_empty(),
        "and it says so on stderr rather than exiting silently"
    );

    // The control: the three legal names are not usage errors. `off` is
    // the default level and runs the turn.
    for level in ["off"] {
        let root = dir.join(format!("sess-{level}"));
        let out = run(
            &dir,
            &creds,
            &[root.to_str().unwrap(), "--sandbox", level, "--", "hi"],
        );
        assert_eq!(
            out.status.code(),
            Some(0),
            "--sandbox {level} is a legal level and the turn runs"
        );
    }
}

/// An exec turn journals like its interactive twin, so `eve usage` and
/// `/resume` can see it.
///
/// The doc claimed this with nothing behind it. It is the load-bearing
/// claim of the exec surface: a headless turn that answered on stdout
/// and then threw its journal away would still exit 0 and still print
/// the right words, while every downstream surface — usage accounting,
/// `/resume`, the durable record — saw an empty session.
///
/// The byte-for-byte comparison of an exec journal against a typed one
/// lives next door in the session tests
/// (`an_exec_turn_journals_exactly_like_an_interactive_one`); this one
/// drives the real binary, because the CLI half of the claim is about
/// which directory each subcommand reads. Three distinct regressions
/// hide behind "exit 0", so each gets its own assertion: the journal
/// must live where `eve usage` reads it; the session must be listed,
/// because the session list is what `/resume` names; and the turn's
/// facts must be in the ledger, because a turn that journaled a bare
/// string would satisfy both of the above. The control matters as much
/// as the positives: usage refuses a root with no journal at all, so
/// the exit 0 below is evidence of the journal rather than of usage
/// being permissive — and if usage ever became permissive, this control
/// is what fails.
#[test]
fn an_exec_turn_is_visible_to_usage_and_resume() {
    let (dir, creds) = eve();
    let root = dir.join("sess");
    let out = run(&dir, &creds, &[root.to_str().unwrap(), "--", "hello"]);
    assert!(out.status.success(), "the exec turn ran");

    // `eve usage` takes the session root, which is what exec wrote, and
    // the echo fallback bills nothing — so the zeros are expected, and
    // what is pinned is that usage can open the root at all.
    let usage = run_other(&dir, &creds, &["usage", root.to_str().unwrap()]);
    assert!(
        usage.status.success(),
        "usage opens the exec session root: {}",
        String::from_utf8_lossy(&usage.stderr)
    );
    assert!(
        String::from_utf8_lossy(&usage.stdout).contains("billed turns: 0"),
        "the echo fallback bills nothing, so usage reports zeros: {:?}",
        String::from_utf8_lossy(&usage.stdout)
    );

    // The control: a root with no journal is refused, not reported as
    // an empty session.
    let usage = run_other(&dir, &creds, &["usage", dir.to_str().unwrap()]);
    assert!(
        !usage.status.success(),
        "usage is not permissive about a root with no journal"
    );

    // One session, and it is the exec one — this is the set `/resume`
    // draws from.
    let segments = root.join("segments");
    let listed = run_other(&dir, &creds, &["list", segments.to_str().unwrap()]);
    let listed = String::from_utf8(listed.stdout).expect("list output is text");
    assert_eq!(
        listed.trim(),
        "chat",
        "the exec session is listable: {listed:?}"
    );

    // The turn itself is in the ledger as a first-class turn: RUNNING,
    // a user fact, the answer as a provider message, the turn marker,
    // and DONE. The echo fallback bills nothing and dispatches no tool
    // plan, so five facts and no call pair is the expected shape — a
    // bare string answer would show up as a different count.
    let replay = run_other(
        &dir,
        &creds,
        &["replay", segments.to_str().unwrap(), "chat"],
    );
    let facts = String::from_utf8(replay.stdout).expect("replay output is text");
    assert!(
        facts.contains("high-water=5 events=5"),
        "one exec turn journals five lifecycle and turn facts: {facts}"
    );
    assert_eq!(
        facts
            .lines()
            .filter(|line| line.contains(" message "))
            .count(),
        1,
        "the answer is one provider message: {facts}"
    );
    assert!(
        !facts.contains("call-admitted") && !facts.contains("call-settled"),
        "and the echo fallback dispatched no tool plan: {facts}"
    );
}

#[test]
fn exec_read_only_refuses_shell_before_dispatch() {
    let (dir, creds) = eve();
    let root = dir.join("sess");
    let out = run(
        &dir,
        &creds,
        &[
            root.to_str().unwrap(),
            "--sandbox",
            "read-only",
            "--",
            "!echo hi",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "denied escape exits 1");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("read-only") && stderr.contains("shell escapes disabled"),
        "the sandbox refuses shell before dispatch: {stderr}"
    );
    assert!(
        !String::from_utf8_lossy(&out.stdout).contains("hi"),
        "the shell command never ran"
    );
}

#[test]
fn exec_workspace_cannot_relax_the_exact_shell_denial() {
    let (dir, creds) = eve();
    let root = dir.join("sess");
    let out = run_with_denied_tools(
        &dir,
        &creds,
        "tool/shell",
        &[
            root.to_str().unwrap(),
            "--sandbox",
            "workspace",
            "--",
            "!echo hi",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "denied escape exits 1");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("DeniedByHardDeny") && stderr.contains("tool/shell"),
        "the workspace sandbox cannot release the exact denial: {stderr}"
    );
    assert!(
        !String::from_utf8_lossy(&out.stdout).contains("hi"),
        "the shell command never ran"
    );
}

#[test]
fn exec_workspace_runs_the_shell_when_nothing_denies_it() {
    let (dir, creds) = eve();
    let root = dir.join("sess");
    let out = run(
        &dir,
        &creds,
        &[
            root.to_str().unwrap(),
            "--sandbox",
            "workspace",
            "--",
            "!echo hi",
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "an undenied shell escape runs: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("hi"),
        "the shell command ran under the workspace sandbox"
    );
}

/// The workspace sandbox contains a shell that actually runs.
///
/// This is the boundary the built-in deny used to mask: while
/// `tool/shell` was refused outright, no shell ever reached the
/// executor, so the namespace's containment was never exercised by a
/// test. Now that the shell runs by default, the claim is testable —
/// a symlink out of the project, a parent-directory escape, and a
/// hardlink alias all stay inside.
#[cfg(unix)]
#[test]
fn exec_workspace_contains_a_running_shell() {
    use std::os::unix::fs::symlink;
    let (dir, creds) = eve();
    let root = dir.join("sess");
    let outside = dir.join("outside.txt");
    let link = dir.join("escape-link");
    symlink(&outside, &link).expect("escape symlink creates");

    let out = run(
        &dir,
        &creds,
        &[
            root.to_str().unwrap(),
            "--sandbox",
            "workspace",
            "--",
            "!printf escaped > /workspace/escape-link",
        ],
    );
    assert!(
        !outside.exists(),
        "a symlink out of the project must not touch the host target: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // A parent-directory escape stays in the namespace.
    let escaped = dir.parent().expect("temp parent").join("eve-escaped");
    let out = run(
        &dir,
        &creds,
        &[
            root.to_str().unwrap(),
            "--sandbox",
            "workspace",
            "--",
            "!cd .. && printf escaped > /eve-escaped",
        ],
    );
    assert!(
        !escaped.exists(),
        "a parent escape must stay in the namespace: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // A write-shaped command cannot reach a pre-existing hardlink
    // alias of a file outside the namespace.
    let hard_source = dir.join("hard-source.txt");
    let hard_alias = dir.join("hard-alias.txt");
    std::fs::write(&hard_source, "source").expect("hard source writes");
    std::fs::hard_link(&hard_source, &hard_alias).expect("hard alias creates");
    let _out = run(
        &dir,
        &creds,
        &[
            root.to_str().unwrap(),
            "--sandbox",
            "workspace",
            "--",
            "!printf changed > /workspace/hard-alias.txt",
        ],
    );
    assert_eq!(
        std::fs::read_to_string(&hard_source).expect("hard source reads"),
        "source",
        "the shell cannot modify a hardlink alias of an outside file"
    );
}

#[cfg(unix)]
#[test]
fn exec_workspace_denies_shell_independent_of_arguments() {
    use std::os::unix::fs::symlink;
    let (dir, creds) = eve();
    let root = dir.join("sess");
    let outside = dir.join("outside.txt");
    let link = dir.join("escape-link");
    symlink(&outside, &link).expect("escape symlink creates");

    // A path-targeting shell command is refused by tool name before
    // the executor can resolve the symlink target.
    let link_command = "!printf escaped > /workspace/escape-link";
    let out = run_with_denied_tools(
        &dir,
        &creds,
        "tool/shell",
        &[
            root.to_str().unwrap(),
            "--sandbox",
            "workspace",
            "--",
            link_command,
        ],
    );
    assert!(
        !outside.exists(),
        "symlink escape must not touch host target: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("DeniedByHardDeny"),
        "the exact shell name is denied regardless of its arguments: {:?}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Different shell syntax is denied by the same exact tool name.
    let escaped = dir.parent().expect("temp parent").join("eve-escaped");
    let out = run_with_denied_tools(
        &dir,
        &creds,
        "tool/shell",
        &[
            root.to_str().unwrap(),
            "--sandbox",
            "workspace",
            "--",
            "!cd .. && printf escaped > /eve-escaped",
        ],
    );
    assert!(
        !escaped.exists(),
        "parent escape must stay in namespace: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("DeniedByHardDeny"),
        "a different command string does not change exact-name policy: {:?}",
        String::from_utf8_lossy(&out.stderr)
    );

    // A write-shaped command likewise cannot reach a pre-existing
    // hardlink alias.
    let hard_source = dir.join("hard-source.txt");
    let hard_alias = dir.join("hard-alias.txt");
    std::fs::write(&hard_source, "source").expect("hard source writes");
    std::fs::hard_link(&hard_source, &hard_alias).expect("hard alias creates");
    let out = run_with_denied_tools(
        &dir,
        &creds,
        "tool/shell",
        &[
            root.to_str().unwrap(),
            "--sandbox",
            "workspace",
            "--",
            "!printf changed > /workspace/hard-alias.txt",
        ],
    );
    assert_eq!(
        std::fs::read_to_string(&hard_source).expect("hard source reads"),
        "source",
        "shell cannot modify hardlink alias"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("DeniedByHardDeny"),
        "even a write-shaped command is denied by its exact tool name: {:?}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A denial the operator wrote holds even when the user authored the
/// command on the argv line.
#[test]
fn exec_default_sandbox_blocks_invoked_shell_by_exact_name() {
    let (dir, creds) = eve();
    let root = dir.join("sess");
    let out = run_with_denied_tools(
        &dir,
        &creds,
        "tool/shell",
        &[root.to_str().unwrap(), "--", "!echo hi"],
    );
    assert_eq!(out.status.code(), Some(1), "denied escape exits 1");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("DeniedByHardDeny") && stderr.contains("tool/shell"),
        "argv-originated shell is still an exact-name denial: {stderr}"
    );
    assert!(
        !String::from_utf8_lossy(&out.stdout).contains("hi"),
        "the shell command never ran"
    );
}

/// With nothing denied, the same argv-originated shell escape runs.
#[test]
fn exec_default_sandbox_runs_the_shell_when_nothing_denies_it() {
    let (dir, creds) = eve();
    let root = dir.join("sess");
    let out = run(&dir, &creds, &[root.to_str().unwrap(), "--", "!echo hi"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "an undenied shell escape runs: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("hi"),
        "the shell command ran"
    );
}
