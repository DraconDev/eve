# Eve web companion v0

Status: active product direction. This document supersedes the product
direction in `docs/design/web-retirement.md` and `docs/design/web-depth-v0.md`.
Those files remain historical records of the removed workbench and are not
implementation requirements.

## Product decision

Eve has two first-class human surfaces. The CLI remains dependable for pipes,
scripts, SSH and terminal operators. `eve web` opens a local browser companion
for a visual workspace with several projects and sessions in one place.

The browser is a projection over the same session journal and frontend view
model used by the CLI. It does not create a second transcript, event format or
agent runtime. The first release is local-only and loopback-bound. Hosted mode
is a later product with separate authentication, authority, secret handling,
reconnect, tenancy and plugin-trust contracts.

New profiles open a one-time tool-mode wizard before the first live chat. The
power-user YOLO mode is selected initially for fast local work. Ask and Deny
remain explicit choices, and the wizard states that these modes control
approval only. They do not sandbox subprocesses or reduce the account
authority available to an approved tool. The choice is stored with the
profile. Creating, switching, editing or deleting a profile leaves existing
chats and pending approvals alone. Tools & approvals offers **Apply policy
to this chat** when the chat is idle and its policy differs. The host checks
the expected policy and running state again before accepting that action.

For a new web chat, an explicit model choice in this tab takes precedence
over the project default, then the profile preference, then the first model
of the sole configured provider. If that first model is known to cost more
than $3 per million input tokens, the first one known to cost less is used
instead; the terminal surfaces follow the same rule. Multiple providers without a selection
require a choice. Eve checks local provider configuration before allocating
a new journal. The check cannot guarantee that a remote service will accept
the credentials or model. Existing chats use their saved or remembered
selection ahead of the project default and skip the profile preference.
Board workers inherit model resolution from their parent chat.

The composer is one row: plus menu, prompt, thinking level, tool permission,
model and send. On a narrow screen the prompt takes its own row above the
controls. Each control opens one popover. The thinking control appears only for
a model Eve can set a level on, and a chat keeps its level in web state. The
model popover lists connected providers only and links to the full catalog.

Connecting a provider is its own dialog. Unless the page runs with `--demo`, it
asks the provider for its model list with the key just entered, which is free,
before saving anything. A refused key is reported and not saved. If the provider
cannot be reached, the operator can choose to save the key unchecked. A model
list that comes back is cached the way `eve models` caches it.

The active folder is switched from the plus menu, which shows the absolute
path. The project hub offers
**New chat here** for projects that support sibling sessions. If a saved
route names a missing project, Eve blocks sending until the operator retries
or chooses another project. Draft text stays in tab storage by workspace,
project and chat. Explicit new-chat model and policy choices also include
the profile ID.

## v0 workspace

`eve web [workspace-root]` serves a browser shell and discovers projects below
the selected root. A project is a named directory containing Eve session
storage. A session card shows its project, title, model and journal high-water.
Projects backed by sibling `.eve-chat*` roots can create another session from
the browser. A direct journal root remains a single-session project, so the
browser disables that action instead of implying that it can split the journal.

The browser layout has four stable regions. A project rail switches projects
without losing the current session. A session list shows running, waiting,
completed and failed states. A transcript separates assistant text, prompts,
tool calls, results, diffs and approvals. A composer submits a prompt to the
selected session and shows its request state while durable events catch up.

Each tool call is one row: what it did in plain words, on what, and how
long it took if that was a tenth of a second or more. The tool's own name is
the row's tooltip and is in the record inside. An approval is folded into
the call it allowed, which says so when somebody was asked, and an edit's
receipt into the edit. A refused call keeps its own row, naming what was
refused; the journal's own sentence about it is not repeated below. A
refusal is an answer, so a run that goes on from one and replies is finished,
not failed. A call whose run was stopped reads "Stopped". A command that
starts by moving to the project folder is shown without that part; the whole
command is its tooltip.

The Git view and its count leave out Eve's own untracked chat records.
Commands, agents, memory and skills under `.eve-chat` are still listed.

Images can be pasted, dropped or picked from the plus menu: PNG, JPEG, GIF
and WebP up to 8 MiB, judged by their bytes. `POST /api/v0/image` saves one in
the project's `.eve-images/`, a folder that ignores itself in git, and the
message mentions it on its own last line, so what is sent is an ordinary
`@image`. Thumbnails sit above the text and removing one removes its mention.
The chat shows the picture from the copy in its own `assets/` instead of the
file name. Files in `.eve-images/` stay until somebody deletes them.

When the transcript overflows, the right edge shows one marker per prompt.
Click a marker or use the arrow keys and Enter to jump to a prompt and open its
Activity beside the chat. Clicking the chat closes that panel. Latest
resumes following the run. Teal marks ordinary turns, blue indicates work in
progress, amber flags pending approval or partial output, and red signals
failure. Each marker also names its state and previews the prompt.

The composer keeps the plus menu, thinking, permission and model controls,
and send or stop button visible, and nothing else sits above the conversation: a status line appears
inside that row only when there is something to say, and a held approval or a
queued message appears as its own card. The plus menu switches the active
folder, offers text attachments, carries Steer and Queue next during a run,
and shortcuts to Settings.

