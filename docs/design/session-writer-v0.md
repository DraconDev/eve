# Session writer v0 — EVE-09

Companion to `docs/design/session-journal-v0.md` (EVE-08). This milestone adds
mutual exclusion, group-commit durability, explicit relaxed-mode metadata, and
torn-tail recovery. Same lossless policy: acknowledged history is preserved;
admission stops rather than silently sacrificing replay. No real session data
is touched; tests use fixture files only.

## Lock format and second-writer policy

The journal file and its lock are separate files: `<name>` (journal, any
extension chosen by the host) and `<name>.lock`. The lock file is a
**persistent companion inode**: created if absent, never unlinked, renamed or
replaced while any writer may exist. Mutual exclusion is granted exclusively
by the kernel (`flock`-style exclusive advisory lock via `try_lock_exclusive`):
a second `acquire` fails with `LockHeld` while any descriptor is held, exactly
like `O_EXCL` would — but without an unlink race.

The owner record `{ pid: u32, boot_id: u64, heartbeat_nanos: u64, owner_hint:
u64, magic: "EVELOCK\x01" }` (36 bytes, little-endian fields, fixed 36-byte
length) is written AFTER acquisition and is DIAGNOSTIC ONLY: it can never
grant or deny ownership. Specifically there is no stale takeover: a dead PID,
a foreign boot identity, or an ancient heartbeat does NOT authorize removing
or overriding a held lock, because a PID probe cannot distinguish a live
holder from a recycled PID and /proc probing is unreliable under containers.
Stale detection remains valuable for operator diagnostics: `LockHeld` carries
the on-disk record verbatim (typed `Held(Option<LockOwner>)`), so the host can
see the likely previous owner. Crash recovery needs no theft: when the owner
process dies, the kernel releases its descriptor and the next acquirer takes
the SAME inode's lock, reading the stale record into `replaced_owner` as
evidence. A corrupt or partial record refuses acquisition with `LockCorrupt`
(the bytes are preserved byte-for-byte, never auto-deleted). The lock file and
its parent directory entry are synced before any journal append is allowed.

Holding the lock does not depend on wall-clock renewal; `renew(heartbeat)`
updates the diagnostic field through the owned descriptor and fails closed
(poisoned) on storage error, without ever releasing the mutex. `Drop` closes
the owned descriptor (releasing the kernel lock); the file itself remains.

## Group commit and relaxed mode

`WriteMode::Strict` (default) fsyncs the journal on every append (group size
1, identical to EVE-08's per-record sync). `WriteMode::Relaxed` flushes each
append and fsyncs when a byte-threshold OR a record-count threshold is
reached, or on explicit `commit()`. The acknowledgement type distinguishes
durability un-fakeably: `Ack::Durable` (private-construction receipt, strict
or group path), `Ack::FlushedNotDurable(record)` (flushed, may be lost in a
crash), and `Ack::GroupDurable(GroupReceipt)` (threshold sync committed this
record and every earlier flushed frame). `GroupReceipt` has private fields and
no public constructor, so a flushed record can never be re-wrapped into a
durable acknowledgement by application code. The mode is persisted as journal
metadata (below) so reopen reports the true durability boundary; reopen
reports the durable high-water and the written high-water separately.

Mode is recorded in an EXPLICIT length-delimited header metadata region
(journal framing version 2): after magic/version/session, a u16 BE metadata
length (capped at 4096 bytes) followed by exactly that many opaque bytes. The
writer layer owns 17 of them: one byte mode tag (0x00 strict, 0x01 relaxed)
plus the 8-byte big-endian byte threshold and 8-byte big-endian record
threshold (relaxed only). Parsing never infers metadata from frame bytes: v1
files consume no metadata and read as strict; v2 files reject oversized or
truncated regions and unknown tags as typed errors (`UnsupportedMode`,
`InvalidMetadata`). Mode changes after reopen are refused (`ModeMismatch`)
because switching durability semantics mid-history without an explicit
operator decision would make acknowledgement meaning ambiguous.

## Torn-tail recovery

Recovery is explicit (`Journal::recover`, file adapter only) and performed
under the session lock. Planning is read-only: only a truncated final frame
(clean EOF after a complete prefix; `Corrupt("truncated frame/header")` with a
validated complete prefix) qualifies. Invalid complete frames, malformed
lengths, partial headers and I/O errors abort recovery with the file
untouched. Before any truncation, a 32-byte intent record is appended and
fsynced to the sidecar `<path>.recovery` and the parent directory is synced:
magic `EVERCV01`, retained bytes (u64 BE), original bytes (u64 BE), last
complete sequence (u64 BE, 0 = header only). Only then is the journal
truncated to the last complete frame boundary and the truncation fsynced. A
partial (unaligned) intent record — a crash mid-write to the sidecar — blocks
automatic recovery AND subsequent opens (`Corrupt`); an operator reconciles.
Sidecar evidence is validated structurally (magic, ordering, alignment, 64 KiB
cap) at open time even on clean journals: `reopen_file`, `recover`, and the
new-file `LockedSessionWriter::create_or_recover` branch refuse
an invalid sidecar rather than ignore it. A non-empty orphan sidecar with no
journal refuses creation (no phantom tails); a missing sidecar is clean history.

Repair evidence is never silently forgotten: the loaded sidecar history is
emitted by EVERY subsequent `replay` as typed `ReplayItem::RecoveredTail
{ dropped_bytes }` notices, positioned before the first post-repair record
(end-of-stream for an empty journal). Replay order is interleaved: prior
records, then each tail whose retained boundary has been passed, then
post-repair records. New-file creation shares the EVE-08 namespace rule:
the journal header is file-synced and its parent-directory entry is synced
before the writer is exposed, so the first durable acknowledgement names a
file the directory survives a crash to name. An interrupted repair — intent recorded
but truncation not (yet) done — is retried by the next `recover` call, which
appends a second complete intent record; interruption after truncation leaves
the notice permanently visible through replay via the sidecar. Truncation
preserves the last acknowledged durable prefix by construction: only bytes
after the final complete frame boundary are removed. Torn data is never
replayed, never re-encoded, never silently ignored. Complete unacknowledged
frames that survived a failed sync are reconciled by reopen's
validate-and-sync, not silently retried.
