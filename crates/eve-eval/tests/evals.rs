//! EVE-70 gate: healthy provider/model pairs pass, a regressed
//! model fails, corrupt fixtures fail closed.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use eve_eval::{record, run_fixture, run_suite, EvalError, EvalVerdict, Fixture};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "eve70-{}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::SeqCst),
        name
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");
    dir
}

fn echo_tool() -> Vec<String> {
    vec!["echo".to_string()]
}

/// Provider scripted-openai, model gpt-x: text, one tool call, text.
fn script_a() -> Vec<eve_eval::ScriptEvent> {
    use eve_eval::ScriptEvent::*;
    vec![
        Text(b"working on it".to_vec()),
        ToolCall {
            id: "call-1".to_string(),
            name: "echo".to_string(),
            args: b"{}".to_vec(),
        },
        TurnEnd,
        Text(b"done".to_vec()),
        RunEnd,
    ]
}

/// Provider scripted-local, model tiny-y: two calls across two turns.
fn script_b() -> Vec<eve_eval::ScriptEvent> {
    use eve_eval::ScriptEvent::*;
    vec![
        ToolCall {
            id: "call-1".to_string(),
            name: "echo".to_string(),
            args: b"{}".to_vec(),
        },
        TurnEnd,
        ToolCall {
            id: "call-2".to_string(),
            name: "echo".to_string(),
            args: b"{}".to_vec(),
        },
        TurnEnd,
        Text(b"both settled".to_vec()),
        RunEnd,
    ]
}

#[test]
fn healthy_pairs_pass_after_file_round_trip() {
    let dir = scratch("healthy");
    let fixtures = [
        record(
            &dir.join("rec-a"),
            "scripted-openai",
            "gpt-x",
            &echo_tool(),
            &script_a(),
        )
        .expect("record a"),
        record(
            &dir.join("rec-b"),
            "scripted-local",
            "tiny-y",
            &echo_tool(),
            &script_b(),
        )
        .expect("record b"),
        // Denial pin: script calls a tool the catalog withholds.
        record(
            &dir.join("rec-c"),
            "scripted-openai",
            "gpt-x",
            &echo_tool(),
            &[
                eve_eval::ScriptEvent::ToolCall {
                    id: "call-1".to_string(),
                    name: "nope".to_string(),
                    args: b"{}".to_vec(),
                },
                eve_eval::ScriptEvent::RunEnd,
            ],
        )
        .expect("record c"),
    ];
    let mut loaded = Vec::new();
    for (i, fixture) in fixtures.iter().enumerate() {
        // Non-vacuous: a/b admit and settle, c denies the unlisted tool.
        let admits = fixture
            .expect
            .iter()
            .filter(|e| matches!(e, eve_eval::ExpectEvent::Admit(_)))
            .count();
        let denied = match fixture.expect.last() {
            Some(eve_eval::ExpectEvent::Counts { denied, .. }) => *denied,
            other => panic!("expect ends in counts, got {other:?}"),
        };
        if i < 2 {
            assert!(admits >= 1, "fixture {i} must admit");
            assert_eq!(denied, 0, "fixture {i} must not deny");
        } else {
            assert_eq!(admits, 0, "denial fixture admits nothing");
            assert_eq!(denied, 1, "denial fixture pins one denial");
        }
        let path = dir.join(format!("f-{i}.eval"));
        fixture.save(&path).expect("save");
        let back = Fixture::load(&path).expect("load");
        assert_eq!(&back, fixture, "file round trip is exact");
        loaded.push(back);
    }
    let report = run_suite(&dir.join("suite"), &loaded).expect("suite runs");
    assert_eq!(report.results.len(), 3);
    for (name, verdict) in &report.results {
        assert_eq!(*verdict, EvalVerdict::Match, "{name} must match");
    }
    assert!(report.passed());
}