Speaker identity is colour, not a repeated name: a teal edge and square mark a
prompt, a blue one marks a reply. Each message exposes its actions through a
single `⋯` menu — Copy, Preview, Save excerpt, New chat from reply, Branch
here, Retry prompt and Tree to go back — so no reply costs an action row.
The full-page Settings view groups profiles, tools and approvals, project
context, extensions and activity. The transcript scrollbar stays teal across
run states. Status colors belong to the numbered prompt markers.

New profiles default to the Prism emblem. The built-in Reviewer uses Quiet.
New chat names the project (click it to switch) and shows its branch, how
many files have changed, and its path. The starters follow from that:
uncommitted work offers a review and picking up where you left off, a clean
repository offers a review of the last commit, and a folder without git gets
general ones. They come from the same read-only `changes` route as the
Changes view, leave out Eve's own `.eve-chat*` journals, and only fill in the
message; nothing is sent until you send it.

The New chat artwork picker preserves each profile’s choice of Prism, Dusk,
Sunset, Eclipse, Orbit or Quiet across restarts. Artwork stays outside the session protocol.

## Transport and truth

The browser uses a local HTTP server. Eve prints a private loopback URL with a
per-process token in its fragment. API requests require that token, reject
unexpected Host values, refuse transfer-encoding requests, and enforce short
read/write deadlines.

The shell is the exception, and it has to be: a navigation carries no request
header the page can set, and the token lives in the fragment, which browsers
never send to the server. `/`, `/index.html`, `/app.js`, `/style.css`, the three
images and the icon are therefore served before the token check, under the same
Host rule, so the page can load and read the token from its own URL. `/health`
is public for the same reason — a caller that wants a liveness answer cannot
know a token that is generated per launch and printed to stdout — so a local
process can learn that Eve's web server is listening. Nothing behind `/api/` is
reachable without the token, and no shell route reads or writes project, session
or journal state. Read routes expose project and session summaries, bounded
history, and follow the event stream. Reconnect sends
the last sequence and receives only missing events. A torn journal tail returns
a visible recovery state and never a guessed prefix.

The wire event is `eve/session-events-v0` from `eve-frontend::events_json`.
The journal remains authoritative. The server only serializes the existing
projection and does not write browser-specific records.

The first write capability is prompt submission for the selected `chat`
session. `POST /api/v0/prompt?project=<id>&key=<folder>&session=chat` accepts a
plain-text prompt of up to 32 KiB and starts the same `eve exec` runtime that the CLI uses.
The response acknowledges submission. The event route supplies durable text and
tool evidence. The run route adds process-local outcome, safe error category
and event range from `eve/final-result-v0`. The pipe reader keeps at most
2 MiB plus one overflow byte and drains the rest. Missing or invalid results
fail closed. Raw errors and settled replies stay out of run receipts. A browser
reload can recover these receipts while the companion is still running.
Restarting the server leaves only the durable journal. Every other write route
accepts at most 8 KiB, except the image route.

While a run is active its receipt also carries `elapsed_ms` and `live`, a
preview of the reply being written. The child keeps the current round's text in
`ui.live.tmp` in its session root, mode 0600 and at most 256 KiB, and removes it
when the session closes. The `.tmp` name matters: the journal refuses unknown
files in a session root and accounts these as scratch, so a file left by a
killed run never blocks the session. `live.after` is the journal position when
the round opened, `live.text` holds at most the last 64 KiB, and `live.clipped`
says whether earlier text was left out. The preview is not evidence. Nothing
replays it, and the page drops it once the journal holds a later reply.

Replies render as a Markdown subset built from DOM nodes, never from HTML in the
reply. Only `http` and `https` links are clickable, each shows its host, and
they open in a new tab without a referrer. Images are not loaded. Code is
highlighted in the page with no added dependency.

Settings shows the project, trust and active tool policy. Selecting a timeline
marker opens Activity for that turn, with session bookkeeping folded. The recorded trace covers the latest 16
prompts, with at most 128 facts and 48 KiB of fact data per turn. Tool input
and output excerpts use up to 2,048 bytes per field plus a truncation marker.
Call IDs link admission, output, settlement and timing. Approval receipts
retain their own sequence because they have no call ID. Provider errors show
the recorded category and human detail.

On a failed turn there are two restore affordances, and they restore different
things. The failed-turn card in the transcript loads the full journal prompt
into an empty composer; Retry prompt sends that same text immediately as a new
turn under the current policy. The failed-run panel restores the text that was
typed into the composer at submit time, which is what the page remembers per
tab: for a prompt carrying `@file` mentions the journal holds the expanded
text, so the panel restores the unexpanded original, and in a new tab it has
nothing to restore and offers no button. Both require an editable, idle chat
and a prompt within the composer limit. Branch here creates a sibling through
the selected terminal phase where sibling journals are supported. Earlier
file changes remain in place.
The latest partial reply is labelled using the run receipt's sequence range.

