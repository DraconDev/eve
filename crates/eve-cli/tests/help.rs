//! `eve <cmd> --help` tests (C11): a leading dash in a path position
//! is a flag, never a path. `--help` prints the command's usage and
//! exits 0; any other dash token is refused with exit 2; neither
//! mints a directory.

use std::path::PathBuf;
use std::process::Command;

fn eve() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_eve"))
}

fn scratch(tag: &str) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    std::env::temp_dir().join(format!("eve-c11-help-{tag}-{}-{id}", std::process::id()))
}

/// `eve chat --help` prints chat's usage and mints nothing — the
/// defect as reported: it used to mint a `--help` directory.
#[test]
fn chat_help_prints_usage_and_mints_no_directory() {
    let dir = scratch("chat-help");
    std::fs::create_dir_all(&dir).unwrap();
    let out = Command::new(eve())
        .args(["chat", "--help"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "chat --help exits 0: {out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("eve [chat [session-root]]"),
        "chat's own usage line: {text:?}"
    );
    assert!(
        !dir.join("--help").exists(),
        "no --help directory was minted"
    );
    assert!(
        !dir.join(".eve-chat").exists(),
        "no default root was minted either"
    );
}

/// The rule is shared, not a chat special-case: `eve state --help`
/// prints state's usage and mints nothing.
#[test]
fn state_help_prints_usage_and_mints_no_directory() {
    let dir = scratch("state-help");
    std::fs::create_dir_all(&dir).unwrap();
    let out = Command::new(eve())
        .args(["state", "--help"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "state --help exits 0: {out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("eve state [session-root]"),
        "state's own usage line: {text:?}"
    );
    assert!(
        !dir.join("--help").exists(),
        "no --help directory was minted"
    );
}

/// Any other dash token in a path position is refused, not minted.
#[test]
fn chat_unknown_flag_is_refused_and_mints_no_directory() {
    let dir = scratch("chat-flag");
    std::fs::create_dir_all(&dir).unwrap();
    let out = Command::new(eve())
        .args(["chat", "--frobnicate"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(!out.status.success(), "an unknown flag exits non-zero");
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(
        text.contains("unknown flag"),
        "the refusal names the token as a flag: {text:?}"
    );
    assert!(
        !dir.join("--frobnicate").exists(),
        "no --frobnicate directory was minted"
    );
}

/// The rule reaches the nested parsers' path positions too: a skill
/// install into `--help` answers with the install usage instead of
/// creating a `--help` skill root.
#[test]
fn skills_install_into_a_flag_is_refused_and_mints_no_directory() {
    let dir = scratch("skills-install");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let out = Command::new(eve())
        .args(["skills", "install", "src", "--help"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "the --help refusal exits 0: {out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("eve skills install <local-dir> [skill-root] [--replace]"),
        "the install usage line: {text:?}"
    );
    assert!(
        !dir.join("--help").exists(),
        "no --help skill root was minted"
    );
}

/// Every per-command `--help` line is the grammar's own line: each
/// path-taking command answers `--help` with its usage, and the full
/// usage carries the same line, so the literals cannot drift apart.
#[test]
fn every_command_help_line_matches_the_full_usage() {
    let dir = scratch("usage-drift");
    std::fs::create_dir_all(&dir).unwrap();
    let full = Command::new(eve())
        .args(["chat", "--frobnicate"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(!full.status.success(), "an unknown flag exits non-zero");
    let full_text = String::from_utf8_lossy(&full.stderr).to_string();
    let cases: &[(&[&str], &str)] = &[
        (&["completion", "--help"], "eve completion <bash|zsh|fish>"),
        (&["chat", "--help"], "eve [chat [session-root]]"),
        (&["usage", "--help"], "eve usage [session-root]"),
        (&["state", "--help"], "eve state [session-root]"),
        (&["doctor", "--help"], "eve doctor [--session-root <path>]"),
        (
            &["report", "--help"],
            "eve report [session-root] [--out <file>]",
        ),
        (
            &["replay", "--help", "some-session"],
            "eve replay <session-segments-dir> <session-id>",
        ),
        (
            &["run", "--headless", "--help"],
            "eve run --headless <session-root> [session-id]",
        ),
        (&["list", "--help"], "eve list [session-root]"),
        (
            &["resume", "--headless", "--help", "some-session"],
            "eve resume --headless <session-root> <session-id>",
        ),
        (&["eval", "run", "--help"], "eve eval run <fixtures-dir>"),
        (
            &["fanout", "--help", "1", "task"],
            "eve fanout <session-root> <workers> <task words...>",
        ),
        (
            &["skills", "list", "--help"],
            "eve skills list [skill-root]",
        ),
        (
            &["skills", "install", "--help"],
            "eve skills install <local-dir> [skill-root] [--replace]",
        ),
        (
            &["skills", "run", "s", "t", "--help"],
            "eve skills run <skill> <tool> [skill-root] [--params <json>] [--timeout <secs>]",
        ),
        (
            &["plugin", "new", "name", "--help"],
            "eve plugin new <name> <dir> [--lang rust|typescript|python]",
        ),
        (
            &["plugin", "dev", "--help"],
            "eve plugin dev [dir] [--watch]",
        ),
        (
            &["plugin", "trace", "--help", "frames"],
            "eve plugin trace <binary> <frames-file> [--timeout <secs>]",
        ),
    ];
    for (args, line) in cases {
        let out = Command::new(eve())
            .args(*args)
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?} exits 0: {out:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains(line), "{args:?} prints its line: {text:?}");
        assert!(
            full_text.contains(line),
            "the full usage still carries {line:?}"
        );
    }
    assert!(
        !dir.join("--help").exists(),
        "no --help directory was minted by any of them"
    );
}

/// Supported shell commands appear in the usage shown after a refusal.
///
/// `usage()` is a hand-written literal, while the registry, `eve help`
/// and the completion spec are generated from one table. Nothing
/// compared the two, so `eve answer` and `eve ui` — the two commands a
/// supervisor needs to answer a parked question and watch an outbox —
/// were absent from every usage refusal while `eve help` listed them.
/// The literal is what an operator sees when they mistype a flag, so
/// the missing rows are the surface lying about what ships.
#[test]
fn the_full_usage_list_names_supported_shell_commands() {
    let dir = scratch("usage-complete");
    std::fs::create_dir_all(&dir).unwrap();
    let out = Command::new(eve())
        .args(["chat", "--frobnicate"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(!out.status.success(), "an unknown flag exits non-zero");
    let usage = String::from_utf8_lossy(&out.stderr).to_string();

    // The words this literal actually advertises: the token after
    // `eve `, with a leading `[` (an optional spelling) or a trailing
    // `|` (a verb union) stripped.
    let mut advertised: Vec<String> = Vec::new();
    for item in usage.split("eve ").skip(1) {
        let Some(token) = item.split_whitespace().next() else {
            continue;
        };
        let word = token
            .trim_start_matches('[')
            .trim_end_matches(['|', ']'])
            .trim_end_matches('|');
        if !word.is_empty() {
            advertised.push(word.to_string());
        }
    }

    let registry = eve_cli::command_registry::CommandRegistry::builtins()
        .expect("the built-in registry builds");
    // `web` is retired and says so in prose rather than in a usage item;
    // `help` and `version` are the `--help`/`--version` flags, answered
    // before any command word is read.
    // The legacy terminal alias is omitted in favor of bare eve.
    const NOT_A_WORD: &[&str] = &["web", "help", "version", "tui"];
    assert!(!advertised.iter().any(|word| word == "tui"), "{usage}");
    let mut missing = Vec::new();
    for spec in registry.specs() {
        if !matches!(spec.surface.as_str(), "argv" | "argv+session") {
            continue;
        }
        if NOT_A_WORD.contains(&spec.canonical) {
            continue;
        }
        if !advertised.iter().any(|word| word == spec.canonical) {
            missing.push(spec.canonical.to_string());
        }
    }
    assert!(
        missing.is_empty(),
        "the full usage list omits commands a shell can resolve: {missing:?}\n{usage}"
    );
}

/// `eve --help` is a first screen, and `eve help --all` still lists
/// everything it leaves out.
#[test]
fn the_first_help_screen_is_short_and_points_at_the_full_list() {
    let run = |args: &[&str]| {
        let out = Command::new(eve()).args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let short = run(&["--help"]);
    assert_eq!(short, run(&["help"]));
    assert!(short.lines().count() <= 32, "{short}");
    assert!(short.contains("eve login <provider>"), "{short}");
    let all = run(&["help", "--all"]);
    assert!(
        all.contains("/recover") && all.contains("navigation commands:"),
        "{all}"
    );
}

/// `eve login` without a provider names the providers rather than
/// printing every command's usage, and stores nothing.
#[test]
fn login_without_a_provider_lists_the_choices() {
    let dir = scratch("login-help");
    std::fs::create_dir_all(&dir).unwrap();
    let creds = dir.join("creds.env");
    let run = |args: &[&str]| {
        Command::new(eve())
            .args(args)
            .env("EVE_CREDENTIALS_FILE", &creds)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap()
    };
    let bare = run(&["login"]);
    assert_eq!(bare.status.code(), Some(2), "{bare:?}");
    let text = String::from_utf8(bare.stderr).unwrap();
    assert!(
        text.contains("anthropic") && text.contains("ollama"),
        "{text}"
    );
    assert!(!text.contains("eve plugin"), "{text}");
    let asked = run(&["login", "--help"]);
    assert!(asked.status.success(), "{asked:?}");
    assert_eq!(String::from_utf8(asked.stdout).unwrap(), text);
    assert!(!creds.exists(), "asking for help stores nothing");
}

/// A command used wrongly answers with its own usage, not everybody's, and
/// a session name that is not there is a wrong name, not a broken history.
#[test]
fn a_misused_command_is_answered_about_itself() {
    let dir = std::env::temp_dir().join(format!("eve-misuse-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("folder");
    let eve = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_eve"))
            .args(args)
            .current_dir(&dir)
            .env("HOME", &dir)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("eve runs");
        (
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    assert_eq!(
        eve(&["models"]).1,
        "usage: eve models <provider> [--refresh]\n"
    );
    assert!(eve(&["skills", "list"])
        .1
        .starts_with("no skills installed"));
    eve(&["exec", "--demo", "hello"]);
    assert!(eve(&["list"]).0.starts_with("chat\t"));
    assert_eq!(eve(&["list", ".eve-chat"]).0, "chat\n");
    let (_, wrong) = eve(&["events", "--dir", ".eve-chat", "--session", "chta"]);
    assert!(wrong.contains("no session \"chta\"") && wrong.contains("it holds chat"));
    let _ = std::fs::remove_dir_all(&dir);
}
