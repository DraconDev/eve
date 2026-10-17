# Plugin platform + default loadout (direction plan)

## Goal

Lock in Eve's product direction as a Rust-based coding harness in the
lineage of Pi, DeepSeek Harness (`dsh`), and `omp`: a tiny trusted core,
an everything-is-a-plugin architecture over the existing subprocess ABI,
first-class **cargo plugins** for explicit-source distribution,
Pi-leaning **YOLO by default** safety with opt-in gates, and an
`omp`-style **default loadout** that works out of the box yet stays
composable underneath.

## Success Criteria

- A plugin author can go from zero to a working, conformance-passing
  plugin in under 30 minutes using only `eve plugin new`, `eve plugin
  dev`, and an SDK that hides the wire protocol.
- Installing a plugin is one command (`eve plugin add <source>`) with
  checksum verification and atomic rollback; no step requires hand-editing
  manifests or restarting the host by hand.
- A fresh `eve` install ships a named default loadout (core + fs,
  bash, git, provider, skills) that passes the existing
  M2-equivalent mocked workflows with zero configuration. Optional
  local plugins are discoverable but remain off until the operator
  explicitly enables and allowlists them.
- Safety posture is explicit and documented: default-permissive tool
  execution, a project-trust gate for repo-local resources, an intact
  approval seam for opt-in gates, and loud container guidance. No surface
  claims sandboxing it does not provide.
- Every new contract ships with conformance coverage and passes the
  existing gates (`scripts/verify.sh`, `scripts/test-gates.sh`).

## Context And Current Facts

- Eve already owns the hard pieces: JSON-RPC 2.0 subprocess plugin
  protocol v0 (`docs/design/plugin-protocol-v0.md`,
  `crates/eve-plugin-api`), a conformance runner (`eve-conformance`),
  install lifecycle with SHA-256 + atomic rollback (`eve-install`,
  `docs/design/plugin-install-v0.md`, `eve-plugin.json` manifests),
  skills v0 (`SKILL.md` frontmatter, `docs/design/skills-v0.md`),
  staged Rust/Python/TypeScript templates (`templates/`), WASM
  substrate with fuel/memory/allowlist caps (`eve-plugin-wasm`),
  approval policy (`eve-plugin-api/src/approval.rs`, EVE-18), and
  supervision with kill+reap (`eve-supervise`).
- Roadmap standing rule (`docs/roadmap.md`): "take aggressively from the
  best, reimplement cleanly" — ideas and UX patterns are fair game,
  verbatim code is not; new takes land as roadmap rows plus conformance
  tests. Backlog (`docs/design/implementation-backlog.md`) covers
  EVE-01–EVE-51 as a serial chain and forbids adding queue items there;
  new scope belongs in the roadmap (which already runs to EVE-76).
  Current authorization explicitly excludes publication, registries,
  remote execution, and hosted distribution.
- Pi (TypeScript, minimal core, 4 tools) runs YOLO with no permission
  popups by philosophy; its one shipped gate is project trust
  (`ask`/`always`/`never`) for repo-local resources, and extensions are
  in-process with the container as the whole security boundary.
- `dsh` (TypeScript/Cordis, MIT) is everything-is-a-plugin including the
  loop itself, composes via profiles/bundles/patches, and ships sandbox
  backend + approval policy as replaceable seams; its SAFETY.md states
  plainly that sandboxing/approvals do not guarantee isolation.
- `omp` (Pi fork, MIT, TS surface + ~80k lines Rust core) proves the
  loadout shape: batteries included (31 tools, LSP, DAP, kernels),
  same-API-as-builtins extensions, zero-migration discovery of rival
  config formats, and destructive-tool permission prompts even in a
  YOLO-flavored product.

## Constraints And Non-goals

- No hosted registry, no network distribution, no remote execution, no
  publication: consistent with current authorization boundaries. Cargo
  means packaging + explicit sources (path, git pin, crate file), not a
  new package index.
