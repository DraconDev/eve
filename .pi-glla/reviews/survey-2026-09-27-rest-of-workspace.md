# Code Context

## Files Retrieved
1. `crates/eve-bash/src/lib.rs` (lines 1-90, 380-560, 555-600) - shell boundary; `run_command` saturation/timeout/status precedence
2. `crates/eve-install/src/lib.rs` (lines 600-760, 1600-1700, 1990-2020) - `copy_dir`, `build_cargo`, `approve_build` (the fail-open consumer of eve-bash)
3. `crates/eve-supervise/src/lib.rs` (lines 1-40, 500-760, 830-930) - `start_child`, `RunningChild::kill_and_reap`, `call` deadline
4. `crates/eve-mcp/src/stdio.rs` (lines 40-120, 180-320, 316-445) - `StdioConn::spawn`, `read_loop`, `Incoming` channel
5. `crates/eve-git/src/lib.rs` (lines 1-120, 280-400, 400-500) - `run_git` timeout path, `render_status`
6. `scripts/verify.sh` (all), `docs/development.md` (1-128), `.github/workflows/quality.yml` (1-40) - gate deadline arithmetic
7. `crates/eve-core/src/{journal,writer,quota,lock,segments,session_state,snapshots,resync}.rs` - durable ordering, ledger, kernel lock
8. `crates/eve-config/src/{credentials,trust,lib,discover}.rs` - 0600/O_EXCL stores, permission gate, layer merge
9. `crates/eve-plugin-wasm/src/lib.rs` (1-520) - fuel/epoch/memory caps
10. `crates/eve-skills/src/script.rs` (150-280), `crates/eve-fs/src/lib.rs` (270-450, 540-625), `crates/eve-hooks/src/lib.rs` (300-470) - remaining subprocess/root-scoping boundaries

## Key Code

`eve-bash` saturation wins over exit status (crates/eve-bash/src/lib.rs:470-500):

```rust
if guard.saturated {
    let mut capped = guard.out.clone();
    capped.extend_from_slice(
        format!("\n[eve-bash: output truncated at {MAX_OUTPUT_BYTES} bytes]\n").as_bytes(),
    );
    return Ok(capped);   // exit status never consulted
}
if status.success() { return Ok(guard.out.clone()); }
```

Its only production consumer that gates plugin lifecycle, `crates/eve-install/src/lib.rs:1999`:

```rust
let output = run_command(&build.script, BUILD_TIMEOUT, Some(&self.dir.join(name)), &cancel)
    .map_err(|e| InstallError::BuildFailed { .. })?;
// ...
spec.approved = true;
spec.ran = true;
```

`eve-supervise` spawn (crates/eve-supervise/src/lib.rs:845-850) and kill (420-424):

```rust
let mut child = Command::new(program)
    .args(args)
    .stdin(Stdio::piped()) ... .spawn()
fn kill_and_reap(proc_: &Arc<Mutex<Child>>) -> Option<i32> {
    let mut child = lock(proc_);
    let _ = child.kill();
    child.wait().ok().and_then(|s| s.code())
}
```

`eve-mcp` reader queue (crates/eve-mcp/src/stdio.rs:86-87, 391, 435): `mpsc::channel()` (unbounded) is drained only inside `call()` (line 212).

`scripts/verify.sh:8` + `scripts/verify.sh:44-51`: default `600`s per gate, five gates; docs and CI wrap the whole run in `timeout --kill-after=5s 660s`.

## Architecture
`eve-bash` (sh -c), `eve-mcp` (stdio/HTTP), `eve-skills` (script run), `eve-supervise` (generic subprocess plugins), and `eve-install` (`build_cargo` -> cargo, `approve_build` -> eve-bash) are the five process boundaries in scope. `eve-core` owns durability (journal framing, segment rollover, quota ledger, kernel session lock, snapshot publication); `eve-loop` sits on top of `eve-core` and owns turn/compaction/admission accounting; `eve-config` owns the 0600 secret/trust stores and the user-layer allowlist gate; `eve-plugin-wasm` is the fuel/epoch/memory-capped guest. `eve-fs`, `eve-git`, `eve-hooks`, `eve-commands`, `eve-tasks`, `eve-subagents`, `eve-observe`, `eve-soak`, `eve-fleet`, `eve-share`, `eve-templates` were passed for boundary/limit review.

