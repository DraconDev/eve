//! Init/restore are the only crossterm calls outside event polling, and
//! this is what holds that sentence true.
//!
//! `eve-tui` reaches crossterm only through `term.rs`, and the driver
//! only to poll events. A comment would not hold that: the next feature
//! that wants a terminal call adds one wherever it is standing, and the
//! dependency comes back without anyone deciding to add it. So this walks
//! the sources and fails on the first `crossterm` outside the two modules
//! the claim names — `term.rs` for init/restore, the driver's event loop
//! for polling — the same move as
//! `crates/eve-frontend/tests/view_ownership.rs` (formerly
//! `crates/eve-web/tests/view_home.rs` until the workbench retirement
//! in `docs/design/web-retirement.md` step 3 moved it).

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

/// A `crossterm::` path outside the event module: init, restore, cursor,
/// style — anything that is not polling.
fn non_event_path(line: &str) -> Option<String> {
    let mut rest = line;
    while let Some(start) = rest.find("crossterm::") {
        let after = &rest[start + "crossterm::".len()..];
        let segment: String = after
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if segment != "event" {
            return Some(segment);
        }
        rest = after;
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
fn only_term_rs_and_event_polling_touch_crossterm() {
    let root = workspace();

    // First half: every `crossterm` under `eve-tui/src` lives in `term.rs`.
    let mut library = Vec::new();
    rust_sources(
        &root.join("crates").join("eve-tui").join("src"),
        &mut library,
    );
    assert!(
        !library.is_empty(),
        "the walk found eve-tui's sources, so an empty result means it \
         looked in the wrong place"
    );
    let mut term_seen = false;
    let mut offenders = Vec::new();
    for path in &library {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let is_terminal_module = path.file_name().is_some_and(|name| name == TERMINAL_MODULE);
        if is_terminal_module && text.contains("crossterm") {
            term_seen = true;
        }
        if is_terminal_module {
            continue;
        }
        for (number, line) in text.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            if line.contains("crossterm") {
                offenders.push(format!("{}:{}: {line}", short(&root, path), number + 1));
            }
        }
    }
    assert!(
        term_seen,
        "term.rs still reaches crossterm: an empty walk would pass the \
         check below by finding nothing, and this says what it should \
         have found"
    );

    // Second half: the driver names crossterm only through `event` — the
    // polling call and the key/mouse types it delivers. A `terminal`,
    // `cursor`, or `execute` path here is init/restore leaking out of the
    // module that owns them.
    let mut driver = Vec::new();
    rust_sources(
        &root.join("crates").join("eve-cli").join("src"),
        &mut driver,
    );
    assert!(
        !driver.is_empty(),
        "the walk found the driver's sources, so an empty result means it \
         looked in the wrong place"
    );
    let mut event_seen = false;
    for path in &driver {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        for (number, line) in text.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            if line.contains("crossterm::event") {
                event_seen = true;
            }
            if let Some(segment) = non_event_path(line) {
                offenders.push(format!(
                    "{}:{}: crossterm::{segment} is not event polling: {line}",
                    short(&root, path),
                    number + 1
                ));
            }
        }
    }
    assert!(
        event_seen,
        "the driver still polls through crossterm::event: an empty walk \
         would pass the check below by finding nothing, and this says \
         what it should have found"
    );

    assert!(
        offenders.is_empty(),
        "crossterm is reached through `term.rs` for init/restore and through \
         `event` for polling, and nowhere else:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn init_restore_and_event_polling_are_where_they_should_be() {
    // The negative check above would pass if init/restore and the polling
    // call had simply been deleted, so this says where they went.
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
    let driver = std::fs::read_to_string(
        root.join("crates")
            .join("eve-cli")
            .join("src")
            .join("main.rs"),
    )
    .expect("the driver's main.rs is readable");
    assert!(
        driver.contains("event::read()"),
        "the driver reads events through crossterm's polling call"
    );
}
