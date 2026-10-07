//! The improvement loop's spec is held here, not by convention.
//!
//! `docs/design/tui-claim-loop.md` says how the loop turns the claims in
//! `docs/design/tui-chat-v0.md` and `docs/design/tui-read-v0.md` into
//! tests that bite: one claim per turn, the metric unchanged, and a queue
//! of the claims still open.
//!
//! A queue in a document rots the way every other queue in a document
//! does. Someone corrects the sentence the entry was about and the entry
//! goes on describing a claim that no longer exists; someone checks an
//! entry off with the name of a test that was never written; the metric
//! gets re-wrapped while nobody is looking and the loop's best value
//! stops meaning anything. So this reads the spec and fails on:
//!
//!   - a target that does not name both contract docs,
//!   - a metric block that is not the recorded command byte for byte,
//!   - an entry whose quoted words have left the line it anchors,
//!   - a closed entry that says neither which test bites nor why the
//!     claim was corrected to match the code,
//!   - a correction that quoted new words while the claim it was closing
//!     still stands, or quoted words the doc never got,
//!   - a queue that grew a document the loop was not pointed at.
//!
//! The same move as `crates/eve-frontend/tests/view_ownership.rs`
//! (formerly `crates/eve-web/tests/view_home.rs` until the workbench
//! retirement in `docs/design/web-retirement.md` step 3 moved it):
//! re-pointing
//! something once does not hold it, and the fixture is what holds it.

use std::path::{Path, PathBuf};

/// The two contracts the loop is pointed at, as its target must name them.
const TARGET_DOCS: [&str; 2] = ["docs/design/tui-chat-v0.md", "docs/design/tui-read-v0.md"];

/// The metric the loop ran with, byte for byte. Re-pointing the target
/// does not re-measure: a different command is a different decision, on
/// its own turn, and it is not the one this spec records.
const METRIC: &str = "grep -rho 'fn [a-z_][a-z0-9_]*' crates --include='*.rs' | awk '{print $2}' | sort -u > /tmp/eve-loop-fns.txt; grep -ho '`[a-z][a-z0-9_]*_[a-z0-9_]*`' docs/design/*.md | tr -d '`' | sort -u | grep -F -x -f /tmp/eve-loop-fns.txt | wc -l";

/// How far from its anchor an entry's quoted words may have drifted
/// before the entry is stale. Paragraphs are wrapped, so a claim's words
/// can sit a line or two off the line the entry names.
const ANCHOR_WINDOW: usize = 3;

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("eve-community is two levels under the workspace root")
        .to_path_buf()
}

fn spec() -> String {
    let path = workspace().join("docs/design/tui-claim-loop.md");
    std::fs::read_to_string(&path).expect("the loop spec is readable")
}

/// The body of one `##` section, up to the next heading of any level.
fn section<'a>(text: &'a str, heading: &str) -> &'a str {
    let start = text
        .find(heading)
        .unwrap_or_else(|| panic!("the spec carries a {heading} section"));
    let rest = &text[start + heading.len()..];
    let end = rest.find("\n## ").unwrap_or(rest.len());
    &rest[..end]
}

/// The contents of the first fenced block in `text`.
fn fenced(text: &str) -> String {
    let start = text
        .find("```")
        .expect("the section carries a fenced block");
    let after = &text[start + 3..];
    let end = after.find("```").expect("the fenced block is closed");
    after[..end].trim().to_string()
}

/// The text of the doc an entry anchors, within [`ANCHOR_WINDOW`] lines of
/// its anchor. This is where a claim's words are looked for, both the ones
/// the entry quotes and the ones a correction puts there.
fn window_around(entry: &Entry) -> String {
    let path = workspace().join(&entry.anchor);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{} is readable: {error}", path.display()));
    let lines: Vec<&str> = text.lines().collect();
    assert!(
        entry.line >= 1 && entry.line <= lines.len(),
        "{}:{} is outside a file of {} lines, so the entry points at nothing",
        entry.anchor,
        entry.line,
        lines.len()
    );
    let first = (entry.line - 1).saturating_sub(ANCHOR_WINDOW);
    let last = (entry.line - 1 + ANCHOR_WINDOW + 1).min(lines.len());
    lines[first..last].join("\n")
}