### [HIGH] [FIX] Saturated build script exits non-zero but is recorded approved+ran, so `enable` unblocks a plugin whose build failed
- Location: crates/eve-bash/src/lib.rs:470-500, crates/eve-install/src/lib.rs:1997-2019
- Evidence:
```rust
// eve-bash: saturation is checked before the exit status
if guard.saturated { let mut capped = guard.out.clone(); /* ... */ return Ok(capped); }
if status.success() { return Ok(guard.out.clone()); }
let code = status.code().unwrap_or(-1);
```
```rust
// eve-install/src/lib.rs:1999
let output = run_command(&build.script, BUILD_TIMEOUT, Some(&self.dir.join(name)), &cancel)
    .map_err(|e| InstallError::BuildFailed { .. })?;
if let Some(spec) = updated.build.as_mut() { spec.approved = true; spec.ran = true; }
```
- Why it matters: any approved build script that writes more than 49152 bytes to stdout/stderr *and* exits non-zero (a compiler/linker failure is exactly that shape) is SIGKILLed by the saturation path, `run_command` returns `Ok`, and `approve_build` persists `approved=true, ran=true`. `enable()` (lib.rs:2039-2045) then only checks those two flags, so the plugin is enableable with a missing or stale binary. `Ok` also means the truncated output is the only evidence, so the failure is invisible to the operator.
- Suggested change: have `run_command` report the exit status alongside saturation (or return `Err` when saturated *and* the status is non-zero), and have `approve_build` verify the status before writing approval state.

### [MEDIUM] [FIX] Supervised plugin children are never placed in their own process group, so kill/timeout leaves ambient-authority descendants running
- Location: crates/eve-supervise/src/lib.rs:845-850 (spawn), crates/eve-supervise/src/lib.rs:403-424 (`reap`/`kill_and_reap`), crates/eve-supervise/src/cancel.rs:370-380
- Evidence:
```rust
let mut child = Command::new(program)
    .args(args)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
```
  `grep -n 'process_group|CommandExt' crates/eve-supervise/src/*.rs` returns 0 matches, and `kill_and_reap` calls `Child::kill` (direct child only). `eve-bash/src/lib.rs:449-452`, `eve-mcp/src/stdio.rs:69-72` and `eve-skills/src/script.rs:203-211` all do call `process_group(0)` — eve-supervise is the only boundary that does not.
- Why it matters: a plugin that forks (or a helper it spawns) survives `call` timeout, `shutdown_plugin`, `shutdown_all`, and `Drop`, still holding the user's uid, environment, and file descriptors — exactly the leak the architecture doc claims is closed ("supervised process groups with descendant-aware kill, hard kill on session end", `docs/design/eve-architecture.md:88`; "SIGKILL descendant-aware process group", `docs/design/implementation-plan.md:17`), and the ledger already fixed this same class in eve-skills (`2c8c6f0a`).
- Suggested change: call `cmd.process_group(0)` under `#[cfg(unix)]` in `start_child` and kill via `killpg`, or record in the doc that only eve-bash/eve-mcp/eve-skills are descendant-aware.

### [MEDIUM] [FIX] The MCP stdio reader feeds an unbounded channel that is drained only inside `call`, so a chatty server can grow host memory without limit
- Location: crates/eve-mcp/src/stdio.rs:86-87, crates/eve-mcp/src/stdio.rs:391, crates/eve-mcp/src/stdio.rs:415-441, crates/eve-mcp/src/stdio.rs:212
- Evidence:
```rust
let (sender, incoming) = mpsc::channel();   // unbounded; only recv is inside call()
std::thread::spawn(move || read_loop(stdout, sender));
...
let _ = sender.send(Incoming::Message { id_json, result, error });   // no cap
```
  `MAX_NOTICES_PER_OP` (lib.rs:40) caps only `Incoming::Notice`; `Message` and `Request` sends are uncapped and the sole consumer is `self.incoming.recv_timeout(remaining)` inside `call`.
- Why it matters: between calls (or while the host is doing anything else) a server that emits responses/requests as fast as it can writes never blocks, so the queue grows unbounded — the same unbounded-queue counterexample the architecture doc rejects ("zerostack's uncapped event queues", `docs/design/eve-architecture.md:89`). `eve-supervise` does the opposite with `mpsc::sync_channel(PUMP_CHANNEL_BOUND)` and the comment "a chatty child blocks on its own full stdout pipe, never on host memory".
- Suggested change: use `mpsc::sync_channel(PUMP_CHANNEL_BOUND)` and count-drop past the cap (mirroring the notice path), or document that the queue is bounded only while a call is in flight.

