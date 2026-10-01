//! Palette filtering: the projection `/help` and the interactive palette
//! share. Commands are built directly and the query is typed through
//! `handle_key`, the real input path, since the query is not settable.
use eve_web::view::{CommandPalette, InputKey, PaletteCommand};

fn command(name: &str, summary: &str, category: &str) -> PaletteCommand {
    PaletteCommand {
        name: name.to_string(),
        argument_hint: String::new(),
        summary: summary.to_string(),
        category: category.to_string(),
        surface: "session".to_string(),
        trust: "builtin".to_string(),
        destructive: false,
    }
}

fn typed(palette: &mut CommandPalette, query: &str) -> Vec<String> {
    palette.open();
    for character in query.chars() {
        palette.handle_key(InputKey::Char(character));
    }
    palette
        .filtered()
        .iter()
        .map(|command| command.name.clone())
        .collect()
}

/// The palette filter's rules had no fixture: `filtered` was called from
/// no test anywhere in the workspace, and the query reaches it only
/// through `handle_key`.
///
/// The precedence rule is the one with teeth. "An exact command-name
/// token wins before substring matching, so `/trust never` cannot drift
/// to a row merely because another row mentions trust in its summary" —
/// the failure is a row that merely *mentions* the word outranking the
/// command actually named, and Enter then dispatches somewhere the
/// operator did not ask for. The fixture builds exactly that decoy, in
/// the same `trust/policy` category as the real command, so the
/// category match cannot be what separates them.
///
/// Only the *first* token is matched, which is the other half: a second
/// word narrows nothing, so `trust never` filters by `trust` alone.
#[test]
fn palette_filter_is_case_insensitive_and_an_exact_name_outranks_a_mention() {
    let mut palette = CommandPalette::new(vec![
        command("trust", "show or set project trust", "trust/policy"),
        command("policy", "show or set tool approval policy", "trust/policy"),
        // The decoy: its summary mentions trust, and it shares the
        // category of the real command.
        command("always", "trust a project permanently", "trust/policy"),
    ]);

    // An empty query is the whole catalog.
    assert_eq!(
        typed(&mut palette, "").len(),
        3,
        "an empty query lists every command"
    );

    // Case-insensitive, and the exact name outranks the two rows that
    // merely mention trust.
    assert_eq!(
        typed(&mut palette, "TRUST"),
        vec!["trust".to_string()],
        "case-insensitive, and an exact name beats a summary mention"
    );
    assert_eq!(
        typed(&mut palette, "trust"),
        vec!["trust".to_string()],
        "the lowercase spelling filters identically"
    );

    // Only the first token is matched, so a second word narrows nothing.
    assert_eq!(
        typed(&mut palette, "trust never"),
        vec!["trust".to_string()],
        "a second token narrows nothing: the first token selects"
    );

    // With no exact match, substring matching spans name, summary, and
    // category, so a word appearing only in a summary still finds its
    // row rather than silently matching nothing.
    assert_eq!(
        typed(&mut palette, "permanently"),
        vec!["always".to_string()],
        "a summary-only match is found"
    );
    assert_eq!(
        typed(&mut palette, "approval"),
        vec!["policy".to_string()],
        "and so is a match on a different word"
    );

    // No match yields no rows, which is what lets the host resolver
    // produce the stable unknown error rather than the palette
    // dispatching a guess.
    palette.open();
    for character in "zzzz".chars() {
        palette.handle_key(InputKey::Char(character));
    }
    assert!(
        palette.filtered().is_empty(),
        "a no-match query yields no rows instead of a default selection"
    );
    assert!(
        palette.selected().is_none(),
        "and nothing is selected, so Enter cannot dispatch a guess"
    );
}