/// One queue entry: ``- [ ] `file:line` — "words" — what closing it takes``,
/// with its wrapped continuation lines joined back onto it.
struct Entry {
    done: bool,
    anchor: String,
    line: usize,
    quote: String,
    /// Everything after the anchor: the quote, the action, and — once an
    /// entry is closed — the name of the test that bites.
    rest: String,
}

fn queue_entries(text: &str) -> Vec<Entry> {
    // The entries first, joined: a claim's quoted words are wrapped across
    // lines like everything else in this repository, so an entry has to be
    // reassembled before its quote can be read out of it.
    let mut raw: Vec<(bool, String)> = Vec::new();
    for line in section(text, "## The queue").lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed
            .strip_prefix("- [x] ")
            .or_else(|| trimmed.strip_prefix("- [ ] "))
        {
            raw.push((trimmed.starts_with("- [x]"), rest.to_string()));
        } else if let Some((_, previous)) = raw.last_mut() {
            if line.starts_with("  ") && !line.trim().is_empty() {
                previous.push(' ');
                previous.push_str(line.trim());
            }
        }
    }
    raw.iter()
        .map(|(done, body)| parse_entry(*done, body))
        .collect()
}

fn parse_entry(done: bool, body: &str) -> Entry {
    let whole = body;
    let (head, rest) = body
        .split_once(' ')
        .map(|(head, rest)| (head, rest.trim_start_matches(" —").trim_start()))
        .unwrap_or_else(|| panic!("a queue entry names a file:line anchor: {whole}"));
    let (anchor, line) = head
        .trim_matches('`')
        .rsplit_once(':')
        .and_then(|(file, line)| Some((file.to_string(), line.parse::<usize>().ok()?)))
        .unwrap_or_else(|| panic!("a queue entry names a file:line anchor: {whole}"));
    let quote = rest
        .split_once('"')
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(quoted, _)| quoted.to_string())
        .unwrap_or_else(|| panic!("a queue entry quotes the claim it is about: {whole}"));
    Entry {
        done,
        anchor,
        line,
        quote,
        rest: rest.to_string(),
    }
}

/// How a closed entry says it closed.
///
/// A claim closes two ways, and a queue that only accepts one of them
/// pushes the loop into inventing a test for a sentence no fixture could
/// bite: a claim the code contradicts is *corrected*, and the words that
/// correction put in the doc are the evidence. So an entry ends either
/// with ``closed by `the_test` `` or with ``corrected: "the words now in
/// the doc"``, and this reads which one it said.
///
/// The clause has to be **introduced**. An earlier version took the last
/// backticked word in the entry, which meant an entry that merely named a
/// path in its own prose — `crates/eve-tui`, `eve help` — closed itself
/// with that path as its test, and the gate failed an entry that had said
/// nothing of the kind. Prose is not a citation; only the clause is.
///
/// The two are mutually exclusive: an entry that names a test *and*
/// records a correction has not decided what it did, and picking
/// silently would let a correction hide behind a test that was never
/// run.
#[derive(Debug, PartialEq, Eq)]
enum Closure<'a> {
    /// `… closed by \`the_test\`` — the test that bites.
    Test(&'a str),
    /// `… corrected: "words now in the doc"` — the tree says otherwise.
    Corrected(&'a str),
}

/// The marker that introduces a recorded correction, and its terminator.
const CORRECTED: (&str, char) = ("corrected: \"", '"');

/// The marker that introduces the test citation, and its terminator.
const CLOSED_BY: (&str, char) = ("closed by `", '`');

/// The text a marker opens, up to its terminator.
fn between<'a>(rest: &'a str, (marker, terminator): (&str, char)) -> Option<&'a str> {
    let after = &rest[rest.find(marker)? + marker.len()..];
    let end = after.find(terminator)?;
    Some(&after[..end])
}

