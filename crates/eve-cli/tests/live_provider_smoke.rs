//! Credential-gated live OpenAI-compatible smoke.
//!
//! This test is intentionally ignored. It performs exactly one request
//! only when the operator explicitly opts in and supplies all settings:
//!
//! ```text
//! EVE_LIVE_TEST=1 \
//! EVE_LIVE_TEST_BASE_URL=https://.../v1/ \
//! EVE_LIVE_TEST_MODEL=... \
//! EVE_LIVE_TEST_API_KEY=... \
//! cargo test -p eve-cli --test live_provider_smoke --locked --offline -- --ignored
//! ```
//!
//! Missing opt-in/configuration is an explicit skip; a selected but
//! unavailable provider fails loudly. Ordinary gates never invoke it.

use std::time::Duration;

#[test]
#[ignore = "requires explicit EVE_LIVE_TEST=1 and provider credentials"]
fn one_live_openai_compatible_request() {
    if std::env::var("EVE_LIVE_TEST").as_deref() != Ok("1") {
        eprintln!("live smoke skipped: set EVE_LIVE_TEST=1 to opt in");
        return;
    }
    let base = required("EVE_LIVE_TEST_BASE_URL");
    let model = required("EVE_LIVE_TEST_MODEL");
    let key = required("EVE_LIVE_TEST_API_KEY");
    let config = eve_provider::ProviderConfig {
        base_url: base,
        api_key: key,
        model: model.clone(),
        connect_timeout: Duration::from_secs(10),
        idle_timeout: Duration::from_secs(30),
    };
    let adapter = eve_provider::OpenAiAdapter::new(&config)
        .expect("live OpenAI-compatible adapter configuration is valid");
    let mut text = String::new();
    let outcome = eve_cli::turn::stream_turn(
        &adapter,
        &model,
        "Reply with exactly: eve-live-smoke",
        1 << 20,
        &mut |event| {
            if let eve_cli::turn::TurnEvent::Fragment(fragment) = event {
                text.push_str(fragment);
            }
        },
    )
    .expect("one selected live request succeeds");
    assert!(!text.trim().is_empty(), "live provider returned no text");
    assert_eq!(outcome.attempts, 1, "live smoke must not retry");
}

fn required(name: &str) -> String {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => value,
        _ => panic!("live smoke selected but {name} is missing or empty"),
    }
}