- No in-process plugin loading (`cdylib` or equivalent): the subprocess
  boundary is the supported execution boundary and the differentiator.
  The WASM substrate is experimental and is not yet an authoring tier.
- No verbatim code from Pi, `dsh`, or `omp`: reimplement behind Eve's
  contracts; `dsh`/`omp` are MIT; Eve's license is AGPL-3.0-only
  (decided, EVE-81: `Cargo.toml` declares `AGPL-3.0-only` and the
  tracked `LICENSE` is AGPL-3.0), and Pi's license was not verified
  — so no verbatim borrowing regardless.
- No weakening of existing gates: `verify.sh` (fmt/check/clippy/test/
  msrv/lints) and `test-gates.sh` must pass throughout; offline-first builds stay.
- Not in this plan: LSP/DAP tools (backlog item only), hosted
  multi-user/fleet execution, full driver replacement, recursive
  subagent runtime beyond EVE-37's design-only scope.

## Shipped slice note

Units 1–11 below are the program plan; their implementation status and
contracts are tracked in `docs/roadmap.md`. The command-first terminal
slice and local ABI-v0 activation bridge are canonical in
`docs/design/pi-command-platform-v0.md`: `default` and `coding` alias
the same six-member manifest, local manifests use the existing
catalog/supervisor/executor path, activation is transactional, and there
is no hot reload or hosted registry.

## Key Decisions

1. **Subprocess protocol stays the ABI; cargo is packaging.**
   A cargo plugin is a crate that compiles to a binary speaking
   protocol v0. Rejected: `cdylib` loading (ABI fragility, `unsafe`,
   crash coupling) and inventing a second wire format. The 1 MiB
   frames-over-stdio cost is unobservable next to LLM latency.
2. **YOLO by default, Pi-style, with three honest mechanisms.**
   Default-permissive tool execution; project trust currently gates
   foreign project docs, while repo-local skills, templates, and
   community plugins remain an explicit follow-up (EVE-83). The
   user allowlist separately controls installed local plugin startup;
   neither mechanism sandboxes a subprocess. Container/VM guidance is
   stated loudly in docs and startup copy.
   Rejected: default-deny (against the stated product leaning) and
   silent permissiveness (no documented boundary at all).
3. **Policy is a seam, `dsh`-style, never compiled out.**
   The EVE-18 approval machinery and supervision policy stay intact
   and replaceable so gates turn on via config without forking core.
   The minimal shippable gate is destructive-tool prompting (the one
   gate `omp` kept).
4. **One manifest shape across the supported authoring tiers.**
   Skill (markdown + scripts, minutes) → script plugin (SDK, no
   protocol code) → cargo plugin (compiled Rust). The WASM substrate
   is an experimental execution substrate; a public WASM authoring
   tier remains EVE-82. No authoring tier implies sandboxing.
   Rejected: separate manifest per tier (fragments the ecosystem).
5. **Loadout is a named bundle, not the core.**
   `eve-core` stays minimal; the default install composes versioned
   first-party plugins behind the same ABI third parties use
   ("nothing is reserved" among the subprocess members — fs, bash,
   git). The library members (core, provider, skills) are linked
   into the `eve` binary and are not replaceable through the
   protocol, per the community guide. Rejected: absorbing tools
   into the core for convenience.
6. **Zero-migration discovery is read-only.**
   Eve reads `AGENTS.md` and known rival config dirs natively but
   never writes or converts them (foreign files are interpreted
   conservatively, per the EVE-22 ledger lesson).

## Recommended Approach

Treat this as a distribution + developer-experience program on top of
the existing protocol, sequenced so each phase is usable alone:

1. Freeze and document protocol v0 as the stable ABI, with an SDK-first
   authoring story that hides framing, handshake, caps, and errors.
2. Build the `eve plugin` CLI (scaffold, dev-loop, trace, install,
   update, remove) and the declarative script-plugin tier on
   `eve-skills`, so convenience matches Pi/`dsh` minutes-to-working.