Approval cards say what Eve wants to do in plain words, with the tool's name
as a tooltip, and show the exact arguments and the working directory. During a
run, changing to Ask or Deny interrupts the owned child. The current policy remains visible until that child exits
and the server saves the next policy. Stopping cannot reverse prior effects.
Selecting YOLO at an approval answers the current request and lets the rest
of that run go ahead without asking; the chat keeps YOLO afterwards. Chosen
while nothing is being asked, it waits for the next turn. A message sent
while a choice is still being saved waits for it, and is not sent if the
save fails. A pending choice
lives in the server process until settlement. A save error is reported
explicitly. A one-time answer leaves the session policy unchanged.

Polling validates the selected project and journal independently of sibling
sessions. A complete replay without recovery notices can populate a bounded
cache of file metadata for the last cursor. A changed segment, different
cursor or unstable scan requires replay. Workspace discovery still enumerates
all projects and sessions.

The selected project root is the working folder for a new chat. The browser
names its absolute path in the plus menu and uses it as the launch
`current_dir`. If a project named in the browser URL disappears, reload refuses
with a project-unavailable message instead of silently moving the draft to a
different folder.

The browser uses `FrontendKind::Rpc` at v0. The kind is a transport contract,
not a renderer name, so adding a `Web` tag would create needless compatibility
work. A browser-specific grant must be a versioned capability with conformance
coverage.

## Extensions

Extensions contribute typed panels and actions through the existing frontend
contribution metadata. A contribution declares a stable id, title, required
capability and bounded payload. The browser renders a panel only after the
host grants that capability. Unknown contributions remain visible as labelled
unavailable items instead of being executed or silently discarded.

The first extension panels are tool activity, diffs and approvals. Arbitrary
custom HTML, JavaScript injection and remote extension downloads are outside
v0.

## CLI parity and future adapters

Every browser operation has a CLI equivalent or a durable journal fact. The
CLI is never a fallback that loses information. `eve events`, `eve replay`,
`eve steer` and `eve fleet status` remain useful when the browser is closed.

Controlling another agent CLI such as Pi, Codex, OpenCode or Agy is a later
adapter feature. It would require a process/PTY reader, output normalization,
capability warnings and an authority boundary. It is excluded from the web
foundation so an external process cannot become an accidental privilege
escalation path.

## Motion

Movement reports something: the start-page line answers typing and the
pointer, the line beside the live label rises with the text arriving and beats
while a call runs, and a run seen finishing sweeps the composer once. The
drawing loop stops when neither line is visible, the tab is hidden, a dialog
covers the start page, or the page has been left alone for 30 seconds. With
`prefers-reduced-motion` each line is a single still frame and nothing else
moves. The Quiet artwork choice removes the start-page line.

While a run is alive, a refused read of its journal means it is being written.
The page looks again within 150 ms, at most 20 times, before it reports it.

## Delivery slices

1. Static local shell with project rail, session list, responsive full-width transcript, composer and an honest empty state. **Shipped in the local companion.**
2. Read-only project/session discovery and bounded replay. **Shipped in the local companion.**
3. Live follow with sequence-based reconnect and torn-tail reporting. **Shipped as bounded polling with cursor resumption.**
4. Prompt submission with an explicit local write route. **Shipped for the `chat` session.**
5. Approval, diff and tool panels from the shared projection. **Shipped in the local companion (including browser-owned approval prompts via `ui.outbox`/`ui.inbox`).**
6. Extension contribution panels with deterministic fixture coverage. **Shipped in the local companion.**

Hosted mode and external CLI adapters remain design-only contracts in
[`web-hosted-boundary-v0.md`](web-hosted-boundary-v0.md) and
[`web-external-cli-adapters-v0.md`](web-external-cli-adapters-v0.md). Each
shipped slice keeps the line CLI and fullscreen terminal surface unchanged and
passes the normal offline gates. No cloud listener, registry, remote plugin
distribution or external CLI adapter ships in local `eve web`.

## Worker board supervision

Open Settings → Workers & tasks from a regular chat. The top approval belongs
to that chat. A child question appears in its own task card after Refresh
board. Find approval filters the list and focuses the first waiting task.
The board offers a single decision per child request. Changing the parent
policy is a separate operation.

A board answer carries the task id, revision, attempt, live run id, question
id and either `y` or `n`. Eve resolves the child from the locked task and
checks the live binding, then checks the current outbox and answers before
writing. The response projects the updated task. Pending questions are live
state and are never copied to the task history.

Pause and Stop request an interrupt. Only the reaper can turn a live
`pausing` task into `paused`. Stop settles as `interrupted`. Check the
journal and project changes before Resume. Resume starts another attempt in
the same child journal and asks the worker to check prior progress. Retry
starts a new child journal. Neither action rewinds file changes. A lost host
cannot signal a child using persisted identifiers.

Search matches task text, state, reason or child key and worker summary or
identity. Enter or Down from search focuses the first visible evidence
summary. Up, Down, Home and End move between summaries. Enter toggles the
current history. Up from the first summary returns to search. Inspect worker
journal loads recent facts inline, subject to the trace bounds. Hand-offs
started by another supervisor remain inspectable and read-only.