fn closure(rest: &str) -> Option<Closure<'_>> {
    let corrected = between(rest, CORRECTED);
    let test = between(rest, CLOSED_BY);
    match (corrected, test) {
        (Some(_), Some(_)) => panic!(
            "a closed entry says how it closed one way or the other: a test that \
             bites, or a correction with the words it put in the doc. This one \
             says both: {rest}"
        ),
        (Some(words), None) => Some(Closure::Corrected(words)),
        (None, Some(test)) => Some(Closure::Test(test)),
        (None, None) => None,
    }
}

/// What a correction-closed entry's anchor has to hold for the correction
/// to count.
///
/// A correction is the claim **leaving** the doc: the entry quotes the
/// words the sentence carries now, those words are there, and the words
/// the entry quoted are gone. Either half alone is theatre — quoting new
/// words while the false sentence still stands corrects nothing, and
/// deleting the sentence without quoting its replacement leaves no
/// evidence of what the doc says instead.
fn correction_fault(entry: &Entry, words: &str, window: &str) -> Option<String> {
    if window.contains(&entry.quote) {
        return Some(format!(
            "{}:{} was closed as a correction quoting {words:?}, but {:?} is still in \
             the doc it anchors. Quoting new words while the claim stands corrects \
             nothing, and the sentence the entry was about is still there to mislead \
             the next turn. Rewrite the claim, then close the entry with the words \
             it now carries. Entry: {}",
            entry.anchor, entry.line, entry.quote, entry.rest
        ));
    }
    if !window.contains(words) {
        return Some(format!(
            "{}:{} was closed as a correction quoting {words:?}, and those words are \
             not in the doc next to the anchor. A correction's evidence is what it \
             put in the doc: an entry cannot close by saying it was corrected. \
             Entry: {}",
            entry.anchor, entry.line, entry.rest
        ));
    }
    None
}

/// What the doc an entry anchors has to say, given how the entry closed.
///
/// An entry that is open, or closed by a test, is about a claim that
/// still stands, so its quoted words must still be there. An entry closed
/// as a correction is the one case where they must not be.
fn anchor_fault(entry: &Entry, window: &str) -> Option<String> {
    if entry.done {
        if let Some(Closure::Corrected(words)) = closure(&entry.rest) {
            return correction_fault(entry, words, window);
        }
    }
    (!window.contains(&entry.quote)).then(|| {
        format!(
            "{}:{} no longer holds {:?} within {ANCHOR_WINDOW} lines. The claim this \
             entry is about moved, so re-anchor it; or, if the tree contradicts the \
             sentence and the doc was corrected in place, close the entry as a \
             correction, which is the one form that expects those words to be gone. \
             Entry: {}",
            entry.anchor, entry.line, entry.quote, entry.rest
        )
    })
}

