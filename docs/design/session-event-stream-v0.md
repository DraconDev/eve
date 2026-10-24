# Session event stream v0 (`eve events`)

The journal is durable. What it was not — until now — is **readable
while it happens**, by something that is not a terminal.

A hundred headless workers is a hundred processes to watch. Polling
their process tables tells you they exist; it does not tell you what
they are *doing*, whether one is waiting for a human, or whether one is
about to fail. The fleet table the operator needs (one row per worker,
one state per row) is built on a stream, and this is that stream's
first surface: **a session's own durable record, projected as one JSON
object per event.**

The queue already had one (`docs/design/headless-queue-run-v0.md`,
"The event stream"). This is the session half: the same grammar, the
same discipline, over the journal the frontend contract already
sanctions.

## The command

```
eve events --dir <session-root> --session <id> [--after <sequence>]
```

- `--dir` is a **session root** — the same root `--session-root` names
  elsewhere. The journal lives at `<root>/segments/`; the operator does
  not repeat the layout.
- `--session` is the id of the session to read. It is **required**: a
  session id is a fact, and reading the wrong session's journal
  silently is worse than one more argument.
- `--after` is the **resync point**: the stream holds the events
  *above* that sequence and nothing at or below it. A supervisor that
  has seen a prefix resumes from where it stopped.

Exit 0 is a stream read, 1 is a read that failed, 2 is a refusal that
read nothing.

## The grammar

**One JSON object per event, one line each.** No array, no trailing
comma, no pretty printing: a line is a record, and a consumer that
reads lines never has to wait for the end of a stream to know what
happened.

```json
{"schema":"eve/session-events-v0","sequence":12,"kind":"message","call":null,"payload":"aGk="}
{"schema":"eve/session-events-v0","sequence":13,"kind":"call-admitted","call":"call-1","payload":"dG9vbD10b29sL3JlYWQ="}
```

| member | meaning |
|---|---|
| `schema` | always `eve/session-events-v0` — the tag travels in every line, so a consumer that meets a line it does not understand can say *what* it did not understand rather than guessing |
| `sequence` | the event's durable sequence; it orders the stream and it is what `--after` names |
| `kind` | the contract's kind tag: `message`, `call-admitted`, `call-settled`, `usage`, `custom`, `recovered-tail` |
| `call` | the call the event concerns, or `null` |
| `payload` | the record's bytes, base64 — the encoding the journal itself uses, so a consumer that can read one can read the other |

The payload is base64 and the kinds are the contract's own: this is a
**projection of `FrontendEvent`**, byte for byte, and the end-to-end
fixture asserts the CLI's stdout equals `event_to_json` of every event
the contract replays. The command adds nothing and drops nothing.

The identifier escaping and the base64 encoding are **one escaper and
one encoder**: `eve_core::write_json_string` and `eve_core::b64_encode`,
the same functions the journal's envelope codec uses. Two surfaces that
could disagree about how to spell a string are the bug this avoids.

## The stream is a view of the journal, never a second truth

Every line is a record the session's journal actually holds. The
journal stays the durable record; the stream is what it holds,
projected. A consumer that loses the stream loses nothing: it reads
the journal again and gets the same events.

The contract's replay is **bounded** (`MAX_REPLAY_EVENTS = 4096`), so
the command **pages**: it reads a page, writes it, and asks for the
next one after the last sequence it wrote. A consumer that reads the
whole stream sees every event, in order, without the command ever
holding the whole session in memory. A page that makes no forward
progress stops the paging rather than spinning.

`--after` is the same mechanism from the other end: it names the
sequence a consumer already holds, and the stream starts there.

## Reading creates nothing

`eve events` opens the journal read-only. It takes no session lock,
writes no segment, and creates no directory — a root that never ran is
an **empty stream**, not an error and not a new journal.

Three outcomes, three different answers:

| the root | what `eve events` says |
|---|---|
| no `segments/` yet | exit 0, an empty stream, and a note on stderr naming the root that is empty |
| `segments/` present, the session absent | exit 1 — the journal holds a **different** session, which is a mistake worth hearing about |
| `segments/` present, unreadable or corrupt | exit 1 |

The empty case is a note on stderr, not silence: a supervisor that
polls a hundred roots learns which one has not started, and a
misspelled path is visible rather than swallowed. The stdout stream
stays pure NDJSON in every case.

## What this is not

- **Not a protocol.** It is a file of JSON lines, not a socket, not a
  request/response surface, not a wire contract between processes that
  can be relied on to stay shaped. The schema tag names the projection,
  not a promise about a future one.
- **Not a live feed.** This is the **catch-up** half: it reads what the
  journal holds *now*. The CLI session does not publish to the spine,
  so there is nothing to tail yet; a live half needs the session's
  write path to publish, and that is named work, not a mode flag.
- **Not a second truth.** The journal is the record. This is the
  observation of it.

## Proves it shipped

- `a_headless_run_reads_back_as_one_json_object_per_line` — the
  stream is the contract's projection, byte for byte, and one line per
  journalled record.
- `the_stream_holds_only_what_comes_after_the_sequence_it_is_given` —
  `--after` is the resync point; a cursor past the end is an empty
  stream; a cursor of zero is refused.
- `a_root_that_never_ran_is_an_empty_stream_and_stays_empty` — the
  empty case exits 0, says nothing on stdout, names the root on
  stderr, and leaves the root untouched.
- `a_refused_read_reads_nothing` — a missing or unusable session id is
  a refusal, and a refusal writes no stream.
