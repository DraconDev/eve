# Eve workspace audit · 21 December 2026

## Browser findings

The welcome screen has a clear focal point. In chat, the full-width code
preview, numbered timeline and single-row composer keep the working area
available for code. Preserve the square edges and teal and blue speaker marks
specified in the [browser design](../design/web-companion-v0.md).

- Message actions could appear directly over transcript text. The menu
  referenced two undefined CSS variables. It now uses the workspace surface
  and UI font. The browser smoke checks the computed background.
- Arrow navigation included hidden run controls. It now follows visible,
  enabled buttons from Folder through Attach to Settings while idle.
- The active sidebar border moved labels on selection. An inset stripe keeps
  them aligned. Secondary text is brighter, the filter has a visible border,
  and the composer has a stronger focus indicator. Messages have 4px more
  breathing room on each side.
- The board showed empty space below Brief and Acceptance criteria. Setting
  the input type explicitly applies the existing text field background,
  padding, focus and border styles to creation and editing.
- Browser coverage had drifted. Wait for the board to finish loading before
  filling its form and open Preview from the current message menu.

## Follow-up evidence

- [x] **Approvals in Workers & tasks.** The current chat and task-specific
  questions are separate. `web_board_approval_binds_attempt_run_and_question_once`
  rejects the wrong attempt, wrong run, stale question and duplicate answer.
  The Chromium run exercised the chat approval and the task denial payload.
- [x] **Busy board and visual regressions.** `checkBusyBoard` uses 24
  reproducible tasks. At 1440px and 390px it filters blocked rows, opens and
  closes evidence by keyboard, returns to search and finds a pending approval.
  It checks viewport bounds, button placement and an actual rendered pixel.
  Set `EVE_SCREENSHOTS` to an existing directory to capture both views.
- [x] **Control owned workers.** Stop and Pause require the host's current
  child handle and matching task revision. The reaper confirms exit before
  Paused. Chromium stopped and resumed an owned worker and read the second
  attempt's journal inline. Rust tests cover writer contention after loss.
- [x] **H15, Linux inert fixture only.** Registration, bounded PTY output,
  resize, cancellation, stale controls and host loss have integration tests.
  Chromium checked the warning and controls under Extensions.

## Ownership boundary

An unrelated CLI fan-out supplies journal records, with no live handle in
the browser host. Those cards stay read-only. An owner-mediated channel
would be required to extend controls to those processes. The fixture
does not authorize any provider CLI.

## Browser evidence

The Chromium run of `scripts/web-smoke.cjs` passed with local fixtures.
Reviewed the welcome screen and conversation at 390px and desktop widths,
plus the approval card and board form. A separate geometry check at 320,
360, 667 (landscape), 768 and 1024px found no horizontal overflow on the
welcome screen. The composer menu stayed inside each viewport. These checks
used Chromium viewport emulation and do not establish native phone support.

## Final checks

Both repository gates passed on Linux x86_64, including all 29 negative
cases. The focused web integration suite passed 31 tests. The full Chromium
smoke passed with the board, journal and inert fixture checks enabled.
