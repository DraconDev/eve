# Audit findings

## Ledger policy (append-only with recorded amendments)

Entries are appended, never removed. Three amendment forms are permitted, and
each is visible in `git log` on this file:

1. **Disposition** — an entry keeps its `- [ ]` box until a real fix commit
   exists, then becomes `- [x] ... — fixed in <hash>`. The description, the
   cited `path:line`, and the entry's position are unchanged.
2. **Attribution correction** — a disposition's cited hash is corrected to the
   commit that actually changed the cited file. `scripts/check-ledger-attribution.sh`
   enforces that every checked FIX entry's cited commit touched a cited file.
3. **Scope reclassification** — authorized by the recorded 2026-09-25 user
   answer "Retire TUI now (Recommended)". TUI-only entries became obsolete-surface
   DECIDED dispositions, and the two pre-decision TUI interaction repairs were
   reworded to say so explicitly. This changed wording, never substance: each
   affected entry still names the same defect, files, and implementing commit.

Verified against the original 31 entries (commit `d70943c7`): 29 survive with
only form 1 applied. The remaining 2 are the reworded TUI interaction entries,
which name the same defect, the same `path:line` values, and the same
implementing commit `67af6441` as their originals; only the tense and the
historical qualifier changed. They are listed as the authorized exception in
`scripts/check-ledger-attribution.sh`, so any OTHER removal fails the gate.

