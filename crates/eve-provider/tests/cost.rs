//! Pricing-table selection (EVE-55 billing): a specific model id must
//! win over the family prefix it contains, and an unpriced model is
//! `None` rather than zero.
//!
//! `RATES` is matched by *substring* against the lowercased model id and
//! takes the first hit in table order. That makes the order of the table
//! load-bearing in a way nothing in the type system or the compiler
//! checks: `gpt-4o-mini` contains `gpt-4o`, so if the family row came
//! first every mini call would be billed at the full-model rate.
//!
//! The source says so in a comment — "specific ids before family
//! prefixes (`gpt-4o-mini` must precede `gpt-4o`)" — and a comment is
//! not a gate. Sorting the table alphabetically, which is the single
//! most likely refactor anyone would apply to a constant array of
//! structs, moves `gpt-4o` ahead of `gpt-4o-mini` and over-bills the
//! cheap model by roughly sixteen times with no error anywhere.

use eve_provider::{cost_estimate_usd_micro, Usage};

/// One million prompt and one million completion tokens, so a row's two
/// rates sum to exactly one entry in the table.
fn usage_million_each() -> Usage {
    Usage {
        prompt_tokens: 1_000_000,
        completion_tokens: 1_000_000,
        total_tokens: 2_000_000,
    }
}

fn cost(model: &str) -> Option<u64> {
    cost_estimate_usd_micro(model, &usage_million_each())
}

#[test]
fn a_specific_model_id_outranks_the_family_prefix_it_contains() {
    // The cheap model contains the expensive family's name as a
    // substring, so it is the case that proves the ordering.
    let mini = cost("gpt-4o-mini").expect("gpt-4o-mini is priced");
    let full = cost("gpt-4o-2024-08-06").expect("the gpt-4o family is priced");

    assert_eq!(
        mini, 750_000,
        "gpt-4o-mini is billed at its own row (150k + 600k per million), \
         not the family rate"
    );
    assert_eq!(
        full, 12_500_000,
        "the dated full model is billed at the family rate (2.5M + 10M)"
    );
    assert!(
        mini * 10 < full,
        "and the two rows are far enough apart that swapping them cannot \
         go unnoticed: mini {mini} vs full {full}"
    );

    // The same shape on the other family.
    assert_eq!(
        cost("claude-sonnet-4-5"),
        Some(18_000_000),
        "a sonnet id is billed at the sonnet row (3M + 15M)"
    );
    assert_eq!(
        cost("claude-haiku-4-5"),
        Some(4_800_000),
        "and a haiku id at the haiku row (800k + 4.8M)"
    );
    assert_eq!(
        cost("claude-opus-4-1"),
        Some(90_000_000),
        "and opus at its own row (15M + 75M)"
    );

    // The patterns are literal substrings, so Anthropic's other common
    // id shape is not priced at all: `claude-3-5-sonnet` does not
    // contain `claude-sonnet`. That is the honest `None` rather than a
    // wrong number, and it is worth pinning so a future table edit
    // either covers these ids or deliberately does not.
    assert_eq!(
        cost("claude-3-5-sonnet-20241022"),
        None,
        "an id the table does not match is unpriced, not guessed"
    );

    // Matching is case-insensitive, which is the same substring rule
    // from the other side.
    assert_eq!(
        cost("GPT-4O-MINI"),
        Some(mini),
        "case does not change the row"
    );
}

#[test]
fn an_unpriced_model_is_none_rather_than_zero() {
    // `None` is the honest answer: nobody knows what this model costs.
    assert_eq!(
        cost("some-unreleased-model"),
        None,
        "an unknown model is unpriced, not free"
    );
    assert_eq!(cost(""), None, "and so is an empty id");

    // Zero tokens is a *priced* call that happened to cost nothing, which
    // is a different statement and must not be conflated with unknown.
    let zero = cost_estimate_usd_micro(
        "gpt-4o-mini",
        &Usage {
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
        },
    );
    assert_eq!(
        zero,
        Some(0),
        "a priced model with no tokens is Some(0) — known, and zero"
    );
}

/// The registry overlay shadows the static table, and matches exactly.
///
/// `round_cost_micro` consults the overlay first and falls back to the
/// static table only when the overlay has no row for the model. Nothing
/// tested either half. It is the mechanism by which a registry pricing
/// update actually reaches a ledger, so a precedence flip would be
/// invisible: the number would still be produced, still be plausible, and
/// simply be the old one — which is the failure mode a cost column is
/// worst at.
///
/// The overlay also matches differently from the static table. Static
/// rows match by *substring* in table order, so their order is load
/// bearing; overlay rows match by *exact id*, case-insensitively. That
/// asymmetry is deliberate — an overlay is a curated list, not a family
/// guess — and it is what keeps an overlay row for `gpt-4o` from
/// silently repricing every `gpt-4o-mini` call.
#[test]
fn the_registry_overlay_shadows_the_static_table_and_matches_exactly() {
    use eve_provider::{overlay_price, parse_overlay, PricingOverlay};

    let overlay = parse_overlay(
        // `rates` is an object keyed by model id, each row carrying
        // `prompt` and `completion` — not an array of rows. The first
        // draft of this fixture used an array, which parses to no rows at
        // all, and the resulting "overlay is empty" failure looks like a
        // parsing bug rather than a wrong fixture.
        br#"{"rates":{
            "gpt-4o":{"prompt":100,"completion":200},
            "custom-model":{"prompt":7,"completion":9}
        }}"#,
    );
    assert!(!overlay.is_empty(), "the overlay parsed: {overlay:?}");
    let usage = usage_million_each();

    // A row for a model the static table also knows: the overlay wins,
    // and it wins by a wide, unmistakable margin.
    let overlaid = overlay_price("gpt-4o", &usage, &overlay).expect("overlay prices gpt-4o");
    assert_eq!(
        overlaid, 300,
        "the overlay rate is used, not the static one"
    );
    let static_rate = cost_estimate_usd_micro("gpt-4o", &usage).expect("static also prices it");
    assert_eq!(
        static_rate, 12_500_000,
        "and the static rate is what the overlay is shadowing"
    );
    assert!(
        overlaid * 1000 < static_rate,
        "the two are far enough apart that a precedence flip is visible"
    );

    // Case-insensitive, as the doc for the row promises.
    assert_eq!(
        overlay_price("GPT-4O", &usage, &overlay),
        Some(300),
        "overlay ids match case-insensitively"
    );

    // Exact, not substring: an overlay row for the family does not
    // reprice the specific id beneath it.
    assert_eq!(
        overlay_price("gpt-4o-mini", &usage, &overlay),
        None,
        "an overlay row does not substring-match a longer model id"
    );

    // A model only the overlay knows.
    assert_eq!(
        overlay_price("custom-model", &usage, &overlay),
        Some(16),
        "and a model absent from the static table is priced by it alone"
    );

    // A corrupt or empty overlay falls back rather than zeroing the
    // ledger: the caller then reaches the static table.
    let corrupt = parse_overlay(b"this is not json");
    assert!(corrupt.is_empty(), "garbage parses to no rows: {corrupt:?}");
    assert_eq!(
        overlay_price("gpt-4o", &usage, &corrupt),
        None,
        "so the overlay declines to price anything and the static table \
         answers instead"
    );
    assert_eq!(
        overlay_price("gpt-4o", &usage, &PricingOverlay::default()),
        None,
        "and an empty overlay behaves the same way"
    );
}