3. Define cargo-plugin packaging (`[package.metadata.eve]`, prebuilt
   bundles from `dist/package.sh`, checksum provenance) without any
   hosted index.
4. Ship the named default loadout with zero-migration discovery and
   the documented YOLO posture + minimal gates.
5. Take the audit backlog (missing `[lints]`, `eve-fs` atomic-write and
   unbounded-read hardening, credentials 0600-atomic creation, MSRV
   drift) as blocking correctness work inside the same program, since
   a plugin platform cannot launch on a soft core.

## Work Plan

Proposed as roadmap rows EVE-77+ (never backlog edits, per backlog
rules). Each unit is independently shippable and gated.

The staged template set is gated as a *set*, not as a list someone
remembers. Each named template is copied to a clean directory, built
offline, and run through the applicable conformance suite, and the
directories present on disk are asserted to be exactly the gated ones
(`every_template_directory_is_a_gated_template`). Without that last
check, adding a fourth template is not a failure: the new directory is
never copied, never built, and never conformance-checked, and the suite
stays green — the gate would cover whatever was written down rather than
whatever ships.

- **Unit 1 — ABI freeze + SDK core (Rust).**
  Surfaces: `crates/eve-plugin-api` (freeze v0, stability policy doc),
  new `crates/eve-plugin-sdk` (handler-trait SDK hiding the wire),
  `templates/plugin-rust` (rewrite onto the SDK).
  Reuse: `eve-conformance` good/broken fixtures as SDK tests.
- **Unit 2 — `eve plugin new/dev/trace`.**
  Surfaces: `crates/eve-cli` (new subcommands), `eve-conformance`
  (dev-loop reload + per-reload conformance), new protocol tracer.
  Scaffolding emits manifest + skeleton + conformance test.
- **Unit 3 — Declarative script-plugin tier.**
  Surfaces: `crates/eve-skills` (generic runner: manifest-declared
  tools + script per tool), shared manifest schema with Unit 1.
  Pi-skills-style authoring; no binary required.
- **Unit 4 — `eve plugin add/list/update/remove`.**
  Surfaces: `crates/eve-cli` over `crates/eve-install` (verified
  staging the installer already does), local-dir auto-discovery for
  dev, `eve-plugin.json` ↔ `[package.metadata.eve]` mapping.
- **Unit 5 — Cargo packaging + prebuilt bundles.**
  Surfaces: manifest convention doc, `dist/package.sh` extension to
  per-plugin bundles (lockfile hash, target triple, checksum
  manifest), install-from-crate-file path. No index, no resolution.
- **Unit 6 — Python + TypeScript SDKs.**
  Surfaces: `templates/plugin-python` (`eve_sdk.py` → real SDK),
  `templates/plugin-typescript` (same), both tested against
  `eve-conformance`. *A note on what "tested" means for these two:* the
  per-template `test.sh` scripts are run by no gate, so their coverage
  comes from the hermetic cross-template gate instead
  (`every_starter_sdk_declares_the_frozen_protocol_label`,
  `every_starter_sdk_compares_an_inbound_handshake_against_that_label`,
  `the_non_rust_templates_answer_the_frozen_handshake_method`, in
  `crates/eve-conformance/tests/templates.rs`) — those bind the frozen
  protocol facts, they do not execute the templates. Rust SDK first
  (Units 1–2 unblock authors).
- **Unit 7 — Default loadout bundle.**
  Surfaces: bundle definition (core + fs/bash/git/provider/skills,
  pinned versions — the web/headless projections were retired with
  the web surface before the bundle shipped, so the six-member
  bundle in `dist/loadout/default.json` is the shipped scope),
  clean-profile mocked workflows, bundle
  conformance test. Built-ins stay behind the public ABI.
