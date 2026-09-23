# Tool registry and approval policy v0 (EVE-18)

The transactional registry (EVE-15) answers *who owns this name*.
EVE-18 answers *what may this tool be called with, and who said so*:
public discovery with validated input schemas, an allow/ask/deny
policy with session-scoped approvals, and an auditable decision log.
Denial, a failed approval hook, and an unavailable headless approver
all prevent dispatch — fail-closed, loudly, with provenance.

## What this is not

Approval gates **authorization, never containment**. A denied tool
never dispatches; an allowed tool still runs with the plugin's full
ambient user authority (EVE-16: subprocess plugins are not sandboxed).
No API, log line, or UI copy in this module implies OS confinement —
the gate struct docs carry that disclosure, and the M3 sandbox lane
stays a separate backlog decision.

## Discovery: `ToolCatalog`

`Registry` indexes names; it carries no metadata. Tool metadata lives
in host-provided `ToolDescriptor`s:

- `name` (registry name rule: 1–128 printable ASCII minus
  quote/backslash), `description` (1–1024 bytes, human text),
  `params`: required + optional typed fields (string/integer/number/
  boolean), at most 32 fields, no duplicate names. Field names follow
  the same registry name rule as tool names.
- `ToolCatalog::build(registry, descriptors)` validates both
  directions: every descriptor names a **committed tool** (unknown →
  `UnknownTool`), and every committed tool has **exactly one**
  descriptor (undescribed → `UndescribedTool`, duplicate →
  `DuplicateTool`). Providers and hooks need no descriptors.
- Discovery is `catalog.iter()`: name, owning plugin, description,
  schema. Descriptors are host config in v0; manifest-carried schemas
  are future work, not claimed.

## Schema validation (before policy)

`check` validates arguments **before** consulting policy, so a
malformed call is rejected as malformed — never approved, never
asked, never dispatched:

- Args must parse as a top-level JSON object (dependency-free,
  bounded reader; depth cap 32 inherited).
- Required fields present with matching kinds; optional fields, when
  present, match; **unknown fields rejected** (strict: catches agent
  hallucinations at the gate, documented as v0 strictness).
- Kinds: string/integer (`^-?\d+$`)/number/boolean; null and arrays
  never satisfy a typed field. Reason strings are bounded (first
  offending field wins).
- Validation needs booleans and null distinct from arrays, so the
  JSON reader refines literals into `Bool(bool)`/`Null` (arrays stay
  `Ignored`); framing matches are non-exhaustive and unaffected.

## Policy: allow/ask/deny

`ApprovalPolicy { default, per_tool }`: each tool resolves to one
rule, `Deny` > `Ask` > `Allow` by explicitness (per-tool beats
default). The gate (`ApprovalGate`) resolves a schema-valid call:

- `Allow` → grant (`AllowedByPolicy`).
- `Ask` → session already approved → grant (`AllowedBySession`);
  else consult the approver hook: approve → remember for the session
  and grant (`AllowedByAsk`); refuse → deny (`DeniedByAsk`); hook
  error → deny fail-closed (`DeniedHookFailed`, reason carried).
- `Deny` → deny (`DeniedByPolicy`); the approver is never consulted.
- Headless gate (no approver installed): any `Ask` denies loudly
  (`DeniedHeadless`). Ask without a decider is not silent approval.
- Unknown tools and schema failures deny before policy
  (`UnknownTool`, `SchemaRejected`).

## Session scope and audit

- The gate instance **is** the session scope: approvals live in the
  gate, die with it. A new session builds a new gate; approvals never
  cross sessions. Deny needs no memory (policy answers every time).
- Every `check` appends one `ApprovalRecord { seq, tool, plugin,
  decision, detail }` with dense `seq` from 1. The log is the audit
  trail: the owner drains it into the session journal (EVE-19 loop);
  the gate itself persists nothing.
- `Approver::decide` receives tool, owning plugin, and the
  schema-validated args bytes. It answers approve/refuse/fail; it
  cannot grant beyond one tool, and `Deny`-ruled tools never reach it.

## Bounds

Descriptors: bounded counts and byte caps above; args bounded by the
1 MiB wire cap upstream. The log grows one small record per check —
session-bounded by construction (gates die with sessions). No sleeps,
no I/O, no threads: the gate is pure decision logic over caller-held
data.
