//! License declaration gate (EVE-81): the root LICENSE file is the
//! license of record, the workspace manifest states its SPDX
//! identifier, and every member crate inherits it. A crate without
//! a license declaration — or with a contradicting one — fails.

use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

fn section_value(text: &str, section: &str, key: &str) -> Option<String> {
    let mut in_section = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_section = line == section;
            continue;
        }
        if in_section && line.starts_with(key) {
            let rest = line[key.len()..].trim_start();
            if let Some(value) = rest.strip_prefix('=') {
                return Some(value.trim().to_string());
            }
            if rest.starts_with(".workspace") {
                if let Some(value) = rest[".workspace".len()..].trim_start().strip_prefix('=') {
                    return Some(format!("workspace = {}", value.trim()));
                }
            }
        }
    }
    None
}

fn package_value(manifest: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(manifest).expect("member manifest readable");
    section_value(&text, "[package]", key)
}

#[test]
fn every_crate_declares_the_workspace_license() {
    let root = workspace_root();
    assert!(
        root.join("LICENSE").is_file(),
        "root LICENSE file is the license of record"
    );
    let root_manifest =
        std::fs::read_to_string(root.join("Cargo.toml")).expect("root manifest readable");
    let license = section_value(&root_manifest, "[workspace.package]", "license")
        .expect("workspace license declared");
    assert_eq!(
        license, "\"AGPL-3.0-only\"",
        "workspace license is AGPL-3.0-only"
    );
    let mut checked = 0;
    let mut entries: Vec<PathBuf> = std::fs::read_dir(root.join("crates"))
        .expect("crates dir readable")
        .map(|entry| entry.expect("crate entry").path())
        .collect();
    entries.sort();
    for dir in entries {
        let manifest = dir.join("Cargo.toml");
        if !manifest.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&manifest).expect("member manifest readable");
        if text.lines().any(|line| line.trim() == "[workspace]") {
            // Nested workspaces (wasm guest fixture) declare their own
            // license; it must agree with the root.
            let nested = section_value(&text, "[workspace.package]", "license")
                .expect("nested workspace license declared");
            assert_eq!(
                nested,
                "\"AGPL-3.0-only\"",
                "{} disagrees with the root license",
                manifest.display()
            );
        }
        let declared = package_value(&manifest, "license").unwrap_or_else(|| {
            panic!("{} declares no license", manifest.display());
        });
        assert!(
            declared == "workspace = true" || declared == "\"AGPL-3.0-only\"",
            "{} declares {declared}, not the workspace license",
            manifest.display()
        );
        checked += 1;
    }
    assert!(
        checked >= 30,
        "gate must cover the workspace, saw {checked}"
    );
}