- **Unit 8 — Zero-migration discovery (read-only).**
  Surfaces: `crates/eve-config` (native `AGENTS.md` + known-dirs
  readers), trust interaction with Unit 9 (foreign content is
  untrusted input until project-trust allows).
- **Unit 9 — Safety posture: YOLO + project trust + minimal gates.**
  Surfaces: default-permissive policy + intact approval seam
  (`eve-plugin-api/src/approval.rs`), project trust
  ask/always/never for repo-local resources, destructive-tool
  prompt flag, container guidance in docs and startup copy,
  `docs/design/config-secrets-v0.md` alignment.
- **Unit 10 — Audit hardening (blocking).**
  Surfaces: add `[lints] workspace = true` to the 5 crates missing
  it; `eve-fs` O_EXCL temp files + bounded reads; credentials
  0600-atomic creation; MSRV 1.95 unification (CI, `test-gates.sh`,
  8 manifests, docs); `clippy::unwrap_used` policy.
- **Unit 11 — Docs + ecosystem enablement.**
  Surfaces: plugin author guide, loadout + trust docs, roadmap rows,
  `docs/community/` updates, `AGENTS.md`-style contributor notes.

## Validation Plan

- Every unit: `bash scripts/verify.sh` (all five gates) and
  `bash scripts/test-gates.sh` pass; no new warnings.
- Units 1–3: new SDK/template plugins pass `eve-conformance`
  good fixtures and fail broken fixtures usefully; timed
  authoring walkthrough (zero → passing plugin) recorded.
- Unit 2: `eve plugin dev` restart-on-change + stderr streaming
  verified against a fixture plugin; `eve plugin trace` output
  checked byte-stable on a scripted session.
- Units 4–5: install/update/remove/rollback paths tested on
  temporary dirs with checksum-mismatch and concurrent-install
  fixtures (existing `eve-install` test style).
- Unit 7: clean-profile mocked coding/MCP/resume workflows pass
  with the loadout and no extra config (M2-exit style evidence).
- Unit 8: discovery fixtures prove rival configs load read-only
  and never execute, write, or convert.
- Unit 9: project-trust ask/always/never matrix tested;
  destructive-tool prompt on/off tested; docs reviewed for any
  sandboxing claim beyond what ships.
- Highest-risk validation: Unit 9's trust matrix plus Unit 7's
  clean-profile gate — a wrong default here is a silent security
  regression, so these get explicit negative fixtures, not just
  happy-path checks.

## Risks / Rollback

- **YOLO default regresses trust posture.** Mitigation: project-trust
  gate + destructive prompts ship in the same unit; docs state the
  container boundary; rollback is a config default flip, not a rebuild.
- **ABI freeze too early.** Mitigation: freeze covers v0 wire bytes
  only; SDKs absorb evolution; v0→v1 migration path (EVE-39) stays
  the escape hatch.
- **Scope creep into hosting.** Guardrail: any registry/index/upload
  work is out of scope and needs separate authorization per backlog
  rules; review each unit against the non-goals.
- **Convenience work dilutes core hardening.** Guardrail: Unit 10 is
  blocking and scheduled with (not after) the DX units.
- Rollback per unit: additive CLI/SDK/docs revert cleanly; bundle
  and policy defaults revert via config; no migrations touch the
  journal format.

## Open Questions

- None that block planning. Eve's license is decided (AGPL-3.0-only,
  EVE-81); the exact default-loadout tool list is recorded as a
  Unit 7/11 decision for the author, not a plan gap.

## Sources

- https://raw.githubusercontent.com/badlogic/pi-mono/main/packages/coding-agent/README.md
- https://raw.githubusercontent.com/deepseek-ai/deepseek-harness/master/README.md
- https://raw.githubusercontent.com/deepseek-ai/deepseek-harness/master/SAFETY.md
- https://raw.githubusercontent.com/deepseek-ai/deepseek-harness/master/docs/architecture.md
- https://raw.githubusercontent.com/can1357/oh-my-pi/main/README.md
