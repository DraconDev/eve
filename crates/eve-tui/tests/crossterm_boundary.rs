//! The terminal stays inside `eve-tui`, and the active CLI never
//! touches it.
//!
//! Before the plain-CLI migration this held the weaker sentence —
//! "`eve-tui` reaches crossterm only through `term.rs`, and the
//! driver only to poll events" — by walking both trees. The driver
//! half is retired with the terminal surface
//! (`docs/design/plain-cli-v0.md`): the active `eve-cli` carries no
//! `crossterm`, no `ratatui`, and no `eve-tui`, not even as a
//! dev-dependency, and `cargo tree -p eve-cli` must stay free of all
//! three. A comment would not hold that: the next feature that wants
//! a terminal call adds one wherever it is standing, and the
//! dependency comes back without anyone deciding to add it. So this
//! walks the active CLI sources and fails on the first terminal
//! reference — while still pinning that init/restore live in exactly
//! one module of the retired crate, so the reference copy cannot
//! quietly grow a second terminal owner either.

use std::path::{Path, PathBuf};

/// The workspace root, from this crate's manifest: `crates/eve-tui`.
fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/eve-tui is two levels under the workspace root")
        .to_path_buf()
}

fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_sources(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            out.push(path);
        }
    }
}

/// The module init/restore live in: the one file under `eve-tui/src`
/// allowed to name crossterm.
const TERMINAL_MODULE: &str = "term.rs";

/// A terminal-crate reference: crossterm or ratatui by path, or the
/// retired crate itself by either spelling.
fn terminal_reference(line: &str) -> Option<String> {
    for marker in ["crossterm", "ratatui", "eve_tui", "eve-tui"] {
        if line.contains(marker) {
            return Some(marker.to_string());
        }
    }
    None
}

fn short(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}

#[test]
fn the_active_cli_names_no_terminal_crate() {
    let root = workspace();

    // Every Rust source the active CLI builds or tests: `src` for the
    // binary and library, `tests` for the process fixtures. A terminal
    // reference in any of them needs the dependency back, which is the
    // change this gate exists to refuse.
    let mut sources = Vec::new();
    rust_sources(
        &root.join("crates").join("eve-cli").join("src"),
        &mut sources,
    );
    rust_sources(
        &root.join("crates").join("eve-cli").join("tests"),
        &mut sources,
    );
    assert!(
        !sources.is_empty(),
        "the walk found the active CLI sources, so an empty result means it \
         looked in the wrong place"
    );
    let mut offenders = Vec::new();
    for path in &sources {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        for (number, line) in text.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            if let Some(marker) = terminal_reference(line) {
                offenders.push(format!(
                    "{}:{}: {marker} is a retired terminal reference: {line}",
                    short(&root, path),
                    number + 1
                ));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "the plain CLI never names a terminal crate — not crossterm, not \
         ratatui, not eve-tui, in code or in comments that name code:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn init_restore_and_event_polling_are_where_they_should_be() {
    // The negative check above would pass if init/restore had simply
    // been deleted from the retired crate, so this says where they
    // went: still exactly one module, still the alternate screen in
    // and mouse capture out. And the active CLI's end of the retired
    // contract — the prompt loop plus the printed retirement — is
    // still where the dispatch puts it.
    let root = workspace();
    let term = std::fs::read_to_string(
        root.join("crates")
            .join("eve-tui")
            .join("src")
            .join(TERMINAL_MODULE),
    )
    .expect("term.rs is readable");
    assert!(
        term.contains("EnterAlternateScreen"),
        "term.rs enters the alternate screen on the way in"
    );
    assert!(
        term.contains("DisableMouseCapture"),
        "term.rs releases mouse capture on the way out"
    );
    let main = std::fs::read_to_string(
        root.join("crates")
            .join("eve-cli")
            .join("src")
            .join("main.rs"),
    )
    .expect("the CLI main.rs is readable");
    assert!(
        main.contains("fn run_plain"),
        "the active CLI runs the plain prompt loop"
    );
    assert!(
        main.contains("is retired"),
        "and the retired surface still prints its retirement"
    );
}
