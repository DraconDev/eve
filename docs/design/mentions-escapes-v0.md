# @-mentions and !-escapes (EVE-57)

Chat input carries two expansions before it becomes a turn. Both
run through `handle_key` like everything else, so keystroke tests
prove them.

## @path mentions

`@` at start-of-line or after whitespace opens a path token (read
to whitespace or closing punctuation, trailing `.`, `!` and kin
stripped). Mid-word `@` stays literal — `user@host` never matches.

The two halves of that rule pull against each other, and both are
asserted together (`mention_tokens_stop_at_punctuation_without_eating_dots_inside_a_path`).
`.` is deliberately *absent* from the terminator set and stripped only
from the tail, so a sentence ending `@notes.txt.` resolves to
`notes.txt` while `my.file.txt` survives whole. Break it either way and
mentions fail in the most ordinary way there is: normalising dots away
turns `my.file.txt` into `myfiletxt`, and letting a dot terminate it
truncates the name to `my`. Neither is caught by mentioning a bare path
with no punctuation around it, which is what the inlining fixture does.

This is a prompt-integrity boundary as much as a parsing one: a mention
inlines file content into the provider-bound text, so the matcher decides
what the model sees. A token resolving to the wrong name silently inlines
the wrong file, or nothing while the view reports an inclusion the user
never received.

Each mention appends a fenced `<file path="…">…</file>` block to
the provider-bound text; the user's own words stay verbatim up
front, and the view names every inclusion (`included @path (N
bytes)`) (`mention_inlines_file_with_budget_note`). The echo
fallback echoes the expanded text, which is
what makes mentions testable without a live provider.

Budgets (bytes, enforced before any provider call), and the two are
deliberately *opposite* policies:

- Per file: truncate at 32 KiB with a `[…truncated at …]` marker;
  the turn still submits.
- Per turn: refuse **past** 64 KiB total — never bill half-context.
  **The budget charges each distinct file once.** A turn naming one
  32 KiB file three times is admitted, because it costs 32 KiB; charged
  per token it would cost 96 KiB and the turn would be refused, which is
  the same self-inflicted denial as an admission bound that is too tight.
  The dedupe is what makes "past 64 KiB" a statement about content rather
  than about typing
  (`a_repeated_mention_is_inlined_and_charged_once`: one mention, one
  fenced block, one copy of the content, and — as the contrast that gives
  it meaning — three *distinct* capped files are refused, so only the
  dedupe separates the two outcomes).
  "Past" is load-bearing: a turn landing on exactly 64 KiB is inside the
  budget and is admitted
  (`the_per_turn_mention_budget_admits_exactly_the_limit_and_refuses_past_it`).
  The existing budget fixture only reached the far side — three 40 KiB
  files, 96 KiB kept — so a budget that refused at 48 KiB would have
  passed it untouched.

  The budget charges bytes *after* per-file truncation, not what was on
  disk. Ten oversized files cost 10 × 32 KiB, the same as ten files
  exactly at the cap. That is also the only thing the operator can
  reconcile: the charge follows what enters the provider-bound text.

Both halves are pinned together
(`mention_budgets_refuse_the_turn_and_truncate_the_file`), because the
asymmetry is the whole contract: one oversized file **degrades**, three
of them **abort**. The abort has to happen before the provider call, so
nothing is billed and — checked through a reopen, so it is the journal
and not the view — nothing is journaled either. A regression that
submitted the turn and then complained would bill the operator for a
context they never agreed to, and would leave a refused turn sitting in
the transcript.

Refusals (loud banner, turn aborted, nothing journaled): missing
or unreadable paths (`missing_mention_refuses_loudly`), directories
and NUL-bearing (binary) files
(`directory_and_binary_mentions_refused`), paths outside the project
(`mention_outside_the_project_root_is_refused`), and
well-known secret basenames anywhere
(`mention_refuses_secret_file_names`).
No tilde expansion in v0 (`a_mention_never_expands_a_tilde`); relative
paths resolve against the **project root** — the launch directory the
session captures at open — not the journal root
(`a_relative_mention_resolves_against_the_working_directory`, whose
working directory is the project root in tests).