### [MEDIUM] [FIX] The documented/CI outer deadline (660s) is smaller than the sum of the five per-gate budgets (5x600s), so a legitimately slow full run is SIGKILLed and misreported
- Location: docs/development.md:32-33, .github/workflows/quality.yml:24-26, scripts/verify.sh:8, scripts/verify.sh:44-51
- Evidence:
```sh
# docs/development.md:32 and .github/workflows/quality.yml:24
timeout --kill-after=5s 660s bash scripts/verify.sh
# scripts/verify.sh:8
seconds=${EVE_GATE_TIMEOUT_SECONDS:-600}
# scripts/verify.sh:50-52 — five gates, each `timeout --kill-after=5s ${seconds}s`
for name in fmt check clippy test msrv; do gate "$name"; done
```
- Why it matters: the per-gate default was raised from 120s to 600s in `c43519b` ("the default 120-second per-gate deadline is below the bounded full-workspace suite's observed runtime"), but the outer envelope in both the documented reproduce command and the CI step stayed at 660s. Worst case the outer `timeout` fires mid-`test` and exits 137, which `docs/development.md:69-70` attributes to forced-kill escalation, not to a passing run — the exact "124/137 while tests are still progressing" class that fix was meant to close. The same 660s wraps `test-gates.sh`.
- Suggested change: raise the outer bound to cover five gates (e.g. `timeout --kill-after=5s 3300s`) in `docs/development.md` and `.github/workflows/quality.yml`, and note the relationship in the prose that already explains `EVE_GATE_TIMEOUT_SECONDS`.

### [MEDIUM] [FIX] `eve-git`'s timeout path blocks on unbounded `recv()` and `join()`, so the call deadline can be defeated by a descendant holding the pipes
- Location: crates/eve-git/src/lib.rs:308-311, crates/eve-git/src/lib.rs:388-397
- Evidence:
```rust
Err(_) => {
    let _ = child.lock().expect("kill lock").kill();
    // Kill is prompt for these verbs (no descendants, no
    // ignore path), so this recv is bounded by process death.
    let _ = status_rx.recv();          // unbounded
    let _ = out_handle.join();         // unbounded; pipe stays open while any writer does
    let _ = err_handle.join();
    Err(err(-32021, "timeout: git child killed"))
}
```
- Why it matters: the "no descendants" premise is not guaranteed — `git` runs configured helpers (`core.fsmonitor` for `status`, `diff.external`/textconv for `diff`) that inherit stdout. If one of them survives the direct-child kill, both the unbounded `recv` and the `join` block past the deadline, turning a bounded call into a hang. `eve-bash` (lib.rs:505-512) deliberately bounds the same post-kill reap with `recv_timeout(timeout.max(5s))`; eve-git is the one boundary that did not get that treatment.
- Suggested change: bound the reap (`status_rx.recv_timeout(...)`) and treat a still-open pipe as the timeout result, as eve-bash does.

### [LOW] [FIX] `docs/development.md` says the MSRV gate runs "on the pinned toolchain", but `verify.sh` runs it on the MSRV toolchain
- Location: docs/development.md:79-81, scripts/verify.sh:44
- Evidence:
```
- MSRV floor is 1.95 (`rust-version.workspace`), checked by the
  `verify.sh` msrv gate on the pinned toolchain: no post-1.95 language
```
```sh
msrv) msrv_toolchain="$(sed -n 's/^rust-version *= *"\([^"]*\)"/\1/p' Cargo.toml | head -1)"; run msrv cargo +"$msrv_toolchain" check --workspace --locked --offline ;;
```
- Why it matters: the pinned toolchain is 1.97.1 (`rust-toolchain.toml:4`); the gate actually selects 1.95, which is the useful property. The prose inverts it, so a reader can believe the MSRV floor is not independently enforced.
- Suggested change: reword to "on the `rust-version` MSRV toolchain (1.95), separately from the 1.97.1 pin".

## Start Here
`crates/eve-bash/src/lib.rs:470-500` — the saturation-returns-`Ok` precedence is the root of the only HIGH finding; `crates/eve-install/src/lib.rs:1997-2019` is its one gating consumer. Read both before touching anything else.

## BLOCKERS
(none). Not inspected for lack of time: `eve-mcp/src/http.rs` beyond the already-fixed URL parser, `eve-frontend`/`eve-web`/`eve-cli` (out of scope), and the test bodies of `eve-core/tests/*` (read only `src/`; no test-gap claims are made from unexecuted suites). `docs/community/plugin-guide.md` was read only for sandbox/authority wording — no edits proposed, so its `eve-community` gate pin is untouched.

