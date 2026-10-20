//! The capability comparison's Eve column is checked against the
//! registry, so a renamed command cannot leave the document asserting
//! a command that no longer runs.
//!
//! The comparison lives at `docs/research/cli-capability-comparison.md`.
//! It is a research document, so its prose is free to change; what is
//! not free is the claim that a command Eve names exists. The gate
//! reads the Eve column of the document's capability tables and asks
//! the registry whether those commands are there.

use std::path::PathBuf;

use eve_cli::command_registry::CommandRegistry;

fn comparison() -> String {
    let path: PathBuf = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("docs")
        .join("research")
        .join("cli-capability-comparison.md");
    std::fs::read_to_string(&path).expect("the comparison is readable")
}

/// One command the comparison's Eve column names, and the surface it
/// claims it runs on.
///
/// A cell names a session command as `/name` and an argv command as
/// `eve name`, and the two are different surfaces: `/exec` is not a
/// session command, and `eve exec` is not a session one. The gate
/// checks the surface the document names, so a comparison that puts a
/// command on the wrong surface fails here.
#[derive(Debug, PartialEq, Eq)]
struct Claim {
    name: String,
    surface: Surface,
}

#[derive(Debug, PartialEq, Eq)]
enum Surface {
    Session,
    Argv,
}

fn eve_column_commands(document: &str) -> Vec<Claim> {
    let mut commands = Vec::new();
    for line in document.lines() {
        // A capability row: `| what | eve | pi | ... |`.
        if !line.starts_with("| ") {
            continue;
        }
        let cells: Vec<&str> = line.split('|').collect();
        // cells[0] is empty (the line starts with the bar), cells[1]
        // is the capability, cells[2] is Eve's answer.
        let Some(eve) = cells.get(2) else {
            continue;
        };
        if eve.contains("---") {
            continue;
        }
        let mut token = String::new();
        let mut in_code = false;
        for character in eve.chars() {
            match character {
                '`' => {
                    if in_code {
                        commands.push(std::mem::take(&mut token));
                    }
                    in_code = !in_code;
                }
                _ if in_code => token.push(character),
                _ => {}
            }
        }
    }
    commands
        .into_iter()
        .filter_map(|token| {
            if let Some(name) = token.strip_prefix('/') {
                let name = name.split_whitespace().next()?;
                return plain_name(name).then(|| Claim {
                    name: name.to_string(),
                    surface: Surface::Session,
                });
            }
            if let Some(rest) = token.strip_prefix("eve ") {
                let name = rest.split_whitespace().next()?;
                return plain_name(name).then(|| Claim {
                    name: name.to_string(),
                    surface: Surface::Argv,
                });
            }
            None
        })
        .collect()
}

/// A command name, if the token is one.
fn plain_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Every command the comparison attributes to Eve exists.
///
/// The check is the comparison's own words, so a comparison that
/// names a command the registry does not have fails here rather than
/// in an operator's terminal.
#[test]
fn every_command_the_comparison_claims_exists_in_the_registry() {
    let document = comparison();
    let commands = eve_column_commands(&document);
    assert!(
        !commands.is_empty(),
        "the comparison's Eve column names no commands, so this gate \
         would pass on a document that says nothing: the table's shape \
         has probably changed"
    );
    let registry = CommandRegistry::builtins().expect("the builtin registry builds");
    for claim in commands {
        let resolved = match claim.surface {
            Surface::Session => registry.resolve_session(&format!("/{}", claim.name)),
            Surface::Argv => registry.resolve_argv(std::slice::from_ref(&claim.name)),
        };
        assert!(
            resolved.is_ok(),
            "the comparison names {} on the {} surface and the registry \
             does not have it there",
            claim.name,
            match claim.surface {
                Surface::Session => "session",
                Surface::Argv => "argv",
            }
        );
    }
}