Mentions inline file content into the provider-bound text with no
approval prompt, so the project root is the containment boundary: a
mention can never name a file outside the project, and bearer-shaped
files (the eve credentials file, `.env` variants, private keys, netrc)
refuse even inside the root rather than ship secrets to a provider.
The journal root is never the base: the loop writer refuses foreign
files next to the journal, so user files cannot live there — scoping
to it would admit nothing. The fixture for the boundary stages a
sibling scratch outside the adopted project root in both the absolute
and the `..` form.

The tilde rule is a security property, not a parsing convenience. `~` is
where credentials live — `~/.ssh/id_rsa`, `~/.aws/credentials`,
`~/.netrc` — so an expansion added as a convenience would inline a private
key into the provider-bound text and hand it to whatever provider is
configured. A mention of `~/…` fails on the literal name, and the
refusal reports that literal name rather than a rewritten path, so the
half-expanded state (expand, fail, report the expanded path) is caught
too.

## !command escapes

A line starting with `!` never touches the model. It dispatches
as the `tool/shell` tool call through the approval gate (see
`approval-prompts-v0.md`): policy `Allow` runs at once, `Deny`
refuses without running, `Ask` prompts in the active frontend first. Grants run with stdin closed. In `off` they use the normal
process `sh -c`; in `workspace` they use the Linux private
namespace described in `exec-sandbox-v0.md` (and fail closed if
that namespace cannot be created). The bounded output journals as
the call's output frames (`shell_escape_journals_bounded_output`);
denials journal one approval-record
turn, so `/resume` and `/diff` see exactly what the user saw.

Three bounds, all marked in the journaled verdict line:

- Wall timeout (10 s): the child is killed and reaped (no
  zombie), pre-kill output kept, `[timed out after …]` recorded
  (`shell_timeout_kills_and_keeps_partial` for the verdict and the
  pre-kill output). The process half of that sentence was asserted by
  nothing: the verdict fixture cannot see a zombie, and one host per
  turn makes a missed reap a real leak rather than a curiosity. Both
  halves are now measured against the child's own pid — it is gone from
  `/proc` rather than left as a `Z` entry, and the call returns long
  before the child could have exited by itself
  (`a_timed_out_escape_leaves_no_child_or_zombie_behind`). That fixture
  carries the suite's one timing observation, deliberately: a host that
  stopped killing and merely waited would still reap, and the process
  table would come out clean thirty seconds later.
- Per-stream caps (8 KiB stdout, 8 KiB stderr): each truncates
  with a marker (`shell_output_truncates_at_cap`). Pipes drain on
  reader threads — a child filling
  its pipe cannot deadlock the waiter, and an infinite emitter
  cannot OOM the active projection (readers stop past the cap and drop the
  pipe). That last claim needed a fixture the earlier one could not be:
  `shell_output_truncates_at_cap` runs a finite ~300-byte emitter under a
  64-byte cap, so the reader always left on EOF and never crossed the cap
  at all. A real `yes` does, and the distinction shows in the verdict —
  an unbounded reader does not fail on a missing marker, it takes the full
  ten-second wall timeout and reports `[timed out ...]`, which is a timeout
  silently standing in for a working bound
  (`an_infinite_emitter_is_truncated_at_the_cap_and_never_times_out`,
  which requires the cap verdict, forbids the timeout one, and checks the
  payload is exactly the cap plus the marker). The reader reads in 8 KiB
  chunks and re-checks the cap between reads, so it may hold one chunk past
  the bound; the *rendered* projection is what carries the cap, which is
  what the fixture measures.
- Verdict: `[exit 0]`, `[exit N]`, or the timeout note. Failing
  commands journal output plus code — the output is the result,
  not an error banner. Stderr journals labeled, only when
  non-empty. Spawn failures become journaled text, never panics
  (`cap_result_output_truncates_with_marker`).

Empty `!` lines error without running anything, and an escape that
would otherwise continue the chain ends it
(`followup_escape_ends_chain_without_followup`).
