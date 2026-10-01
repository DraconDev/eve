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