```acceptance-report
{
  "criteriaSatisfied": [
    {
      "id": "criterion-1",
      "status": "satisfied",
      "evidence": "Six findings returned with exact path:line, quoted evidence, concrete failure mode, and one-sentence fix; residual risks listed below."
    }
  ],
  "changedFiles": [],
  "testsAddedOrUpdated": [],
  "commandsRun": [
    {
      "command": "static read/grep only (no cargo build/test/clippy, per instructions)",
      "result": "not-run",
      "summary": "cargo gates explicitly not run; all findings are from source reading"
    }
  ],
  "validationOutput": [
    "grep -n 'process_group|CommandExt' crates/eve-supervise/src/*.rs -> 0 matches (contrast: eve-bash:449, eve-mcp:69, eve-skills:203 all call process_group(0))",
    "scripts/verify.sh:8 seconds=${EVE_GATE_TIMEOUT_SECONDS:-600} with five gates at verify.sh:50-52 vs 660s outer in docs/development.md:32 and .github/workflows/quality.yml:24",
    "crates/eve-mcp/src/stdio.rs:86 uses mpsc::channel() (unbounded); sole recv is at stdio.rs:212 inside call()"
  ],
  "residualRisks": [
    "The HIGH eve-bash/eve-install saturation finding is read-only reasoning; I did not execute a >48KiB-output failing build script to confirm the persisted approved+ran state end to end.",
    "The eve-mcp unbounded-queue finding depends on a server outpacing the host between calls; I did not measure real queue growth.",
    "The eve-git post-kill hang requires a configured git helper (core.fsmonitor / diff.external / textconv); I did not confirm which helpers the current host config enables.",
    "eve-frontend, eve-web, eve-cli, eve-provider, eve-goals, eve-eval, eve-community, eve-conformance, eve-m0, eve-plugin-api/sdk, eve-test-support were outside the assigned crate list and were not audited.",
    "Test-suite bodies under crates/*/tests were only listed, not read, so no coverage-gap claims are made.",
    "No build/test/clippy was run, so none of these findings is machine-confirmed; each cites a specific code path."
  ],
  "noStagedFiles": true,
  "diffSummary": "Read-only audit; no repository files modified. Only the required findings artifact was written.",
  "reviewFindings": [
    "HIGH: crates/eve-bash/src/lib.rs:470-500 + crates/eve-install/src/lib.rs:1997-2019 - saturation returns Ok before checking exit status, so a failed noisy build script is persisted as approved+ran and enable() unblocks a broken plugin",
    "MEDIUM: crates/eve-supervise/src/lib.rs:845-850,403-424 - no process_group(0) and direct-child kill, so plugin descendants survive timeout/shutdown contrary to docs/design/eve-architecture.md:88",
    "MEDIUM: crates/eve-mcp/src/stdio.rs:86,391,435 - unbounded mpsc channel drained only inside call(), unbounded host growth from untrusted subprocess output",
    "MEDIUM: docs/development.md:32, .github/workflows/quality.yml:24, scripts/verify.sh:8,50-52 - 660s outer deadline is below 5x600s of per-gate budget, so a slow passing full run is SIGKILLed (137) and misattributed",
    "MEDIUM: crates/eve-git/src/lib.rs:388-397 - unbounded status_rx.recv() and out_handle.join() after kill can outlive the call deadline when a configured git helper holds the pipes",
    "LOW: docs/development.md:79-81 vs scripts/verify.sh:44 - MSRV gate described as running on the pinned 1.97.1 toolchain when it actually runs on 1.95"
  ],
  "manualNotes": "Prioritized by size/risk as instructed: eve-core/eve-loop/eve-supervise first, then eve-install/eve-plugin-wasm/eve-skills, then eve-bash/eve-git, then a quick pass over the small crates. eve-core's durable path (journal framing/poisoning, segment rollover, quota reserve-then-settle, kernel session lock, snapshot publication with post-rename dir-sync distinction, resync gap aborts) is already covered by the checked-off ledger entries, and I found no additional defect there worth reporting rather than duplicating. eve-config's 0600 stores use O_EXCL pid-qualified temps chmodded before content is written, credentials are 1 MiB-capped, unsafe-permission files are refused, and the user-layer allowlist gate holds. eve-plugin-wasm's fuel/epoch/memory/param/result caps are enforced pre-entry. eve-fs uses openat2 BENEATH|NO_MAGICLINKS on Linux. docs/community/plugin-guide.md was read for authority wording only; no edit is proposed, so its eve-community gate pin is not engaged."
}
```