- [x] FIX: HIGH: source manifests can self-assert build approval and ran state, bypassing the explicit build gate (crates/eve-install/src/lib.rs:535-555) — fixed in 3101bee
- [x] FIX: HIGH: installer lifecycle mutations bypass the lock and reuse a fixed truncating temp path, allowing races and symlink redirection (crates/eve-install/src/lib.rs:710-723,917-954,1659-1771) — fixed in 3101bee
- [x] FIX: HIGH: WASM instantiation grants effectively unbounded fuel before cancellable calls, allowing start-section CPU hangs (crates/eve-plugin-wasm/src/lib.rs:272-301) — fixed in 1be15c9
- [x] FIX: MEDIUM: filesystem root scoping separates canonical validation from access, leaving a path-component TOCTOU escape (crates/eve-fs/src/lib.rs:283-330) — fixed in 299fd94f (capability-root openat2 scoping; the only change in f5fd0e9 is the design doc, despite its commit subject)
- [x] FIX: MEDIUM: timed-out skills kill only the direct child and can leave ambient-authority descendants running (crates/eve-skills/src/script.rs:220-235) — fixed in 2c8c6f0a
- [x] FIX: MEDIUM: removing a plugin leaves a retained upgrade backup that open/recovery can resurrect (crates/eve-install/src/lib.rs:1754-1771) — fixed in 3101bee
- [x] FIX: LOW: the Rust SDK accepts malformed v0 request shapes instead of enforcing the canonical wire contract (crates/eve-plugin-sdk/src/lib.rs:138-205) — fixed in 07b1216
- [x] FIX: BLOCKER: release packaging stamps every native and WASM artifact as validated without target validation evidence (dist/package.sh:45-73) — fixed in eb25465
- [x] FIX: BLOCKER: release, smoke, and soak helpers are not consistently cwd-safe, offline, or profile-correct (dist/package.sh:23-31,dist/smoke.sh:55-57,dist/soak-8h.sh:9-15) — fixed in eb25465
- [x] FIX: P1: nested WASM and starter builds omit --locked, allowing lockfile drift (crates/eve-plugin-wasm/build.rs:22-32,templates/plugin-rust/test.sh:16) — fixed in 67af6441
- [x] FIX: P1: three crates define local lints without inheriting workspace lints (crates/eve-bash/Cargo.toml:7-10,crates/eve-mcp/Cargo.toml:8-12,crates/eve-wasm-guest-fixture/Cargo.toml:13-18) — fixed in 67af6441 (each manifest switches to `[lints] workspace = true`; be7a621 additionally restores the fixture manifest)
- [x] FIX: P1: eight crate manifests omit rust-version metadata despite the 1.95 policy (crates/eve-conformance/Cargo.toml:1-9,crates/eve-plugin-wasm/Cargo.toml:1-20) — fixed in 67af6441
- [x] FIX: P1: starter test wrappers reject their documented relative defaults (templates/plugin-rust/test.sh:11-15,templates/plugin-typescript/test.sh:11-15) — fixed in 265263e4
- [x] FIX: P2: generated site and alpha-readiness evidence is stale relative to current docs and notices (dist/site.sh:15-22,docs/release/alpha-readiness.md:24,67-68) — fixed in eb25465 (site generation) and 67af6441 (alpha-readiness evidence)
- [x] FIX: P2: macOS operator prerequisites omit GNU tools required by release helpers (dist/package.sh:19,21,56,78,dist/smoke.sh:20,47-50,dist/runners/OPERATORS.md:21-25) — fixed in eb25465
- [x] FIX: P1: fullscreen TUI discarded mouse-wheel events instead of forwarding them to ChatView; this pre-decision TUI interaction was repaired in 67af6441 before the user selected TUI retirement (crates/eve-cli/src/main.rs:1587-1592,crates/eve-tui/src/term.rs:52-56,crates/eve-tui/src/chat.rs:712-720) — historical pre-decision repair in 67af6441 (routes the read event through `handle_event`); the term.rs wheel-mapping context is unchanged context, not a fix site; obsolete-surface as of the authorized TUI retirement, not a current supported-surface obligation
- [x] FIX: P1: Esc exits the session while an approval is pending instead of reaching approval handling (crates/eve-cli/src/main.rs:1593-1596,crates/eve-cli/src/session.rs:1509-1512) — fixed in 67af6441
- [x] FIX: P1: rejected mentions and slash commands are journaled despite documented nothing-journaled behavior (crates/eve-cli/src/session.rs:1566-1580,1933-1965) — fixed in 67af6441
- [x] FIX: P1: frontend event-kind contract omits the implemented usage kind (crates/eve-frontend/src/lib.rs:160-182,docs/design/frontend-host-v0.md:51-55) — fixed in 67af6441 (the `usage` kind in the frontend event-kind contract); documented in 6e8ab11
- [x] FIX: P1: provider conformance accepts any successful cancel acknowledgement without checking cancelled=true (crates/eve-conformance/src/lib.rs:858-860) — fixed in 67af6441 (cancel acknowledgements are matched against the exact `{"cancelled":true}` body)
- [x] FIX: P1: provider conformance event validation is substring-based and accepts malformed or duplicate JSON (crates/eve-conformance/src/lib.rs:904-928) — fixed in 67af6441
- [x] FIX: P2: unknown-method conformance accepts any -32601 error without checking unknown_method (crates/eve-conformance/src/lib.rs:385-403) — fixed in 67af6441
- [x] FIX: P2: TUI letter navigation prevented typing prompts beginning with k, j, g, or G; this pre-decision TUI interaction was repaired in 67af6441 before the user selected TUI retirement (crates/eve-tui/src/chat.rs:693-709,crates/eve-cli/src/session.rs:1529-1538) — historical pre-decision repair in 67af6441 (removes the bare k/j/g/G scroll bindings from `ChatView::handle_event`); obsolete-surface as of the authorized TUI retirement, not a current supported-surface obligation
- [x] FIX: P2: community guide gate checks token presence rather than the claimed quoted contract (crates/eve-community/tests/guide.rs:37-125) — fixed in 67af6441
- [x] FIX: P2: roadmap status contradicts itself about EVE-52 being both done and active (docs/roadmap.md:9-14,43-48) — fixed in 67af6441
- [x] FIX: HIGH: session-state publication uses a fixed fs::write temp path without O_EXCL or durability syncs (crates/eve-core/src/session_state.rs:293-306) — fixed in 03f096f
- [x] FIX: HIGH: supervision call deadline starts after a potentially blocking request write, and partial non-BrokenPipe writes leave child framing poisoned (crates/eve-supervise/src/lib.rs:570-598) — fixed in cb199d0
- [x] FIX: MEDIUM: LoopConfig max_turns=0 still admits provider work instead of enforcing zero turns (crates/eve-loop/src/lib.rs:254-266,401-433,549-635) — fixed in 3f8e02c
- [x] FIX: MEDIUM: compaction coverage accepts forgeable custom payloads without loop-plugin provenance (crates/eve-loop/src/lib.rs:435-453,945-990,1049-1065) — fixed in 3f8e02c
- [x] FIX: MEDIUM: advertised read-only replay opens journals writable and performs syncs (crates/eve-core/src/segments.rs:263-318,crates/eve-core/src/journal.rs:759-823) — fixed in c368cd0
- [x] FIX: MEDIUM: snapshot publication can report failure after replacing the prior snapshot (crates/eve-core/src/snapshots.rs:263-334,crates/eve-core/src/quota.rs:127-144) — fixed in 8b96485
- [x] FIX: P1: parallel M2 gate tests can inherit an Installer flock descriptor across a fixture-MCP fork, causing intermittent install Locked failures in the workspace test gate (crates/eve-m0/tests/m2_gate.rs:45-102) — fixed in 0ecbcb63
- [x] FIX: P1: the default 120-second per-gate deadline is below the bounded full-workspace suite's observed runtime under load, so verify.sh can fail with status=124 while tests are still progressing (scripts/verify.sh:5,docs/development.md:39) — fixed in c43519b
- [x] FIX: HIGH: restore can leave the live session attached to its temporary park loop when reopening the restored journal fails (crates/eve-cli/src/session.rs:832-870,2952-3030) — fixed in d06defc
- [x] FIX: HIGH: unknown durable approval state maps to allow instead of failing closed (crates/eve-cli/src/session.rs:1488-1500) — fixed in 6c20b1f
- [x] FIX: HIGH: local plugin checksum verification is separated from activation, allowing a verified entrypoint to be replaced before spawn (crates/eve-install/src/lib.rs:894-990,crates/eve-cli/src/loadout.rs:568-750) — fixed in feff6c8
- [x] FIX: HIGH: parent-directory symlinks can escape the installed plugin root during runtime file verification (crates/eve-install/src/lib.rs:819-855,946-989) — fixed in feff6c8
- [x] FIX: MEDIUM: package target triples are interpolated into output paths without component validation (crates/eve-cli/src/plugin.rs:535-593) — fixed in 23d4727d (rejects empty, dot, over-long, and non-component target triples before interpolation)
- [x] FIX: MEDIUM: the CLI and installer expose remote git installation despite the offline no-network distribution contract (crates/eve-cli/src/main.rs:24-31,crates/eve-install/src/lib.rs:1107-1190,docs/design/plugin-install-v0.md:1-80) — fixed in d8ba79d
- [x] FIX: LOW: generated command help omits implemented plugin package, update, and remove actions (crates/eve-cli/src/command_registry.rs:569-580,crates/eve-cli/src/main.rs:24-41) — fixed in 23d4727d (generated help lists the package/update/remove actions); extended in e9a761e
- [x] DECIDED: terminal setup and later process-exit paths could strand raw or alternate-screen state because teardown was not guaranteed; the user selected TUI retirement, so this TUI-only finding is an obsolete-surface disposition rather than a code fix (crates/eve-tui/src/term.rs:30-72,crates/eve-cli/src/main.rs:1708-1796)
- [x] DECIDED: untrusted model, plugin, and custom-event bytes reached terminal rendering without control-character sanitization; the user selected TUI retirement, so this TUI-only finding is an obsolete-surface disposition rather than a code fix (crates/eve-tui/src/chat.rs:151-169,1063-1147)
- [x] DECIDED: synchronous provider streaming monopolized the retired TUI event reader; the user selected TUI retirement, so this TUI-only finding is an obsolete-surface disposition rather than a code fix (crates/eve-cli/src/main.rs:1774-1796,crates/eve-cli/src/session.rs:1976-2018)
- [x] DECIDED: Ctrl-C could be swallowed while the TUI command palette owned the keyboard; this TUI-only finding is an obsolete-surface disposition after the user selected TUI retirement, not a current code fix (crates/eve-cli/src/session.rs:1855-1874,crates/eve-tui/src/chat.rs:573-588)
- [x] DECIDED: TUI palette selection could move below the clipped viewport and dispatch an unseen command; this TUI-only finding is an obsolete-surface disposition after the user selected TUI retirement, not a current code fix (crates/eve-tui/src/chat.rs:1295-1310,1365-1423)
- [x] DECIDED: the retired TUI call-settled projection reported done and discarded failed outcome evidence; the user selected TUI retirement, so this TUI-only finding is an obsolete-surface disposition rather than a code fix (crates/eve-tui/src/chat.rs:1063-1081,crates/eve-frontend/src/headless.rs:27-44)
- [x] FIX: MEDIUM: frontend catch-up drops recovery-gap notices instead of projecting them (crates/eve-frontend/src/lib.rs:341-364,crates/eve-frontend/src/headless.rs:91-97) — fixed in 3c6f48d (catch-up collects the notices into the report; `headless.rs:91-97` is unchanged forwarding context, not a fix site)
- [x] FIX: MEDIUM: resumed replay repeats recovery notices on every page because synthesized sequence zero ignores the page cursor (crates/eve-frontend/src/lib.rs:290-336) — fixed in 3c6f48d
- [x] DECIDED: declarative UI contribution projection was not integrated into the retired production TUI; the user selected TUI retirement, so this TUI-only finding is an obsolete-surface disposition rather than a code fix (crates/eve-frontend/src/contrib.rs:438-460,docs/design/ui-contrib-v0.md:70-92)
- [x] DECIDED: transcript windowing materialized every row of an unbounded individual line in the retired TUI; the user selected TUI retirement, so this TUI-only finding is an obsolete-surface disposition rather than a code fix (crates/eve-tui/src/chat.rs:1166-1203,1371-1431)
- [x] FIX: HIGH: a crash-left session-state scratch filename is rejected as foreign by quota scanning and blocks later session opens (crates/eve-core/src/session_state.rs:299-330,crates/eve-core/src/quota.rs:60-89) — fixed in 03f096f (collision-safe scratch publication) and d78f354 (quota classifies the leftover as recoverable)
- [x] FIX: HIGH: resync advances its consumed cursor across an unresolved live gap, making dropped durable records unrecoverable (crates/eve-core/src/resync.rs:125-158) — fixed in d78f354
- [x] FIX: HIGH: relaxed segment high-water reports flushed-only records as durable (crates/eve-core/src/segments.rs:364-450,981-1030) — fixed in f9acec6
- [x] FIX: MEDIUM: snapshot quota settlement double-charges replacements and subtracts costs for failed supersedes (crates/eve-core/src/snapshots.rs:263-343,crates/eve-core/src/quota.rs:190-205) — fixed in 8bb0daff (settlement accounting) and d78f354 (quota no longer subtracts for failed supersedes)
- [x] FIX: MEDIUM: AgentLoop discards recovery notices returned while repairing a torn segment (crates/eve-loop/src/lib.rs:383-420) — fixed in 3c6f48d
- [x] FIX: HIGH: the plugin-loadout plan claims project trust covers repo-local skills, templates, and plugins before that gate ships (docs/design/plugin-loadout-v0.md:24-29,101-108,docs/roadmap.md:147-151) — fixed in a6e5594
- [x] FIX: HIGH: the roadmap makes an unqualified sandboxing claim that contradicts the shipped ambient-authority boundary (docs/roadmap.md:50-58,30-34,169-172) — fixed in a6e5594
- [x] FIX: MEDIUM: the public plugin guide presents the future WASM authoring tier as currently available (docs/community/plugin-guide.md:258-268,docs/roadmap.md:144-146) — fixed in a6e5594
- [x] FIX: MEDIUM: the community guide gate derives documented wire frames, numeric limits, error taxonomy, runner bounds, and the local plugin command family from production contracts (docs/community/plugin-guide.md:3-6,crates/eve-community/tests/guide.rs:36-233) — fixed in 6bf96da and completed in 6bf96da/5471752-era current gate
- [x] FIX: MEDIUM: documented build approval has no public CLI action (docs/community/plugin-guide.md:105-114,crates/eve-cli/src/main.rs:28-40,crates/eve-install/src/lib.rs:2022-2023) — fixed in e9a761e (adds the public `eve plugin approve-build` action and usage help; `eve-install/src/lib.rs:2022-2023` and the guide section are the pre-existing approval API and its documentation, not fix sites)
- [x] FIX: MEDIUM: the mandatory production unwrap policy is not enabled by the standard workspace clippy gate (Cargo.toml:46-48,tests/fixtures/quality/clippy.rs:1-3,scripts/test-gates.sh:33-39) — fixed in 2d541f7 (enables workspace `clippy::unwrap_used = "deny"` and adds `clippy.toml`; `tests/fixtures/quality/clippy.rs` and the `scripts/test-gates.sh` clippy case are pre-existing standing proof, not fix sites)
- [x] DECIDED: retire the TUI as a supported surface; make CLI plus a local web workbench primary, with a headless daemon/event-log seam and DeepSeek Harness as conceptual reference (2026-09-25; user selected “Retire TUI now (Recommended)”; follow-up work queued; active task-plan entries 4 and 5 were drafted before this decision, so under it entry 4 is this retirement-disposition record and entry 5 covers the supported web/headless surface only — no TUI remediation remains claimed or outstanding)
- [x] DECIDED: the goal plan's entries 4 and 5 keep pre-decision TUI-remediation wording because the goal toolkit freezes a live task list and regenerates the goal file from in-memory state on every write, so no edit to that wording persists (2026-09-25; verified by a state write that overwrote a manual correction; the authoritative wording is this entry and the TUI-retirement DECIDED entry above; the frozen titles are historical pre-decision plan text and assert no outstanding TUI remediation)
- [x] FIX: HIGH: the restore rollback fallback can still leave the live loop and configured session root inconsistent if materializing the fresh recovery root also fails (crates/eve-cli/src/session.rs:3070-3135) — fixed in 1c449fc
- [x] FIX: MEDIUM: current-facing architecture, implementation, and frontend documents still present the retired TUI as an active default or gate despite the supported-surface decision (README.md:3-28,docs/design/eve-architecture.md:7-30,docs/design/implementation-plan.md:13-18,docs/design/implementation-backlog.md:55-60,docs/design/pi-coding-harness-v0.md:25-59,docs/design/m0-gate-v0.md:17,docs/design/m1-gate-v0.md:68,docs/design/m2-gate-v0.md:8-33) — fixed in 1c449fc
- [x] FIX: HIGH: the web adapter cached the constructor session root, so a restore fallback could make web replay read a different journal than the live ChatSession (crates/eve-cli/src/web.rs:14-27,100-128,crates/eve-cli/src/session.rs:3150-3182) — fixed in 0928320; direct web fallback regression added in 5471752
- [x] FIX: P1: the exec test fixture named session roots from the nanosecond clock alone, so two parallel tests can share one root and contend for a single session kernel lock (crates/eve-cli/tests/exec.rs:9-22) — fixed in ffa779f5; uniqueness pinned by exec_roots_are_unique_per_test