#[test]
fn regressed_model_swap_fails_the_gate() {
    let dir = scratch("regressed");
    // Record the expectation from the full healthy script.
    let healthy = record(
        &dir.join("rec"),
        "scripted-openai",
        "gpt-x",
        &echo_tool(),
        &script_a(),
    )
    .expect("record");
    // The swapped model drops the tool call: same texts, no admission.
    use eve_eval::ScriptEvent::*;
    let degraded = vec![
        Text(b"working on it".to_vec()),
        TurnEnd,
        Text(b"done".to_vec()),
        RunEnd,
    ];
    let regressed = Fixture {
        provider: "scripted-openai".to_string(),
        model: "gpt-x-regressed".to_string(),
        catalog_tools: echo_tool(),
        script: degraded,
        expect: healthy.expect.clone(),
    };
    match run_fixture(&dir.join("replay"), &regressed) {
        EvalVerdict::Mismatch {
            at,
            expected,
            observed,
        } => {
            assert!(
                expected.contains("Admit"),
                "divergence is the dropped admission, got {expected}"
            );
            assert_eq!(at, 1, "text matches first, admission diverges second");
            let _ = observed;
        }
        other => panic!("regressed model must mismatch, got {other:?}"),
    }
}

#[test]
fn corrupt_fixtures_fail_closed() {
    let dir = scratch("corrupt");
    let fixture = record(
        &dir.join("rec"),
        "scripted-openai",
        "gpt-x",
        &echo_tool(),
        &script_a(),
    )
    .expect("record");
    let bytes = fixture.encode().expect("encode");
    // Truncated.
    assert!(matches!(
        Fixture::decode(&bytes[..bytes.len() / 2]),
        Err(EvalError::Truncated)
    ));
    // Bad magic.
    let mut bad = bytes.clone();
    bad[0] ^= 0xff;
    assert_eq!(Fixture::decode(&bad), Err(EvalError::BadMagic));
    // Script-section offset: magic + version + provider + model +
    // tools-count + one "echo" entry.
    let script_at = 8 + 2 + (2 + "scripted-openai".len()) + (2 + "gpt-x".len()) + 4 + (2 + 4);
    // Absurd element count refuses before any allocation (no abort).
    let mut huge = bytes.clone();
    huge[script_at..script_at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(matches!(Fixture::decode(&huge), Err(EvalError::Truncated)));
    // Bad script tag.
    let mut tag = bytes.clone();
    tag[script_at + 4] = 9;
    assert!(matches!(
        Fixture::decode(&tag),
        Err(EvalError::BadTag {
            section: "script",
            ..
        })
    ));
    // Oversize image refuses at decode.
    let mut big = bytes.clone();
    big.resize(eve_eval::MAX_FIXTURE_BYTES + 1, 0);
    assert!(matches!(
        Fixture::decode(&big),
        Err(EvalError::Oversize { .. })
    ));
    // Trailing bytes.
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(matches!(
        Fixture::decode(&trailing),
        Err(EvalError::TrailingBytes { .. })
    ));
    // Empty provider / model refuse at encode.
    let mut empty = fixture.clone();
    empty.provider.clear();
    assert_eq!(empty.encode(), Err(EvalError::EmptyProvider));
    let mut empty = fixture.clone();
    empty.model.clear();
    assert_eq!(empty.encode(), Err(EvalError::EmptyModel));
    // Suite cap refuses instead of truncating.
    let many = vec![fixture.clone(); eve_eval::MAX_FIXTURES + 1];
    assert!(matches!(
        run_suite(&dir.join("suite"), &many),
        Err(EvalError::TooManyFixtures { .. })
    ));
}

/// "Exact text chunks hash per turn (order matters, whitespace
/// matters)." Whitespace is the half nothing pins.
///
/// The existing divergence test swaps a whole script, so it would fail
/// for a dozen reasons at once — a dropped admission, a missing turn —
/// and cannot tell you whether the text itself was compared. An eval
/// whose text hash normalised whitespace, or trimmed its input, would
/// pass that test unchanged while quietly accepting a model that emits
/// `working on it` where it used to emit `working on it `.
///
/// This isolates it: one expectation recorded from the healthy script,
/// replayed first against itself (so a Match here proves the
/// expectation is reachable, and the test is not passing for a trivial
/// reason) and then against a script differing in a single trailing
/// space. The only thing that changed is one byte of assistant text.
#[test]
fn whitespace_in_assistant_text_diverges_the_expectation() {
    let dir = scratch("whitespace");
    let healthy_expect = record(
        &dir.join("rec"),
        "scripted-openai",
        "gpt-x",
        &echo_tool(),
        &script_a(),
    )
    .expect("record")
    .expect;

    // Sanity: the healthy script matches its own recorded expectation.
    // Without this, a fixture that can never match would satisfy every
    // assertion below for the wrong reason.
    let healthy = Fixture {
        provider: "scripted-openai".to_string(),
        model: "gpt-x".to_string(),
        catalog_tools: echo_tool(),
        script: script_a(),
        expect: healthy_expect.clone(),
    };
    match run_fixture(&dir.join("replay-healthy"), &healthy) {
        EvalVerdict::Match => {}
        other => panic!("the recorded expectation must match its own script: {other:?}"),
    }

    // One trailing space on the first text chunk, nothing else.
    use eve_eval::ScriptEvent::*;
    let trailing = vec![
        Text(b"working on it ".to_vec()),
        ToolCall {
            id: "call-1".to_string(),
            name: "echo".to_string(),
            args: b"{}".to_vec(),
        },
        TurnEnd,
        Text(b"done".to_vec()),
        RunEnd,
    ];
    let whitespace = Fixture {
        provider: "scripted-openai".to_string(),
        model: "gpt-x".to_string(),
        catalog_tools: echo_tool(),
        script: trailing,
        expect: healthy_expect,
    };
    match run_fixture(&dir.join("replay-space"), &whitespace) {
        EvalVerdict::Mismatch {
            at,
            expected,
            observed,
        } => {
            assert_eq!(at, 0, "the first text chunk is the first divergence");
            assert!(
                expected.contains("TextHash"),
                "the divergence is the text hash, not some later element: \
                 expected {expected}"
            );
            assert_ne!(
                expected, observed,
                "and the two hashes are distinct: a trimmed or normalised \
                 hash would make them equal"
            );
        }
        other => panic!("a trailing space must diverge the expectation, got {other:?}"),
    }
}

/// "Call ids normalized by first appearance" — the other half of the
/// normalization sentence, and the half a provider change would break.
///
/// A recorded expectation has to survive the model naming its calls
/// differently. Call ids are arbitrary: `call-1` today, `call_abc` or a
/// UUID after a provider upgrade, for the same behaviour. If the raw id
/// reached the expectation, every stored fixture would rot on an
/// unrelated provider change and the gate would stop being trusted —
/// which is worse than it being absent, because a gate that cries wolf
/// gets switched off.
///
/// This is the deliberate mirror of
/// `whitespace_in_assistant_text_diverges_the_expectation`: that one
/// asserts the eval is *sensitive* to what the model said, this one
/// asserts it is *insensitive* to what it called its calls. Both halves
/// of "what the model did must match; where it ran must not" have to be
/// pinned, because a harness that normalized everything — or nothing —
/// would satisfy either test on its own.
#[test]
fn a_changed_call_id_still_matches_the_recorded_expectation() {
    let dir = scratch("call-id");
    let healthy_expect = record(
        &dir.join("rec"),
        "scripted-openai",
        "gpt-x",
        &echo_tool(),
        &script_a(),
    )
    .expect("record")
    .expect;

    let healthy = Fixture {
        provider: "scripted-openai".to_string(),
        model: "gpt-x".to_string(),
        catalog_tools: echo_tool(),
        script: script_a(),
        expect: healthy_expect.clone(),
    };
    // Sanity: reachable, so a Mismatch below is about the id and nothing
    // else.
    match run_fixture(&dir.join("replay-healthy"), &healthy) {
        EvalVerdict::Match => {}
        other => panic!("the recorded expectation must match its own script: {other:?}"),
    }

    // Identical behaviour, arbitrary call name.
    use eve_eval::ScriptEvent::*;
    let renamed = vec![
        Text(b"working on it".to_vec()),
        ToolCall {
            id: "toolu_01HZY8QK7Rm2nV".to_string(),
            name: "echo".to_string(),
            args: b"{}".to_vec(),
        },
        TurnEnd,
        Text(b"done".to_vec()),
        RunEnd,
    ];
    let fixture = Fixture {
        provider: "scripted-openai".to_string(),
        model: "gpt-x".to_string(),
        catalog_tools: echo_tool(),
        script: renamed,
        expect: healthy_expect,
    };
    match run_fixture(&dir.join("replay-renamed"), &fixture) {
        EvalVerdict::Match => {}
        other => panic!(
            "a renamed call must not break a recorded fixture — the id is \
             normalized by first appearance, so only its ordinal is \
             compared: {other:?}"
        ),
    }
}
