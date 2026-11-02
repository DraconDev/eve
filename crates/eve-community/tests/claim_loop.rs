//! The retired-TUI documentation gate.
//!
//! The old claim loop policed an active fullscreen-renderer specification.
//! That surface is now archived, so this gate protects the observable
//! retirement contract: historical artifacts remain available, active
//! manifests do not build them, shipped docs describe the line CLI, and the
//! frozen frontend-v2 TUI tag remains available to compatibility fixtures.

use std::path::{Path, PathBuf};

const PRE_CUT_REVISION: &str = "1187bbc5f849c1fba3cd7da59be5a51b060d53dc";

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("eve-community is two levels under the workspace root")
        .to_path_buf()
}

fn read(path: &str) -> String {
    let path = workspace().join(path);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{} is readable: {error}", path.display()))
}

#[test]
fn the_retired_renderer_and_its_provenance_remain_archived() {
    let root = workspace();
    let provenance = read("archive/tui/retirement-20261029/PROVENANCE.md");
    assert!(
        provenance.contains(PRE_CUT_REVISION),
        "the archive names the exact pre-cut source revision"
    );
    assert!(
        provenance.contains("No tag was created"),
        "preserving history does not create a release tag"
    );
    for path in [
        "archive/tui/retirement-20261029/crates/eve-tui/src/lib.rs",
        "archive/tui/retirement-20261029/crates/eve-cli/src/tui.rs",
        "archive/tui/retirement-20261029/crates/eve-tui/tests/golden/empty.snap",
        "archive/tui/retirement-20261029/docs/design/tui-chat-v0.md",
        "archive/tui/retirement-20261029/docs/design/terminal-platform-boundary.md",
        "archive/tui/retirement-20261029/scripts/tui_parity_capture.sh",
    ] {
        assert!(
            root.join(path).is_file(),
            "historical artifact remains: {path}"
        );
    }
}

#[test]
fn active_manifests_and_lockfile_do_not_build_the_retired_renderer() {
    let root_manifest = read("Cargo.toml");
    let cli_manifest = read("crates/eve-cli/Cargo.toml");
    let lock = read("Cargo.lock");
    for (name, manifest) in [
        ("workspace", root_manifest.as_str()),
        ("eve-cli", cli_manifest.as_str()),
    ] {
        assert!(
            !manifest.contains("eve-tui")
                && !manifest.contains("ratatui")
                && !manifest.contains("crossterm"),
            "the {name} manifest has no retired renderer dependency"
        );
    }
    for package in ["eve-tui", "ratatui", "crossterm"] {
        let package_header = format!("name = {package:?}");
        assert!(
            !lock.lines().any(|line| line == package_header),
            "the active lockfile has no {package} package"
        );
    }
}

#[test]
fn active_surface_docs_and_negative_command_coverage_agree_on_retirement() {
    let readme = read("README.md");
    let plain = read("docs/design/plain-cli-v0.md");
    let development = read("docs/development.md");
    let alpha_readiness = read("docs/release/alpha-readiness.md");
    let registry_test = read("crates/eve-cli/tests/command_registry.rs");
    let surface_test = read("crates/eve-cli/tests/default_surface.rs");

    assert!(
        readme.contains("fullscreen TUI is retired")
            && readme.contains("`eve tui` is an unknown command"),
        "the front page names the supported CLI and the retired command"
    );
    assert!(
        plain.contains("The fullscreen TUI is retired")
            && plain.contains("archive/tui/retirement-20261029/"),
        "the active CLI contract points at the historical archive"
    );
    assert!(
        development.contains("The fullscreen renderer is retired")
            && development.contains("not an active workspace package"),
        "development guidance does not describe TUI dependencies or gates as active"
    );
    assert!(
        alpha_readiness.contains("predates the fullscreen-TUI retirement")
            && alpha_readiness.contains("`eve tui` is unknown")
            && alpha_readiness.contains("current line-CLI contract"),
        "the release report labels its fullscreen description historical and states the current surface"
    );
    assert!(
        registry_test.contains("eve tui is an unknown argv command")
            && surface_test.contains("eve_tui_is_an_unknown_command"),
        "the active CLI suite keeps a negative control for the retired command"
    );
}

#[test]
fn the_frontend_v2_tui_kind_stays_frozen_for_compatibility() {
    let source = read("crates/eve-frontend/src/lib.rs");
    let contract_doc = read("docs/design/frontend-host-v0.md");
    assert!(
        source.contains("pub const CONTRACT_VERSION: u32 = 2;")
            && source.contains("Self::Tui")
            && source.contains(r#"Self::Tui => "tui""#)
            && source.contains(r#""tui" => Ok(Self::Tui)"#),
        "the retired surface's v2 wire kind stays parseable and unchanged"
    );
    assert!(
        contract_doc.contains("FrontendKind::Tui")
            && contract_doc.contains("compatibility")
            && contract_doc.contains("no active TUI command"),
        "the public contract distinguishes compatibility from a shipped UI"
    );
}