/// What a checked entry has to name, given the functions that exist and
/// the words its anchor holds.
fn closed_entry_fault(entry: &Entry, defined: &[String], window: &str) -> Option<String> {
    match closure(&entry.rest) {
        Some(Closure::Test(test)) => (!defined.iter().any(|name| name == test)).then(|| {
            format!(
                "a closed entry names the test that bites, so `fn {test}` has to exist \
                 under crates/. An entry closed with a name that resolves to nothing is \
                 a claim with no assertion behind it: {}",
                entry.rest
            )
        }),
        Some(Closure::Corrected(words)) => correction_fault(entry, words, window),
        None => Some(format!(
            "a closed entry says how it closed: `closed by `the_test`` for a claim a \
             fixture bites, or `corrected: \"the words now in the doc\"` for one the \
             tree contradicts. This one says neither: {}",
            entry.rest
        )),
    }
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

/// Every `fn` name defined under `crates/`, fixtures included.
fn defined_functions() -> Vec<String> {
    let root = workspace();
    let mut sources = Vec::new();
    rust_sources(&root.join("crates"), &mut sources);
    assert!(
        sources.len() > 40,
        "the walk found the workspace's sources, so an empty result means it \
         looked in the wrong place: {} files",
        sources.len()
    );
    let mut names = Vec::new();
    for path in sources {
        let text = std::fs::read_to_string(&path).expect("a source is readable");
        // `split`, not `match_indices`: the iterator of the latter yields
        // the match itself ("fn "), and `&tail[3..]` of that is the empty
        // string, so a set built that way holds no names at all.
        for tail in text.split("fn ") {
            let name: String = tail
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() {
                names.push(name);
            }
        }
    }
    names.sort();
    names.dedup();
    names
}

#[test]
fn the_target_names_both_tui_contracts() {
    let text = spec();
    let target = section(&text, "## Target");
    for doc in TARGET_DOCS {
        assert!(
            target.contains(doc),
            "the loop's target names {doc}, so a turn knows which claims it is \
             asserting. Target:\n{target}"
        );
    }
}

#[test]
fn the_metric_is_the_command_the_loop_ran_with() {
    let text = spec();
    assert_eq!(
        fenced(section(&text, "## Metric")),
        METRIC,
        "the re-point changed the target and left the metric alone. A different \
         measure is its own decision, and the loop's best value is read against \
         this one"
    );
}

#[test]
fn every_entry_matches_the_words_its_anchor_holds() {
    let text = spec();
    let entries = queue_entries(&text);
    assert!(
        entries.len() >= 3,
        "the queue is the loop's work list, so fewer than three entries means \
         the parse stopped finding them: {} entries",
        entries.len()
    );
    for entry in &entries {
        if let Some(fault) = anchor_fault(entry, &window_around(entry)) {
            panic!("{fault}");
        }
    }
}

#[test]
fn a_closed_entry_is_read_as_a_test_or_a_correction() {
    let closed = "docs/design/tui-read-v0.md:5` — \"crate is not in the tree\" — \
                  restated to match the tree, closed by `the_status_block_matches_the_tree`";
    let entry = parse_entry(true, &format!("`{closed}"));
    assert_eq!(
        closure(&entry.rest),
        Some(Closure::Test("the_status_block_matches_the_tree")),
        "an entry closed by a test says `closed by `the_test``, and that is the \
         name the other fixture looks up under crates/. Getting this wrong makes \
         the gate reject every correctly closed entry: {}",
        entry.rest
    );

    let prose = "docs/design/tui-read-v0.md:5` — \"crate is not in the tree\" — the \
                 status mentions `crates/eve-tui` and `eve help`, and says nothing \
                 else about how it closed";
    let entry = parse_entry(true, &format!("`{prose}"));
    assert_eq!(
        closure(&entry.rest),
        None,
        "a path named in an entry's own prose is not a citation. Reading the last \
         backticked word instead of the closing clause closed this entry with \
         `crates/eve-tui` as its test, which is a path and not a fixture: {}",
        entry.rest
    );

    let corrected = "docs/design/tui-read-v0.md:5` — \"crate is not in the tree\" — \
                     the status now names the crate and the suites it ships, \
                     corrected: \"crates/eve-tui is in the tree\"";
    let entry = parse_entry(true, &format!("`{corrected}"));
    assert_eq!(
        closure(&entry.rest),
        Some(Closure::Corrected("crates/eve-tui is in the tree")),
        "a claim the tree contradicts closes as a correction, and the words it \
         quotes are the evidence the other fixture looks for in the doc: {}",
        entry.rest
    );

    let unterminated = "docs/design/tui-read-v0.md:5` — \"q\" — corrected: \"no end";
    assert_eq!(
        closure(&parse_entry(true, &format!("`{unterminated}")).rest),
        None,
        "a correction whose quote is never closed is malformed, not a closure"
    );

    assert_eq!(
        closure("no closing clause at all"),
        None,
        "an entry that names nothing has closed nothing"
    );
}

#[test]
#[should_panic(expected = "says how it closed one way or the other")]
fn an_entry_that_names_a_test_and_a_correction_is_refused() {
    let both = "docs/design/tui-read-v0.md:5` — \"q\" — closed by `a_test`, and \
                corrected: \"some other words\"";
    let entry = parse_entry(true, &format!("`{both}"));
    let _ = closure(&entry.rest);
}

#[test]
fn a_closed_entry_states_how_it_closed() {
    let text = spec();
    let defined = defined_functions();
    for entry in queue_entries(&text) {
        if !entry.done {
            continue;
        }
        if let Some(fault) = closed_entry_fault(&entry, &defined, &window_around(&entry)) {
            panic!("{fault}");
        }
    }
}

/// One entry anchored at a line that exists, with a body this file
/// controls. The queue holds no closed entry until the loop takes a turn,
/// so the closure rules are proven here against text this file owns —
/// every case in the loop's verification contract is one of them, and
/// none of them needs a hand-edit of the spec to run.
fn entry_with(done: bool, body: &str) -> Entry {
    parse_entry(done, &format!("`docs/design/tui-read-v0.md:5` — {body}"))
}

/// The claim three of the queue's entries are about, and what the doc
/// says about it once the sentence is honest.
const CLAIM: &str = "the crate is not in the tree";
const NOW: &str = "the crate is in the tree and ships five suites";

#[test]
fn a_closure_is_held_to_the_text_it_claims() {
    let exists = ["a_fixture_that_bites".to_string()];
    let still_false = format!("the status still says {CLAIM}");
    let corrected = format!("the status now says {NOW}");

    let by_test = entry_with(
        true,
        &format!("\"{CLAIM}\" — held, closed by `a_fixture_that_bites`"),
    );
    assert_eq!(
        anchor_fault(&by_test, &still_false),
        None,
        "an entry closed by a test is about a claim that still stands, so its \
         words are what the doc holds"
    );
    assert_eq!(
        closed_entry_fault(&by_test, &exists, &still_false),
        None,
        "a closed entry naming a fixture that exists passes. Getting this \
         backwards refuses every correctly closed entry"
    );

    let invented = entry_with(
        true,
        &format!("\"{CLAIM}\" — closed by `a_fixture_nobody_wrote`"),
    );
    let fault = closed_entry_fault(&invented, &exists, &still_false)
        .expect("a name that resolves to nothing is not a closure");
    assert!(
        fault.contains("has to exist under crates/"),
        "an invented fixture name fails on the existence assert, not on the \
         anchor: {fault}"
    );

    let correction = entry_with(
        true,
        &format!("\"{CLAIM}\" — restated to match the tree, corrected: \"{NOW}\""),
    );
    assert_eq!(
        anchor_fault(&correction, &corrected),
        None,
        "a correction closes an entry by putting new words where the claim was, \
         so the claim's absence and the correction's presence are both required"
    );
    assert_eq!(
        closed_entry_fault(&correction, &[], &corrected),
        None,
        "the closure rule reads the anchor for the same two things the drift \
         rule does, and does not disagree with it"
    );

    let fault = anchor_fault(&correction, &still_false)
        .expect("quoting new words while the claim stands corrects nothing");
    assert!(
        fault.contains("corrects nothing"),
        "a correction is the claim leaving the doc, and the gate holds it to that: \
         {fault}"
    );

    let fault = closed_entry_fault(&correction, &[], &corrected.replace(NOW, "something else"))
        .expect("a correction quoting words the doc never got is not evidence");
    assert!(
        fault.contains("not in the doc next to the anchor"),
        "the quoted words are what the correction is evidence of: {fault}"
    );

    let open = entry_with(false, &format!("\"{CLAIM}\" — what closing it takes"));
    assert_eq!(
        anchor_fault(&open, &still_false),
        None,
        "an open entry points at a claim that is still in the doc"
    );
    let fault = anchor_fault(&open, &corrected)
        .expect("the claim left the doc and the entry still describes it");
    assert!(
        fault.contains("close the entry as a correction"),
        "the failure says how to clear it, and clearing it as a correction is \
         the honest way once the sentence is rewritten: {fault}"
    );

    let neither = entry_with(true, &format!("\"{CLAIM}\" — and that is the shape of it"));
    let fault = closed_entry_fault(&neither, &[], &still_false).expect("no closure at all");
    assert!(fault.contains("says neither"), "{fault}");
}

#[test]
fn the_queue_only_covers_the_two_contracts() {
    let text = spec();
    for entry in queue_entries(&text) {
        assert!(
            TARGET_DOCS.contains(&entry.anchor.as_str()),
            "the loop was pointed at two documents, so an entry anchored in {} \
             is not one of its turns. Either re-point the loop — its own \
             decision, its own turn — or drop the entry.",
            entry.anchor
        );
    }
}
