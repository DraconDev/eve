//! Local web-workbench process wiring.
//!
//! The browser is only a projection. This adapter owns the existing
//! `ChatSession` and translates its plain view/journal state into the
//! transport-neutral `eve-web` service contract.

use crate::session::{valid_checkpoint_name, ChatSession, LiveProvider};
use crate::summarize_usage;
use eve_frontend::view::Role;
use eve_web::{
    CheckpointList, CommandEntry, CommandList, CommandReceipt, DiffReport, DivergentPair,
    PendingApproval, ReplayPage, ServiceError, SessionEvent, SessionService, SessionState,
    SessionSummary, ToolState, TranscriptLine, UsageSummary, WorkerReport, WorkerRow,
};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

pub struct CliWebService {
    sessions: BTreeMap<String, Mutex<ChatSession>>,
    /// Stop handle for the fan-out each session is currently running, if
    /// any. A fan-out owns its session for its whole run, so `try_lock`
    /// cannot reach it -- the same reason a running *turn* is cancelled by
    /// closing its stream. This handle is what makes a fan-out the one
    /// long operation a cancel request can still reach.
    fanout_stop: Mutex<Option<eve_fanout::StopFlag>>,
}

impl CliWebService {
    /// Opens one session per root: `<root>/segments` means the
    /// historical single session (`chat`); otherwise `<root>` is
    /// a sessions directory and each immediate child holding
    /// `segments/` becomes one session named for the child.
    /// Invalid ids are skipped with a notice, never guessed. A
    /// missing, unreadable, or empty root still opens the single
    /// `chat` session (fresh workbench roots must work); only a
    /// non-empty directory with no servable session fails loudly.
    pub fn open(root: &Path, live: Option<LiveProvider>) -> Result<Self, ServiceError> {
        if root.join("segments").exists() {
            return Self::open_single("chat", root, live);
        }
        let entries = match std::fs::read_dir(root) {
            Ok(entries) => entries,
            Err(_) => return Self::open_single("chat", root, live),
        };
        let mut sessions = BTreeMap::new();
        let mut saw_any = false;
        for entry in entries {
            let entry = entry.map_err(|error| {
                ServiceError::new(
                    "session-open-failed",
                    format!("sessions directory unreadable: {error}"),
                )
            })?;
            saw_any = true;
            let path = entry.path();
            // `is_dir`/`exists` follow links, so a symlinked child would be
            // discovered as a servable session: every read route would read
            // outside the chosen root and `POST /api/v1/prompt` would append
            // turns to a journal elsewhere on disk. A link to a sibling
            // session directory also opens a second owner of one journal.
            // The rest of the tree refuses linked inputs (eve-install's
            // `copy_dir`, eve-fs' openat2 root scoping); discovery does too.
            match entry.file_type() {
                Ok(file_type) if file_type.is_symlink() => {
                    eprintln!("web: skipping symlinked session dir {}", path.display());
                    continue;
                }
                Ok(_) => {}
                Err(error) => {
                    eprintln!("web: skipping unreadable session entry: {error}");
                    continue;
                }
            }
            if !path.is_dir() || !path.join("segments").exists() {
                continue;
            }
            let Some(id) = path.file_name().and_then(|name| name.to_str()) else {
                eprintln!("web: skipping non-UTF8 session dir {}", path.display());
                continue;
            };
            if !valid_checkpoint_name(id) {
                eprintln!("web: skipping invalid session id {id:?}");
                continue;
            }
            // A child that cannot be opened — a corrupt or foreign journal, a
            // kernel lock a concurrent `eve exec` still holds — is skipped
            // with a notice, exactly like an invalid id. Only an empty
            // servable set is fatal, so one bad directory cannot take down
            // the sessions that opened fine (and the design doc already
            // states this policy for a bad child).
            let session = match ChatSession::open(&path, live.clone()) {
                Ok(session) => session,
                Err(error) => {
                    eprintln!("web: skipping session {id:?}: {error}");
                    continue;
                }
            };
            sessions.insert(id.to_string(), Mutex::new(session));
        }
        if sessions.is_empty() {
            if !saw_any {
                return Self::open_single("chat", root, live);
            }
            return Err(ServiceError::new(
                "session-open-failed",
                format!("no sessions under {}", root.display()),
            ));
        }
        Ok(Self {
            sessions,
            fanout_stop: Mutex::new(None),
        })
    }

    /// Opens the historical single session under `id` (fresh
    /// roots create their journal on first use, as before).
    fn open_single(
        id: &str,
        root: &Path,
        live: Option<LiveProvider>,
    ) -> Result<Self, ServiceError> {
        let session = ChatSession::open(root, live.clone())
            .map_err(|error| ServiceError::new("session-open-failed", error))?;
        let mut sessions = BTreeMap::new();
        sessions.insert(id.to_string(), Mutex::new(session));
        Ok(Self {
            sessions,
            fanout_stop: Mutex::new(None),
        })
    }

    /// Publishes the stop handle a fan-out run will honour, replacing any
    /// handle from an earlier run. The handle is raised by the cancel route
    /// and by nothing else; the session clears it when the run returns.
    fn arm_fanout_stop(&self, stop: &eve_fanout::StopFlag) {
        *self
            .fanout_stop
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(stop.clone());
    }

    /// Hands the session a fresh fan-out stop handle and keeps a copy for
    /// the cancel route, so a cancel that arrives during a fan-out can
    /// reach a run that owns the session lock for its whole length.
    /// Only called around fan-out submits (see `arm_if_fanout`): an
    /// ordinary prompt turn publishes nothing.
    fn arm(&self, session: &mut ChatSession) {
        let stop = session.set_fanout_stop(eve_fanout::StopFlag::new());
        self.arm_fanout_stop(&stop);
    }

    /// Arms the cancel-route stop handle only around a submit that will
    /// start a fan-out run. An ordinary prompt turn publishes nothing,
    /// so a cancel that cannot lock the session answers `session-busy`
    /// instead of reporting a fan-out stop that is not happening.
    fn arm_if_fanout(&self, session: &mut ChatSession, text: &str) {
        if session.submits_fanout(text) {
            self.arm(session);
        }
    }

    /// Forgets the stop handle of a run that has finished, so a later cancel
    /// does not report a fan-out stop that can no longer happen.
    fn disarm(&self) {
        *self
            .fanout_stop
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = None;
    }

    fn lock(&self, session: &str) -> Result<std::sync::MutexGuard<'_, ChatSession>, ServiceError> {
        let slot = self
            .sessions
            .get(session)
            .ok_or_else(|| ServiceError::new("not-found", "unknown session"))?;
        slot.lock()
            .map_err(|_| ServiceError::new("session-lock-failed", "web session lock poisoned"))
    }

    /// The read and cancel fast path: never wait behind a turn.
    ///
    /// A submit runs its whole turn while holding this session's lock, so
    /// every route that needs the same session used to block for the length
    /// of that turn and, on the single transport thread, take the whole
    /// workbench with it. `try_lock` turns that wait into a named answer:
    /// `session-busy` maps to 503, so the client is told to retry instead
    /// of hanging on a response the daemon is in no hurry to produce.
    ///
    /// Unknown sessions still answer `not-found` (the busy case is only
    /// about a known session another owner is running), and a poisoned lock
    /// is still `session-lock-failed`, because a retry can never fix that
    /// one.
    fn try_lock(
        &self,
        session: &str,
    ) -> Result<std::sync::MutexGuard<'_, ChatSession>, ServiceError> {
        let slot = self
            .sessions
            .get(session)
            .ok_or_else(|| ServiceError::new("not-found", "unknown session"))?;
        match slot.try_lock() {
            Ok(guard) => Ok(guard),
            Err(std::sync::TryLockError::WouldBlock) => Err(ServiceError::new(
                "session-busy",
                format!("session {session} is running a turn"),
            )),
            Err(std::sync::TryLockError::Poisoned(_)) => Err(ServiceError::new(
                "session-lock-failed",
                "web session lock poisoned",
            )),
        }
    }

    fn state_locked(id: &str, session: &ChatSession) -> SessionState {
        let lines = session.view.lines();
        // The view grows forever (every streamed token appends), so each
        // poll used to clone and re-serialize the whole thing. Serve the
        // documented tail window and say so; the journal-backed replay
        // route still carries the complete history.
        let start = lines.len().saturating_sub(eve_web::MAX_TRANSCRIPT_LINES);
        let transcript = lines[start..]
            .iter()
            .map(|line| TranscriptLine {
                role: match line.role {
                    Role::User => "user".to_string(),
                    Role::Assistant => "assistant".to_string(),
                    Role::System => "system".to_string(),
                },
                text: line.text.clone(),
            })
            .collect();
        let transcript_truncated = start > 0;
        let tools = session
            .view
            .tools()
            .iter()
            .map(|tool| ToolState {
                name: tool.name.clone(),
                status: tool.status.token().to_string(),
            })
            .collect();
        let pending_approval = session.view.permission().map(|approval| PendingApproval {
            tool: approval.tool.clone(),
            detail: approval.detail.clone(),
        });
        SessionState {
            id: id.to_string(),
            high_water: session.high_water(),
            status: session
                .view
                .status()
                .map(|status| status.line())
                .unwrap_or_default(),
            phase: session
                .view
                .status()
                .map(|status| status.phase.clone())
                .unwrap_or_else(|| "unknown".to_string()),
            pending_approval,
            transcript,
            transcript_truncated,
            tools,
        }
    }

    /// The four fields the session list needs, without building the
    /// transcript and tool projections: the list route used to clone every
    /// line of every session on every poll to read an id and a status.
    /// A session a turn owns: its id, and that it is busy. No high-water
    /// and no phase, because reading either would need the lock the turn
    /// holds.
    fn busy_summary(id: &str) -> SessionSummary {
        SessionSummary {
            id: id.to_string(),
            high_water: None,
            phase: "busy".to_string(),
            status: "session busy".to_string(),
        }
    }

    fn summary_locked(id: &str, session: &ChatSession) -> SessionSummary {
        SessionSummary {
            id: id.to_string(),
            high_water: session.high_water(),
            phase: session
                .view
                .status()
                .map(|status| status.phase.clone())
                .unwrap_or_else(|| "unknown".to_string()),
            status: session
                .view
                .status()
                .map(|status| status.line())
                .unwrap_or_default(),
        }
    }

    fn receipt(session: &ChatSession, message: impl Into<String>) -> CommandReceipt {
        CommandReceipt {
            accepted: true,
            message: message.into(),
            high_water: session.high_water(),
        }
    }
}

impl SessionService for CliWebService {
    /// The list is a projection of every session. A session's phase can
    /// only be read while owning it, so a session a turn owns is reported as
    /// `busy` rather than read or hidden: the tab bar needs every session,
    /// and a guessed phase would be a phase nobody could prove. A poisoned
    /// lock still fails the list -- that is a defect, not a busy session.
    fn list_sessions(&self) -> Result<Vec<SessionSummary>, ServiceError> {
        let mut out = Vec::with_capacity(self.sessions.len());
        for (id, slot) in &self.sessions {
            // A session a turn owns is reported *busy* rather than failing
            // the whole list: the tab bar needs every session, and one
            // running turn must not make the others disappear. Busy is all
            // that is known about a session nobody can read, so it says
            // exactly that instead of guessing a phase.
            match slot.try_lock() {
                Ok(session) => out.push(Self::summary_locked(id, &session)),
                Err(std::sync::TryLockError::WouldBlock) => {
                    out.push(Self::busy_summary(id));
                }
                Err(std::sync::TryLockError::Poisoned(_)) => {
                    return Err(ServiceError::new(
                        "session-lock-failed",
                        "web session lock poisoned",
                    ))
                }
            }
        }
        Ok(out)
    }

    fn replay(&self, session_id: &str, after: Option<u64>) -> Result<ReplayPage, ServiceError> {
        // The live root is a session fact (restore recovery can move it), so
        // this route needs the session even though the events it replays
        // come from the journal. A turn in flight therefore answers busy
        // rather than replaying a page against a root that may be moving.
        let state = self.try_lock(session_id)?;
        let (reader, _) = eve_frontend::Session::handshake(
            &state.root().join("segments"),
            eve_core::SessionId::new("chat")
                .map_err(|error| ServiceError::new("invalid-request", error.to_string()))?,
            &eve_frontend::FrontendHello {
                name: "eve-web".to_string(),
                kind: eve_frontend::FrontendKind::Rpc,
                contract_version: eve_frontend::CONTRACT_VERSION,
                want: vec![eve_frontend::Capability::History],
            },
        )
        .map_err(|error| ServiceError::new("history-unavailable", error.to_string()))?;
        // 0 is the reserved "no sequence" value, so the workbench's own
        // `after=0` request means "replay from the beginning" rather than an
        // error. Every other invalid value is a client mistake and is
        // reported as one instead of panicking.
        let after = match after {
            None => None,
            Some(raw) => match eve_core::Sequence::new(raw) {
                Ok(sequence) => Some(sequence),
                Err(eve_core::SequenceError::Reserved) => None,
                Err(error) => return Err(ServiceError::new("invalid-request", error.to_string())),
            },
        };
        let page = reader
            .replay(after)
            .map_err(|error| ServiceError::new("history-unavailable", error.to_string()))?;
        let events = page
            .events
            .into_iter()
            .map(|event| SessionEvent {
                sequence: event.sequence,
                kind: event.kind.to_string(),
                call: event.call,
                payload: String::from_utf8_lossy(&event.payload).into_owned(),
            })
            .collect();
        Ok(ReplayPage {
            events,
            truncated: page.truncated,
            high_water: state.high_water(),
        })
    }

    fn state(&self, session: &str) -> Result<SessionState, ServiceError> {
        let locked = self.try_lock(session)?;
        Ok(Self::state_locked(session, &locked))
    }

    /// Writes keep the blocking lock: a prompt and an approval answer are
    /// the turn itself, so queueing behind the running turn is the contract
    /// (the page shows one turn at a time), and dropping them as "busy"
    /// would throw away the operator's input instead of delaying it. Only
    /// the routes that merely observe a session answer busy.
    fn submit(&self, session: &str, text: &str) -> Result<CommandReceipt, ServiceError> {
        let mut locked = self.lock(session)?;
        self.arm_if_fanout(&mut locked, text);
        let outcome = locked
            .submit_web(text)
            .map_err(|failure| ServiceError::new(failure.code(), failure.detail()));
        self.disarm();
        outcome?;
        Ok(Self::receipt(&locked, "queued"))
    }

    fn submit_stream(
        &self,
        session: &str,
        text: &str,
        emit: &mut dyn FnMut(eve_web::StreamEvent) -> Result<(), eve_web::StreamSinkClosed>,
    ) -> Result<CommandReceipt, ServiceError> {
        // The streaming surface is the same write as `submit`, so it takes
        // the blocking lock: this call *is* the turn, and the transport
        // serves one connection at a time. A refusal before the first frame
        // (unknown session, a poisoned lock) is returned without emitting,
        // so the transport can still answer with a status code.
        let mut locked = self.lock(session)?;
        // The cancel handle is taken before the turn and kept beside it, not
        // inside the session: a closed stream is reported from the emit
        // callback, which runs while the session is already mutably
        // borrowed by this very call. The flag is shared, so setting it here
        // reaches the same round the turn is reading from.
        let cancel = locked.turn_cancel_handle();
        let mut guarded = |event: eve_web::StreamEvent| {
            let result = emit(event);
            if result.is_err() {
                // The client is gone: stop the round rather than finish work
                // nobody is watching and hold the only session lock while
                // doing it. The turn winds down on its own terms -- nothing
                // is journaled, and the next turn starts with a fresh flag.
                cancel.cancel();
            }
            result
        };
        self.arm_if_fanout(&mut locked, text);
        let outcome = locked.submit_web_stream(text, &mut guarded);
        self.disarm();
        outcome.map_err(|failure| ServiceError::new(failure.code(), failure.detail()))?;
        Ok(Self::receipt(&locked, "queued"))
    }

    /// Answering an Ask, reported as it happens. The blocking lock is right
    /// here, and it does not wait: an Ask is what a turn *returns*, so the
    /// session is idle and unlocked while one is pending — the answer owns
    /// the session for as long as the chain it unblocked runs, and during
    /// that the read routes answer `session-busy` (clause 2a) while a client
    /// that closes the answer stream stops the chain (clause 2d).
    fn answer_stream(
        &self,
        session: &str,
        decision: &str,
        emit: &mut dyn FnMut(eve_web::StreamEvent) -> Result<(), eve_web::StreamSinkClosed>,
    ) -> Result<CommandReceipt, ServiceError> {
        if !matches!(decision, "allow" | "deny" | "cancel") {
            return Err(ServiceError::new(
                "invalid-request",
                "decision must be allow, deny, or cancel",
            ));
        }
        let mut locked = self.lock(session)?;
        let cancel = locked.turn_cancel_handle();
        let mut guarded = |event: eve_web::StreamEvent| {
            let result = emit(event);
            if result.is_err() {
                cancel.cancel();
            }
            result
        };
        locked
            .answer_web_stream(decision, &mut guarded)
            .map_err(|failure| ServiceError::new(failure.code(), failure.detail()))?;
        Ok(Self::receipt(&locked, "answered"))
    }

    /// An approval answer queues like a prompt: a turn that is waiting on
    /// the operator has already released the lock, so the blocking acquire
    /// is the same deliberate policy as [`Self::submit`].
    fn answer(&self, session: &str, decision: &str) -> Result<CommandReceipt, ServiceError> {
        let mut locked = self.lock(session)?;
        let accepted = matches!(decision, "allow" | "deny" | "cancel");
        if !accepted {
            return Err(ServiceError::new(
                "invalid-request",
                "decision must be allow, deny, or cancel",
            ));
        }
        locked.answer_web(decision);
        Ok(Self::receipt(&locked, "answered"))
    }

    /// Cancel a session that is not streaming, and answer busy for one that
    /// is.
    ///
    /// The 2026-09-27 decision put cancel on the fast path with every other
    /// read route, and that half stands: this route still answers
    /// `session-busy` rather than waiting, because the transport serves one
    /// connection at a time and a cancel arriving on a second connection
    /// cannot be read while the turn holds the session. So this route
    /// cancels an idle session — a pending approval, or the next round — and
    /// the *streaming* turn is cancelled the only way that can reach it while
    /// it runs: the client goes away, and the transport reports the closed
    /// stream to the turn. The page's Cancel button does that; an API client
    /// cancels an idle session here and is told honestly when the session is
    /// busy rather than being left waiting.
    fn cancel(&self, session: &str) -> Result<CommandReceipt, ServiceError> {
        // Raise the fan-out stop first, before the lock. A fan-out holds the
        // session for its whole run, so the `try_lock` below would answer
        // `session-busy` and the operator would have no way to stop it;
        // with the handle raised first, every worker is signalled, then
        // killed after the grace, then journaled as settled.
        let stop = self
            .fanout_stop
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        // A published handle means a fan-out submit armed one: ordinary
        // prompts publish nothing (see `arm_if_fanout`), so taking a
        // handle here means a fan-out run is holding the session (or
        // just finished); raising it is this cancel's whole job for
        // that run.
        let stopping = stop.is_some();
        if let Some(stop) = &stop {
            stop.raise();
        }
        match self.try_lock(session) {
            Ok(mut locked) => {
                locked.agent_loop_cancel();
                // Holding the lock proves no turn is running: a turn owns
                // this session for its whole duration. So the honest answer
                // is that nothing was running to stop, not a receipt
                // claiming a cancel that never touched a round. The flags
                // are still set, because a dispatch already queued against
                // this session stops with them.
                Ok(Self::receipt(
                    &locked,
                    if stopping {
                        "no turn was running; a fan-out stop was requested"
                    } else {
                        "no turn was running"
                    },
                ))
            }
            Err(busy) => {
                if stopping {
                    // The session is busy *and* a fan-out stop was just
                    // requested: say that, because "busy" alone would read
                    // as "your cancel did nothing".
                    return Ok(CommandReceipt {
                        accepted: true,
                        message: "fan-out stopping: workers are signalled, then reaped and settled"
                            .to_string(),
                        high_water: None,
                    });
                }
                Err(busy)
            }
        }
    }

    fn diff(&self, session: &str) -> Result<DiffReport, ServiceError> {
        let locked = self.try_lock(session)?;
        let report = locked
            .diff_report()
            .map_err(|detail| ServiceError::new("history-unavailable", detail))?;
        let mut divergent = Vec::new();
        let overhang = report.shown.len().max(report.journaled.len());
        for index in 0..overhang {
            if divergent.len() >= 2 {
                break;
            }
            let view = report.shown.get(index);
            let journal = report.journaled.get(index);
            if view != journal {
                divergent.push(DivergentPair {
                    index: index as u64,
                    view: view.cloned().unwrap_or_default(),
                    journal: journal.cloned().unwrap_or_default(),
                });
            }
        }
        Ok(DiffReport {
            view_lines: report.shown.len() as u64,
            journal_turns: report.journaled.len() as u64,
            divergent,
        })
    }

    fn checkpoints(&self, session: &str) -> Result<CheckpointList, ServiceError> {
        let locked = self.try_lock(session)?;
        Ok(CheckpointList {
            checkpoints: locked.checkpoint_names(),
        })
    }

    fn commands(&self, session: &str) -> Result<CommandList, ServiceError> {
        let locked = self.try_lock(session)?;
        Ok(CommandList {
            commands: locked
                .session_command_specs()
                .iter()
                .map(|spec| CommandEntry {
                    name: spec.canonical.to_string(),
                    argument_hint: spec.argument_hint.to_string(),
                    summary: spec.summary.to_string(),
                    category: spec.category.as_str().to_string(),
                    surface: spec.surface.as_str().to_string(),
                    trust: spec.trust.as_str().to_string(),
                    destructive: spec.destructive,
                })
                .collect(),
        })
    }

    /// One row per worker of this session's fan-out, read back from the
    /// session's own handoff journal.
    ///
    /// The read is a fast path like every other read route: a fan-out in
    /// flight owns the session, so this answers `session-busy` rather than
    /// blocking a turn the operator is waiting on. What a reader sees is
    /// therefore a *settled* projection -- a worker whose spawn is
    /// journaled with no terminal yet is reported as `running`, which is
    /// the honest reading of a fan-out that died mid-run.
    fn workers(&self, session: &str) -> Result<WorkerReport, ServiceError> {
        let locked = self.try_lock(session)?;
        let rows = crate::fanout::worker_rows(locked.root())
            .map_err(|detail| ServiceError::new("history-unavailable", detail))?;
        Ok(WorkerReport {
            workers: rows
                .into_iter()
                .map(|row| WorkerRow {
                    child_session: row.child_session,
                    state: row.state.token().to_string(),
                    summary: row.summary,
                    reason: row.reason,
                    output_bytes: row.output_bytes,
                })
                .collect(),
        })
    }

    fn usage(&self, session: &str) -> Result<UsageSummary, ServiceError> {
        let locked = self.try_lock(session)?;
        let ledger = summarize_usage(locked.root())
            .map_err(|detail| ServiceError::new("history-unavailable", detail))?;
        Ok(UsageSummary {
            turns: ledger.turns,
            prompt_tokens: ledger.prompt,
            completion_tokens: ledger.completion,
            total_tokens: ledger.total,
            cost_usd_micro: if ledger.priced_turns > 0 {
                Some(ledger.cost_micro)
            } else {
                None
            },
            unpriced_turns: ledger.unpriced,
            attempts: ledger.attempts,
            latency_ms: ledger.latency_ms,
            pricing_version: ledger.pricing_version,
            skipped: ledger.skipped,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn root() -> PathBuf {
        let id = SEQ.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("eve-web-restore-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("web test root");
        path
    }

    #[test]
    fn discovery_skips_a_child_whose_journal_is_locked_elsewhere() {
        // One child that cannot be opened used to abort the whole workbench
        // at bind, taking down the sessions that opened fine — while the
        // same pass already skipped an invalid id with a stderr notice. The
        // realistic trigger is a concurrent `eve exec` holding that
        // session's kernel lock.
        let sessions_root = root();
        let service = CliWebService::open(&sessions_root, None).expect("web service opens");
        service
            .submit("chat", "first")
            .expect("a line lands in the root journal");
        drop(service);

        // A second, well-formed session whose kernel lock this process holds.
        let busy = sessions_root.join("busy");
        std::fs::create_dir_all(busy.join("segments")).expect("busy segments");
        {
            let other = CliWebService::open(&busy, None).expect("busy session opens");
            other.submit("chat", "a line").expect("busy writes");
        }
        let lock_path = eve_core::writer::LockedSessionWriter::lock_path(&busy.join("segments"));
        let held = eve_core::lock::SessionLock::acquire(lock_path).expect("this process holds it");

        let reopened =
            CliWebService::open(&sessions_root, None).expect("the workbench still opens");
        let ids: Vec<String> = reopened
            .list_sessions()
            .expect("lists")
            .into_iter()
            .map(|summary| summary.id)
            .collect();
        assert_eq!(
            ids,
            vec!["chat".to_string()],
            "the locked child is skipped, the healthy one is served: {ids:?}"
        );
        drop(held);
    }

    #[cfg(unix)]
    #[test]
    fn discovery_refuses_a_symlinked_child_rather_than_serving_it() {
        // `is_dir`/`exists` follow links, so a symlinked child used to look
        // like a servable session: every read route would read outside the
        // chosen root and a prompt would append turns to a journal elsewhere.
        // The quota walk under a multi-root sessions directory refuses a
        // symlink outright, so this root fails loudly instead — which is the
        // property that matters: the linked journal is never served.
        let sessions_root = root();
        let outside = root().join("outside");
        std::fs::create_dir_all(outside.join("segments")).expect("outside segments");
        {
            let other = CliWebService::open(&outside, None).expect("outside session opens");
            other
                .submit("chat", "a line outside the root")
                .expect("outside writes");
        }
        std::os::unix::fs::symlink(&outside, sessions_root.join("linked"))
            .expect("symlink into the sessions root");
        match CliWebService::open(&sessions_root, None) {
            Ok(service) => {
                let ids: Vec<String> = service
                    .list_sessions()
                    .expect("lists")
                    .into_iter()
                    .map(|summary| summary.id)
                    .collect();
                assert!(
                    !ids.iter().any(|id| id == "linked"),
                    "a symlinked child is never served: {ids:?}"
                );
            }
            Err(error) => assert!(
                error.message.contains("foreign file")
                    || error.message.contains("corrupt")
                    || error.message.contains("no sessions under"),
                "the refusal is explicit: {error:?}"
            ),
        }
    }

    /// The workers route is a projection of the session's own handoff
    /// journal: a session that ran a fan-out shows one row per worker with
    /// its settled state, and a session that ran none is empty without
    /// creating a journal the reader only wanted to read.
    #[test]
    fn the_workers_route_projects_the_session_handoff_journal() {
        let root = root();
        let service = CliWebService::open(&root, None).expect("web service opens");
        let empty = service
            .workers("chat")
            .expect("an unknown fan-out is not an error");
        assert!(
            empty.workers.is_empty(),
            "a session that never ran a fan-out has no workers: {empty:?}"
        );

        // A real fan-out, whose workers cannot start: every promised worker
        // is journaled and every one of them is settled.
        let launch = crate::fanout::WorkerLaunch {
            program: root.join("no-such-worker-program"),
            args: Vec::new(),
        };
        let stop = eve_fanout::StopFlag::new();
        let report = crate::fanout::run(
            &root,
            &launch,
            &crate::fanout::specs(2, "read the readme"),
            &stop,
        )
        .expect("the fan-out itself runs");
        assert_eq!(report.unsettled(), 2, "{report:?}");

        let rows = service.workers("chat").expect("the route projects");
        assert_eq!(rows.workers.len(), 2, "{rows:?}");
        for row in &rows.workers {
            assert_eq!(row.state, "failed", "{row:?}");
            assert!(
                !row.reason.is_empty(),
                "a failure carries its reason: {row:?}"
            );
        }
        assert!(
            !service.workers("nope").is_ok(),
            "an unknown session is still not-found"
        );
    }

    /// While a fan-out holds the session, the read route answers busy
    /// instead of blocking a turn the operator is waiting on.
    #[test]
    fn the_workers_route_answers_busy_for_a_session_a_fan_out_owns() {
        let root = root();
        let service = CliWebService::open(&root, None).expect("web service opens");
        let held = service
            .sessions
            .get("chat")
            .expect("root session")
            .lock()
            .expect("locks");
        let error = service.workers("chat").expect_err("a held session is busy");
        assert_eq!(error.code, "session-busy", "{error}");
        drop(held);
    }

    /// A fan-out owns the session lock for its whole run, so the cancel
    /// route cannot reach it by locking. The stop handle the submit armed is
    /// what makes Cancel work: the receipt says the fan-out is stopping
    /// rather than answering busy and leaving the operator with no way to
    /// stop the run they started.
    #[test]
    fn a_cancel_reaches_a_running_fan_out_through_its_stop_handle() {
        let root = root();
        let service = CliWebService::open(&root, None).expect("web service opens");
        // Arm the way a submit does, then hold the session the way a
        // running fan-out does.
        {
            let mut session = service
                .sessions
                .get("chat")
                .expect("root session")
                .lock()
                .expect("locks");
            service.arm(&mut session);
        }
        let held = service
            .sessions
            .get("chat")
            .expect("root session")
            .lock()
            .expect("locks");
        let receipt = service
            .cancel("chat")
            .expect("a cancel reaches the fan-out");
        assert!(
            receipt.message.contains("fan-out stopping"),
            "the receipt says the run is being stopped: {receipt:?}"
        );
        assert!(receipt.accepted, "the stop was accepted: {receipt:?}");
        drop(held);

        // The handle is consumed by that cancel: a later one is an ordinary
        // idle-session cancel, not a second fan-out stop.
        let idle = service.cancel("chat").expect("an idle session cancels");
        assert_eq!(idle.message, "no turn was running", "{idle:?}");
    }

    /// Only a fan-out submit arms the cancel-route stop handle: an
    /// ordinary prompt publishes nothing, so the handle slot stays
    /// empty around it, while a `/fanout` line publishes one.
    #[test]
    fn only_a_fan_out_submit_arms_the_stop_handle() {
        let root = root();
        let service = CliWebService::open(&root, None).expect("web service opens");
        let mut session = service
            .sessions
            .get("chat")
            .expect("root session")
            .lock()
            .expect("locks");
        let published = || {
            service
                .fanout_stop
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .is_some()
        };
        for line in [
            "hello",
            "/status",
            "/fanoutry 2 task",
            "  /fanout 2 task",
            "",
            "/",
        ] {
            assert!(
                !session.submits_fanout(line),
                "{line:?} is no fan-out submit"
            );
            service.arm_if_fanout(&mut session, line);
            assert!(!published(), "{line:?} publishes no handle");
        }
        for line in ["/fanout 2 read the readme", "/fanout"] {
            assert!(session.submits_fanout(line), "{line:?} is a fan-out submit");
            service.arm_if_fanout(&mut session, line);
            assert!(published(), "{line:?} publishes a handle");
            service.disarm();
        }
    }

    /// A cancel that lands during an ordinary turn answers busy: with
    /// no handle published, there is nothing to mistake for a running
    /// fan-out, so the receipt never claims a stop that is not happening.
    #[test]
    fn cancel_during_an_ordinary_turn_answers_busy() {
        let root = root();
        let service = CliWebService::open(&root, None).expect("web service opens");
        // Held the way a running ordinary turn holds it — and an
        // ordinary submit arms nothing, so no handle is published.
        let _held = service
            .sessions
            .get("chat")
            .expect("root session")
            .lock()
            .expect("locks");
        let busy = service.cancel("chat").expect_err("a held session is busy");
        assert_eq!(busy.code, "session-busy", "{busy:?}");
    }

    #[test]
    fn the_session_route_serves_a_bounded_transcript_window() {
        // The view keeps every streamed token, and each poll used to clone
        // and re-serialize all of it, so a long session's page and the
        // daemon's per-request work grew without bound.
        let root = root();
        let service = CliWebService::open(&root, None).expect("web service opens");
        {
            let mut session = service
                .sessions
                .get("chat")
                .expect("root session")
                .lock()
                .expect("locks");
            for index in 0..(eve_web::MAX_TRANSCRIPT_LINES + 25) {
                session.view.push_system(&format!("line {index}"));
            }
        }
        let state = <CliWebService as eve_web::SessionService>::state(&service, "chat")
            .expect("state serves");
        assert_eq!(
            state.transcript.len(),
            eve_web::MAX_TRANSCRIPT_LINES,
            "the route serves a bounded window"
        );
        assert!(
            state.transcript_truncated,
            "a windowed transcript says so instead of pretending to be whole"
        );
        assert_eq!(
            state.transcript.last().map(|line| line.text.as_str()),
            Some(format!("line {}", eve_web::MAX_TRANSCRIPT_LINES + 24).as_str()),
            "the window is the tail, so the newest line is present"
        );
        // The session list reads four fields, not the whole projection.
        let listed = service.list_sessions().expect("lists");
        assert_eq!(listed.len(), 1, "one session listed");
    }

    #[test]
    fn replay_uses_the_post_fallback_session_root() {
        let root = root();
        let service = CliWebService::open(&root, None).expect("web service opens");
        {
            let mut session = service.lock("chat").expect("session lock");
            session
                .submit_web("before restore")
                .expect("submit succeeds");
            session
                .submit_web("/checkpoint safe")
                .expect("checkpoint succeeds");
            session.force_restore_open_failures(2);
            let error = session
                .submit_web("/restore safe")
                .expect_err("injected failure surfaces in the receipt");
            assert!(
                error.detail().contains("live session recovered"),
                "the receipt narrates the fallback recovery: {error:?}"
            );
        }
        let page = service
            .replay("chat", None)
            .expect("fallback journal replays");
        assert!(
            page.events
                .iter()
                .any(|event| event.payload.contains("before restore")),
            "web replay must follow the live fallback root"
        );
    }

    /// The workbench's own page issues `after=0` on first load, and zero is
    /// the reserved invalid sequence. That must mean "replay from the
    /// beginning", not a panic on untrusted input.
    #[test]
    fn replay_treats_reserved_zero_after_as_from_the_beginning() {
        let root = root();
        let service = CliWebService::open(&root, None).expect("web service opens");
        {
            let mut session = service.lock("chat").expect("session lock");
            session
                .submit_web("first durable fact")
                .expect("submit succeeds");
        }
        let page = service
            .replay("chat", Some(0))
            .expect("reserved zero must replay rather than panic");
        assert!(
            page.events
                .iter()
                .any(|event| event.payload.contains("first durable fact")),
            "after=0 must replay the whole session"
        );
    }

    /// Only the reserved zero is a client mistake. The terminal sequence is
    /// a valid cursor that legitimately replays nothing.
    #[test]
    fn replay_treats_only_the_reserved_zero_as_a_client_error() {
        let root = root();
        let service = CliWebService::open(&root, None).expect("web service opens");
        {
            let mut session = service.lock("chat").expect("session lock");
            session
                .submit_web("a durable fact")
                .expect("submit succeeds");
        }
        let page = service
            .replay("chat", Some(u64::MAX))
            .expect("the terminal sequence is a valid cursor");
        assert!(
            page.events.is_empty(),
            "replaying from the terminal sequence yields nothing"
        );
    }

    /// One read route against a session a turn owns: it must answer
    /// `session-busy` now, not whenever the turn happens to end.
    fn probe_busy<T>(label: &str, result: Result<T, ServiceError>) {
        let started = std::time::Instant::now();
        match result {
            Ok(_) => panic!("{label} served a session a turn owns"),
            Err(error) => {
                assert_eq!(error.code, "session-busy", "{label}: {error:?}");
                assert!(
                    error.message.contains("running a turn"),
                    "{label}: {error:?}"
                );
                assert!(
                    started.elapsed() < std::time::Duration::from_secs(1),
                    "{label} waited for the turn instead of answering busy"
                );
            }
        }
    }

    /// A submit owns its session's lock for the whole turn, so every read
    /// route and cancel used to block for the length of that turn — and on
    /// the single transport thread that took the whole workbench with it.
    /// They answer `session-busy` (503 on the wire) instead, and they answer
    /// it now: each call runs while this thread holds the session lock and is
    /// timed, so a route that went back to a blocking acquire cannot pass.
    /// (A regression would block here rather than fail; the test gate's own
    /// deadline is what turns that into a red gate, and `try_lock` is the
    /// only thing standing between the two.)
    #[test]
    fn read_and_cancel_routes_answer_busy_instead_of_waiting() {
        let dir = root();
        let service = CliWebService::open(&dir, None).expect("web service opens");
        let turn = service
            .sessions
            .get("chat")
            .expect("root session")
            .lock()
            .expect("a running turn owns the session");

        // The list is the one read route that does NOT go busy: the tab
        // bar needs every session, and one running turn must not make the
        // others disappear. It reports the busy one as busy instead.
        let listed = service
            .list_sessions()
            .expect("the list is served while a turn runs");
        let busy_row = listed
            .iter()
            .find(|summary| summary.id == "chat")
            .expect("the running session is listed");
        assert_eq!(busy_row.phase, "busy", "{busy_row:?}");
        assert_eq!(busy_row.status, "session busy", "{busy_row:?}");
        probe_busy("state", service.state("chat"));
        probe_busy("events", service.replay("chat", None));
        probe_busy("diff", service.diff("chat"));
        probe_busy("checkpoints", service.checkpoints("chat"));
        probe_busy("commands", service.commands("chat"));
        probe_busy("usage", service.usage("chat"));
        probe_busy("cancel", service.cancel("chat"));

        // An unknown session is still `not-found` on the same fast path:
        // busy must not swallow a client mistake.
        assert_eq!(
            service
                .state("nope")
                .expect_err("unknown session errors")
                .code,
            "not-found"
        );

        // The turn ends, and the very same routes serve again.
        drop(turn);
        assert!(
            service.state("chat").is_ok(),
            "a settled session serves the read routes again"
        );
        let idle = service
            .cancel("chat")
            .expect("a settled session answers cancel");
        assert_eq!(
            idle.message, "no turn was running",
            "an idle cancel says what it did instead of claiming a stop"
        );
        assert!(
            service.list_sessions().is_ok(),
            "a settled session list serves again"
        );
    }

    /// A failed prompt submit must not report queued success: the
    /// service returns the failure, and a stale banner from that
    /// failure must not fail the next good submit.
    #[test]
    fn submit_reports_failure_and_clears_stale_banners() {
        let root = root();
        let service = CliWebService::open(&root, None).expect("web service opens");
        let error = service
            .submit("chat", "/nope-not-a-command")
            .expect_err("unknown slash must fail the receipt");
        assert_eq!(error.code, "submit-failed");
        assert!(!error.message.is_empty(), "the receipt carries the reason");
        let receipt = service
            .submit("chat", "a good prompt")
            .expect("the next submit succeeds");
        assert!(receipt.accepted);
    }

    /// Seeds one echo session root with a submitted line so the
    /// directory holds a real journal before the service opens it.
    fn seed_session(root: &Path) {
        std::fs::create_dir_all(root).expect("seed dir");
        let mut session = ChatSession::open(root, None).expect("session opens");
        session.submit_web("seed").expect("seed submits");
    }

    /// Sessions-directory discovery: two valid sessions serve by
    /// child name, a bare dir and an invalid id are skipped, and
    /// turns on one session never leak into the other.
    #[test]
    fn sessions_directory_discovers_valid_ids_only() {
        let parent = root();
        seed_session(&parent.join("alpha"));
        seed_session(&parent.join("beta"));
        std::fs::create_dir_all(parent.join("bare")).expect("bare dir");
        std::fs::create_dir_all(parent.join("bad id!").join("segments"))
            .expect("invalid id with segments");
        let service = CliWebService::open(&parent, None).expect("service opens");
        let sessions = service.list_sessions().expect("list serves");
        let ids: Vec<&str> = sessions.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, vec!["alpha", "beta"], "only valid ids serve");
        service
            .submit("alpha", "alpha fact")
            .expect("alpha submits");
        let alpha = service.state("alpha").expect("alpha state");
        assert!(
            alpha
                .transcript
                .iter()
                .any(|line| line.text.contains("alpha fact")),
            "alpha holds its turn"
        );
        let beta = service.state("beta").expect("beta state");
        assert!(
            beta.transcript
                .iter()
                .all(|line| !line.text.contains("alpha fact")),
            "beta never sees alpha's turn"
        );
        assert_eq!(alpha.id, "alpha");
        assert_eq!(beta.id, "beta");
    }

    /// Single-root mode keeps the historical `chat` id, and an
    /// empty sessions directory fails loudly instead of serving
    /// nothing.
    #[test]
    fn single_root_keeps_chat_and_empty_dir_fails() {
        let dir = root();
        let service = CliWebService::open(&dir, None).expect("service opens");
        let sessions = service.list_sessions().expect("list serves");
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "chat");
        let parent = root();
        std::fs::create_dir_all(parent.join("bare")).expect("bare dir");
        let error = match CliWebService::open(&parent, None) {
            Ok(_) => panic!("empty set fails"),
            Err(error) => error,
        };
        assert_eq!(error.code, "session-open-failed");
    }

    /// Unknown sessions error on every route — including the four
    /// new read views — without touching any journal.
    #[test]
    fn unknown_session_errors_on_every_view() {
        let dir = root();
        let service = CliWebService::open(&dir, None).expect("service opens");
        assert_eq!(service.state("nope").expect_err("state").code, "not-found");
        assert_eq!(
            service.replay("nope", None).expect_err("replay").code,
            "not-found"
        );
        assert_eq!(
            service.submit("nope", "hi").expect_err("submit").code,
            "not-found"
        );
        assert_eq!(
            service.answer("nope", "allow").expect_err("answer").code,
            "not-found"
        );
        assert_eq!(
            service.cancel("nope").expect_err("cancel").code,
            "not-found"
        );
        assert_eq!(service.diff("nope").expect_err("diff").code, "not-found");
        assert_eq!(
            service.checkpoints("nope").expect_err("checkpoints").code,
            "not-found"
        );
        assert_eq!(
            service.commands("nope").expect_err("commands").code,
            "not-found"
        );
        assert_eq!(
            service.workers("nope").expect_err("workers").code,
            "not-found"
        );
        assert_eq!(service.usage("nope").expect_err("usage").code, "not-found");
    }

    /// A decision outside allow/deny/cancel is `invalid-request` on both
    /// answer paths, before the session is touched: the page offers
    /// exactly those three, so anything else is a client mistake, not a
    /// turn outcome.
    #[test]
    fn an_unknown_decision_is_an_invalid_request() {
        let dir = root();
        let service = CliWebService::open(&dir, None).expect("service opens");
        assert_eq!(
            service.answer("chat", "maybe").expect_err("answer").code,
            "invalid-request"
        );
        let mut emitted = 0;
        let mut emit = |_: eve_web::StreamEvent| {
            emitted += 1;
            Ok(())
        };
        assert_eq!(
            service
                .answer_stream("chat", "maybe", &mut emit)
                .expect_err("stream")
                .code,
            "invalid-request"
        );
        assert_eq!(emitted, 0, "a refusal emits nothing");
    }

    /// Diff parity: a converged session reports no divergence;
    /// after `/undo` the route names the dropped pair exactly
    /// where the CLI `/diff` would.
    #[test]
    fn diff_reports_convergence_and_undo_divergence() {
        let dir = root();
        let service = CliWebService::open(&dir, None).expect("service opens");
        service.submit("chat", "hi").expect("submit succeeds");
        let report = service.diff("chat").expect("diff serves");
        assert_eq!(report.view_lines, 1);
        assert_eq!(report.journal_turns, 1);
        assert!(report.divergent.is_empty(), "converged: {report:?}");
        service.submit("chat", "/undo").expect("undo succeeds");
        let report = service.diff("chat").expect("diff serves");
        assert_eq!(report.view_lines, 0);
        assert_eq!(report.journal_turns, 1);
        assert_eq!(report.divergent.len(), 1);
        assert_eq!(report.divergent[0].index, 0);
        assert!(report.divergent[0].view.is_empty());
        assert!(
            report.divergent[0].journal.contains("echo: hi"),
            "journal side keeps the dropped line: {:?}",
            report.divergent[0]
        );
    }

    /// Checkpoints round-trip: `/checkpoint` through prompt
    /// submit, then the route lists the name (never bytes).
    #[test]
    fn checkpoints_list_names_after_slash_create() {
        let dir = root();
        let service = CliWebService::open(&dir, None).expect("service opens");
        service.submit("chat", "first").expect("submit succeeds");
        let empty = service.checkpoints("chat").expect("checkpoints serve");
        assert!(empty.checkpoints.is_empty());
        service
            .submit("chat", "/checkpoint safe")
            .expect("checkpoint succeeds");
        service
            .submit("chat", "/checkpoint earlier")
            .expect("checkpoint succeeds");
        let list = service.checkpoints("chat").expect("checkpoints serve");
        assert_eq!(
            list.checkpoints,
            vec!["earlier".to_string(), "safe".to_string()]
        );
    }

    /// Commands parity: the route carries the registry's
    /// session-visible specs — names, hints, and markers — while
    /// argv-only commands stay absent.
    #[test]
    fn commands_match_session_specs_without_argv_only() {
        let dir = root();
        let service = CliWebService::open(&dir, None).expect("service opens");
        let list = service.commands("chat").expect("commands serve");
        assert!(!list.commands.is_empty());
        let names: Vec<&str> = list
            .commands
            .iter()
            .map(|command| command.name.as_str())
            .collect();
        assert!(names.contains(&"diff"), "session commands listed");
        assert!(names.contains(&"help"), "help listed");
        assert!(
            !names.contains(&"plugin"),
            "argv-only plugin management stays out: {names:?}"
        );
        assert!(
            !names.contains(&"login"),
            "argv-only login stays out: {names:?}"
        );
        let diff = list
            .commands
            .iter()
            .find(|command| command.name == "diff")
            .expect("diff row");
        assert_eq!(diff.category, "navigation");
        assert_eq!(diff.surface, "session");
        assert_eq!(diff.trust, "builtin");
        assert!(!diff.destructive);
        let policy = list
            .commands
            .iter()
            .find(|command| command.name == "policy")
            .expect("policy row");
        assert_eq!(policy.argument_hint, "[allow|ask|deny]");
        assert_eq!(policy.trust, "approval");
        assert!(policy.destructive);
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted, "canonically ordered");
    }

    /// A streamed turn reports the view as the provider writes it, not
    /// once at the end, and the frames rebuild the turn's own lines exactly
    /// once — a provider retry clears the line instead of leaving two
    /// copies of it on screen.
    #[test]
    fn a_streamed_turn_reports_deltas_before_it_settles() {
        let base = serve_usage_turns(vec![("streamed reply".to_string(), 4, 6)]);
        let dir = root();
        let service =
            CliWebService::open(&dir, Some(live_on("gpt-4o-mini", &base))).expect("opens");
        // The view's tail before the turn: a turn streams the lines it
        // produces, not the transcript already on screen.
        let before = service
            .lock("chat")
            .expect("session lock")
            .view
            .lines()
            .len();
        let mut events: Vec<eve_web::StreamEvent> = Vec::new();
        let receipt = {
            let mut sink = |event: eve_web::StreamEvent| {
                events.push(event);
                Ok(())
            };
            service.submit_stream("chat", "a streamed line", &mut sink)
        };
        let receipt = receipt.expect("a settled turn returns its receipt");
        assert!(receipt.accepted, "{receipt:?}");
        assert!(
            !events.is_empty(),
            "a turn that produced output streamed it, not just the receipt"
        );
        let streamed: String = events
            .iter()
            .filter_map(|event| match event {
                eve_web::StreamEvent::Text { delta, .. } => Some(delta.clone()),
                _ => None,
            })
            .collect();
        assert!(
            streamed.contains("streamed"),
            "the assistant text reached the client: {streamed:?}"
        );
        let session = service.lock("chat").expect("session lock");
        let mut rebuilt: Vec<String> = Vec::new();
        for event in &events {
            match event {
                eve_web::StreamEvent::Line { text, .. } => rebuilt.push(text.clone()),
                eve_web::StreamEvent::Text { delta, .. } => match rebuilt.last_mut() {
                    Some(last) => last.push_str(delta),
                    None => rebuilt.push(delta.clone()),
                },
                eve_web::StreamEvent::Reset { .. } => {
                    if let Some(last) = rebuilt.last_mut() {
                        last.clear();
                    }
                }
                _ => {}
            }
        }
        let expected: Vec<String> = session
            .view
            .lines()
            .iter()
            .skip(before)
            .map(|line| line.text.clone())
            .collect();
        assert_eq!(
            rebuilt, expected,
            "the frames rebuild the turn's own lines exactly once"
        );
    }

    /// A provider that never answers, so a turn stays in flight until it is
    /// cancelled: the HTTP request is accepted and then the connection is
    /// held open, which is what a real provider looks like between tokens.
    fn serve_stalled_provider() -> String {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds");
        let base = format!("http://{}/", listener.local_addr().expect("addr"));
        std::thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                // Read the request, answer nothing, and hold the socket: the
                // turn waits here until its cancel closes it.
                let mut head = Vec::new();
                let mut buf = [0u8; 4096];
                while !head.windows(4).any(|window| window == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(count) => head.extend_from_slice(&buf[..count]),
                    }
                }
                let _ =
                    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n");
                let _ = stream.flush();
                // Park until the client goes away.
                let mut sink = [0u8; 64];
                while let Ok(count) = stream.read(&mut sink) {
                    if count == 0 {
                        break;
                    }
                }
            }
        });
        base
    }

    /// A session a turn owns is listed *busy* rather than failing the
    /// whole list: the tab bar needs every session, and one running turn
    /// must not make the other tabs disappear. The summary says only that
    /// it is busy, because reading a phase would need the lock the turn
    /// holds -- and the readable session is unaffected.
    #[test]
    fn a_busy_session_is_listed_as_busy_without_hiding_the_others() {
        let dir = root();
        let service = CliWebService::open(&dir, None).expect("opens");
        service
            .submit("chat", "a line in the served session")
            .expect("a turn runs");
        // A second session under the same sessions root, so the list has
        // something to keep serving.
        let other = root();
        {
            let mut second = CliWebService::open(&other, None).expect("second session opens");
            second
                .submit("chat", "a line in the other session")
                .expect("second turn runs");
        }
        drop(service);
        let sessions_root = dir.parent().expect("a parent").join("sessions-root");
        let busy_id = "alpha";
        let free_id = "beta";
        for (id, source) in [(busy_id, &dir), (free_id, &other)] {
            let _ = std::fs::remove_dir_all(sessions_root.join(id));
            std::fs::create_dir_all(sessions_root.join(id)).expect("child");
            for entry in std::fs::read_dir(source).expect("source reads") {
                let entry = entry.expect("entry");
                let name = entry.file_name();
                if name.to_string_lossy().ends_with(".lock") {
                    continue;
                }
                copy_tree(&entry.path(), &sessions_root.join(id).join(name));
            }
        }
        let service = CliWebService::open(&sessions_root, None).expect("sessions root opens");
        // `alpha` is the one whose journal the loop will own while a turn
        // runs; hold its session lock the way a streaming turn does.
        let held = service
            .sessions
            .get(busy_id)
            .expect("alpha")
            .lock()
            .expect("a turn owns alpha");
        let listed = service.list_sessions().expect("the list is served");
        let busy = listed
            .iter()
            .find(|summary| summary.id == busy_id)
            .expect("alpha is listed");
        assert_eq!(busy.phase, "busy", "the busy session says so: {busy:?}");
        assert_eq!(busy.status, "session busy", "{busy:?}");
        assert_eq!(
            busy.high_water, None,
            "a busy session's mark is unread: {busy:?}"
        );
        let free = listed
            .iter()
            .find(|summary| summary.id == free_id)
            .expect("beta is still listed while alpha is busy");
        assert_ne!(free.phase, "busy", "the idle session is served: {free:?}");
        drop(held);
        let listed = service.list_sessions().expect("the list is served");
        let now_free = listed
            .iter()
            .find(|summary| summary.id == busy_id)
            .expect("alpha is listed");
        assert_ne!(
            now_free.phase, "busy",
            "and alpha reads normally once its turn ends: {now_free:?}"
        );
    }

    fn copy_tree(from: &Path, to: &Path) {
        if from.is_dir() {
            std::fs::create_dir_all(to).expect("dir");
            for entry in std::fs::read_dir(from).expect("reads") {
                let entry = entry.expect("entry");
                copy_tree(&entry.path(), &to.join(entry.file_name()));
            }
        } else {
            std::fs::copy(from, to).expect("copy");
        }
    }

    /// A closed stream is the cancel. While a turn streams on its own
    /// connection the daemon cannot be asked twice, so the client going away
    /// is the only signal that can reach the round in flight — and the turn
    /// must stop, journal nothing, and leave the session usable. This is the
    /// policy the 2026-09-27 busy decision is re-opened into: reads and the
    /// cancel route keep answering busy; a running turn is stopped by
    /// closing its stream.
    #[test]
    fn a_closed_stream_cancels_the_turn_in_flight() {
        let base = serve_stalled_provider();
        let dir = root();
        let service = CliWebService::open(
            &dir,
            Some(live_on_with_idle(
                "gpt-4o-mini",
                &base,
                std::time::Duration::from_millis(300),
            )),
        )
        .expect("opens");
        let started = std::time::Instant::now();
        let mut frames = 0_u32;
        let receipt = {
            // The client reads the first frame and then goes away, exactly
            // as a browser whose Cancel button aborted the fetch.
            let mut sink = |event: eve_web::StreamEvent| {
                if let eve_web::StreamEvent::Text { .. } = event {
                    frames += 1;
                }
                Err(eve_web::StreamSinkClosed)
            };
            service.submit_stream("chat", "a turn nobody watches", &mut sink)
        };
        // A cancelled round is its own outcome, not a `submit-failed`: the
        // transport has to be able to say "cancelled" to the page, because
        // the operator who pressed stop was not told the provider failed.
        let failure = receipt.expect_err("a cancelled round reports the stop");
        assert_eq!(failure.code, "turn-cancelled", "{failure:?}");
        assert!(
            failure.message.contains("cancelled"),
            "the detail says so too: {failure:?}"
        );
        let session = service.lock("chat").expect("session lock");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "the stalled round was cancelled rather than waited out: {:?}",
            started.elapsed()
        );
        let lines: Vec<&str> = session
            .view
            .lines()
            .iter()
            .map(|line| line.text.as_str())
            .collect();
        assert!(
            !lines
                .iter()
                .any(|line| line.contains("a turn nobody watches") && line.starts_with("you:")),
            "a cancelled turn journaled no user line: {lines:?}"
        );
        let banner = session.view.banner().map(|banner| match banner {
            eve_frontend::view::Banner::Cancelled(text) => format!("cancelled: {text}"),
            eve_frontend::view::Banner::Error(text) => format!("error: {text}"),
        });
        match &banner {
            Some(banner) if banner.starts_with("cancelled") => {}
            other => panic!("the round reads as cancelled, not a failure: {other:?}"),
        }
    }

    /// The lock policy, pinned: an Ask is what a turn *returns*, so the
    /// session is idle and unlocked while one waits — which is why the
    /// answer route can take the blocking lock without ever waiting for it.
    /// Answering then owns the session for as long as the chain it unblocked
    /// runs, reports that chain over the stream, and a closed stream stops
    /// it. Both halves are here: the answer settles inside a budget with no
    /// turn running, and the chain's text arrives as frames.
    #[test]
    fn a_pending_approval_is_answered_from_the_stream_and_settles_it() {
        let dir = root();
        let mut service = CliWebService::open(&dir, None).expect("opens");
        // A destructive call under an ask-first policy parks an approval: the
        // turn has returned, so the session is free. The edited file lives
        // outside the session root, whose quota walk refuses foreign files.
        let project = root();
        let target = project.join("approved.txt");
        std::fs::write(&target, "before\n").expect("fixture file");
        service
            .submit_stream("chat", "/policy ask", &mut |_| Ok(()))
            .expect("the policy line is accepted");
        let _ = service.submit_stream(
            "chat",
            &format!("/edit {} :: before :: after", target.display()),
            &mut |_| Ok(()),
        );
        {
            let session = service.lock("chat").expect("session lock");
            assert!(
                session.view.permission().is_some(),
                "the call is waiting for an approval"
            );
        }
        let started = std::time::Instant::now();
        let mut events: Vec<eve_web::StreamEvent> = Vec::new();
        let receipt = {
            let mut sink = |event: eve_web::StreamEvent| {
                events.push(event);
                Ok(())
            };
            service.answer_stream("chat", "allow", &mut sink)
        };
        let receipt = receipt.expect("an answer settles");
        assert!(receipt.accepted, "{receipt:?}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "answering a pending approval does not wait for a turn: {:?}",
            started.elapsed()
        );
        let session = service.lock("chat").expect("session lock");
        assert!(
            session.view.permission().is_none(),
            "the approval is gone once answered"
        );
        // The answer dispatched the call: the frames reported the lines the
        // settlement painted, and the call itself ran.
        let frames: Vec<String> = events
            .iter()
            .filter_map(|event| match event {
                eve_web::StreamEvent::Line { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert!(
            !frames.is_empty(),
            "the settled call is reported over the stream: {frames:?}"
        );
        let after = std::fs::read_to_string(&target).expect("the file the call edited");
        assert_eq!(after, "after\n", "the approved call ran");
    }

    /// The answer's verdict is its own. An operator can submit a line
    /// while an Ask is pending -- the page leaves its box enabled -- and
    /// that refusal leaves a banner; answering afterwards runs the approved
    /// call, so reporting the stale banner would tell the operator their
    /// call failed while their edit sat applied on disk.
    #[test]
    fn an_answer_does_not_report_an_earlier_refusal() {
        let dir = root();
        let mut service = CliWebService::open(&dir, None).expect("opens");
        let project = root();
        let target = project.join("approved-after-refusal.txt");
        std::fs::write(&target, "before\n").expect("fixture file");
        service
            .submit_stream("chat", "/policy ask", &mut |_| Ok(()))
            .expect("the policy line is accepted");
        let _ = service.submit_stream(
            "chat",
            &format!("/edit {} :: before :: after", target.display()),
            &mut |_| Ok(()),
        );
        {
            let session = service.lock("chat").expect("session lock");
            assert!(session.view.permission().is_some(), "an Ask is pending");
        }
        // A second line while the Ask is pending is refused, and leaves a
        // banner that is not this answer's.
        let refused = service
            .submit_stream("chat", "a line nobody may send yet", &mut |_| Ok(()))
            .expect_err("a second line is refused while an approval is pending");
        assert_eq!(refused.code, "submit-failed", "{refused:?}");

        let mut events: Vec<eve_web::StreamEvent> = Vec::new();
        let receipt = {
            let mut sink = |event: eve_web::StreamEvent| {
                events.push(event);
                Ok(())
            };
            service.answer_stream("chat", "allow", &mut sink)
        };
        let receipt = receipt.expect("the answer succeeds");
        assert!(receipt.accepted, "{receipt:?}");
        assert_eq!(
            std::fs::read_to_string(&target).expect("the approved file"),
            "after\n",
            "the approved call ran"
        );
        // No frame carries the earlier refusal as this answer's failure.
        let failures: Vec<String> = events
            .iter()
            .filter_map(|event| match event {
                eve_web::StreamEvent::Failed { message, .. } => Some(message.clone()),
                _ => None,
            })
            .collect();
        assert!(
            failures.is_empty(),
            "an earlier refusal is not this answer's failure: {failures:?}"
        );
    }

    /// A cancel must not poison the session whatever the next line is.
    /// The clears live where a turn begins, and a `/`-prefixed line never
    /// reaches `submit` -- so a slash line submitted right after a stop has
    /// to clear the cancels too, or the loop latch the stop set refuses the
    /// dispatch it queues. This pins that half: the slash line after a
    /// cancelled turn is journaled and served, not refused.
    #[test]
    fn a_slash_line_after_a_cancelled_turn_is_not_refused_by_it() {
        let base = serve_stalled_provider();
        let dir = root();
        let service = CliWebService::open(
            &dir,
            Some(live_on_with_idle(
                "gpt-4o-mini",
                &base,
                std::time::Duration::from_millis(300),
            )),
        )
        .expect("opens");
        {
            let mut gone = |_event: eve_web::StreamEvent| Err(eve_web::StreamSinkClosed);
            service.submit_stream("chat", "a turn to cancel", &mut gone);
        }
        drop(service);
        // A session whose provider is the echo one, so the slash line's own
        // work is not waiting on a stalled provider.
        let service = CliWebService::open(&dir, None).expect("reopens without a provider");
        let mut events: Vec<eve_web::StreamEvent> = Vec::new();
        {
            let mut sink = |event: eve_web::StreamEvent| {
                events.push(event);
                Ok(())
            };
            service
                .submit_stream("chat", "/checkpoint after-cancel", &mut sink)
                .expect("a slash line after a cancel is served");
        }
        let session = service.lock("chat").expect("session lock");
        assert!(
            session
                .checkpoint_names()
                .contains(&"after-cancel".to_string()),
            "the slash command did its work: {:?}",
            session.checkpoint_names()
        );
        let banner = session.view.banner().map(|banner| format!("{banner:?}"));
        match &banner {
            Some(banner) if banner.contains("Cancelled") => {
                panic!("the stale latch refused the slash line: {banner}")
            }
            _ => {}
        }
        drop(session);
        // And the line is durable, not just served.
        assert!(
            dir.join("checkpoints/after-cancel").is_dir(),
            "the checkpoint landed on disk"
        );
        let _ = events;
    }

    /// A cancel must not poison the session: the flag that ended one turn
    /// used to stay set, so the next turn started cancelled and failed
    /// before it made a request. Every turn now starts with a fresh one.
    #[test]
    fn a_cancelled_turn_leaves_the_next_one_able_to_run() {
        let base = serve_stalled_provider();
        let dir = root();
        let service = CliWebService::open(
            &dir,
            Some(live_on_with_idle(
                "gpt-4o-mini",
                &base,
                std::time::Duration::from_millis(300),
            )),
        )
        .expect("opens");
        {
            let mut gone = |_event: eve_web::StreamEvent| Err(eve_web::StreamSinkClosed);
            service.submit_stream("chat", "a turn to cancel", &mut gone);
        }
        // The first service still owns the session's kernel lock; the next
        // one opens after it is gone, exactly as a restart would.
        drop(service);
        // A provider that answers immediately, so the second turn must reach
        // the wire and come back with text.
        let next = serve_usage_turns(vec![("the next turn".to_string(), 3, 5)]);
        let service =
            CliWebService::open(&dir, Some(live_on("gpt-4o-mini", &next))).expect("reopens");
        let mut events: Vec<eve_web::StreamEvent> = Vec::new();
        {
            let mut sink = |event: eve_web::StreamEvent| {
                events.push(event);
                Ok(())
            };
            service
                .submit_stream("chat", "the next line", &mut sink)
                .expect("the next turn runs");
        }
        let streamed: String = events
            .iter()
            .filter_map(|event| match event {
                eve_web::StreamEvent::Text { delta, .. } => Some(delta.clone()),
                _ => None,
            })
            .collect();
        assert!(
            streamed.contains("the next turn"),
            "the next turn is not born cancelled: {streamed:?}"
        );
    }

    /// Serves scripted text turns with usage, one per connection. Each
    /// scripted reply arrives as one provider frame, so a turn produces one
    /// delta.
    fn serve_usage_turns(turns: Vec<(String, u64, u64)>) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds");
        let base = format!("http://{}/", listener.local_addr().expect("addr"));
        std::thread::spawn(move || {
            for (text, prompt, completion) in turns {
                let (mut stream, _) = listener.accept().expect("accepts");
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                while !raw.windows(4).any(|window| window == b"\r\n\r\n") {
                    let count = stream.read(&mut buf).expect("reads");
                    if count == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..count]);
                }
                let body = format!(
                    "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{text}\"}},\"finish_reason\":null}}]}}\n\n\
                     data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":{prompt},\"completion_tokens\":{completion},\"total_tokens\":{}}}}}\n\n\
                     data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\n\
                     data: [DONE]\n\n",
                    prompt + completion
                );
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).expect("responds");
            }
        });
        base
    }

    /// A live provider with a chosen idle timeout, so a test can make a
    /// stalled provider give up quickly instead of waiting the 30s default.
    fn live_on_with_idle(model: &str, base_url: &str, idle: std::time::Duration) -> LiveProvider {
        let mut config = eve_provider::ProviderConfig::new(base_url, "k", model);
        config.idle_timeout = idle;
        LiveProvider {
            name: "mock".to_string(),
            model: model.to_string(),
            adapter: eve_provider::OpenAiAdapter::new(&config).expect("mock config"),
        }
    }

    fn live_on(model: &str, base_url: &str) -> LiveProvider {
        LiveProvider {
            name: "mock".to_string(),
            model: model.to_string(),
            adapter: eve_provider::OpenAiAdapter::new(&eve_provider::ProviderConfig::new(
                base_url, "k", model,
            ))
            .expect("mock config"),
        }
    }

    /// Usage accumulation: two billed turns sum tokens, attempts,
    /// and cost through the shared `eve usage` reader; an
    /// unpriced model yields null cost with the turns counted,
    /// never a zero that would read as free.
    #[test]
    fn usage_sums_billed_turns_and_marks_unpriced() {
        let base = serve_usage_turns(vec![("one".to_string(), 11, 7), ("two".to_string(), 5, 3)]);
        let dir = root();
        let service =
            CliWebService::open(&dir, Some(live_on("gpt-4o-mini", &base))).expect("opens");
        service.submit("chat", "first").expect("first submits");
        service.submit("chat", "second").expect("second submits");
        let summary = service.usage("chat").expect("usage serves");
        assert_eq!(summary.turns, 2);
        assert_eq!(summary.prompt_tokens, 16);
        assert_eq!(summary.completion_tokens, 10);
        assert_eq!(summary.total_tokens, 26);
        assert_eq!(summary.attempts, 2);
        assert_eq!(summary.unpriced_turns, 0);
        assert_eq!(summary.skipped, 0);
        assert_eq!(summary.pricing_version, eve_provider::PRICING_VERSION);
        let priced = |prompt: u64, completion: u64| {
            eve_provider::cost_estimate_usd_micro(
                "gpt-4o-mini",
                &eve_provider::Usage {
                    prompt_tokens: prompt,
                    completion_tokens: completion,
                    total_tokens: prompt + completion,
                },
            )
            .expect("static row prices the fixture model")
        };
        assert_eq!(summary.cost_usd_micro, Some(priced(11, 7) + priced(5, 3)));

        let base = serve_usage_turns(vec![("one".to_string(), 11, 7)]);
        let dir = root();
        let service = CliWebService::open(&dir, Some(live_on("m1", &base))).expect("opens");
        service.submit("chat", "first").expect("first submits");
        let summary = service.usage("chat").expect("usage serves");
        assert_eq!(summary.turns, 1);
        assert_eq!(summary.cost_usd_micro, None);
        assert_eq!(summary.unpriced_turns, 1);
    }

    /// `transcript` is "the tail of the view's lines, at most
    /// [`MAX_TRANSCRIPT_LINES`] entries", with `transcript_truncated`
    /// saying whether it is a window. The windowing had no fixture:
    /// nothing drove a long session through the service and counted what
    /// came back.
    ///
    /// The bound is what keeps a long session finite. The view grows
    /// without limit — every streamed token appends — and the page used
    /// to clone and re-serialize all of it on every poll, so both the
    /// response size and the daemon's per-request work grew with the
    /// session. The *tail* is the half that is easy to get wrong the
    /// other way: keeping the oldest lines and dropping the newest would
    /// leave a client looking at a window that still claims to be
    /// current.
    ///
    /// The lines go straight onto the view rather than through
    /// `submit`. The windowing is index arithmetic over `view.lines()`,
    /// and driving it with real turns cost six and a half minutes for
    /// the same assertions — a fixture that slow stops being run, which
    /// makes it worse than none.
    ///
    /// The boundary is read out of the view rather than predicted from
    /// a count of what the fixture believes it pushed. A fresh session
    /// already carries a status header, and a draft that computed the
    /// boundary arithmetically produced three wrong numbers in a row
    /// before it was fixed.
    #[test]
    fn the_transcript_window_keeps_the_tail_and_says_so() {
        let dir = root();
        let service = CliWebService::open(&dir, None).expect("web service opens");
        let mut session = service
            .try_lock("chat")
            .expect("the session opens and is idle");

        // A session short enough to fit is served whole, and is not a
        // window: `truncated` reports lines dropped, not lines present.
        for line in 0..4 {
            session.view.push_user(&format!("seed-{line}"));
        }
        let seeded = session.view.lines().len();
        let short = CliWebService::state_locked("chat", &session);
        assert_eq!(
            short.transcript.len(),
            seeded,
            "a short session is served whole, header lines included"
        );
        assert!(
            !short.transcript_truncated,
            "and is not reported as a window: nothing was dropped"
        );

        // Grow past the cap. The served transcript is exactly the window
        // however long the view grew, and the client is told it is a
        // window so it knows older lines live in the journal route.
        for line in 0..(eve_web::MAX_TRANSCRIPT_LINES + 25) {
            session.view.push_user(&format!("flood-{line}"));
        }
        let view_len = session.view.lines().len();
        assert!(
            view_len > eve_web::MAX_TRANSCRIPT_LINES,
            "the fixture overflows the window"
        );
        let boundary = session.view.lines()[view_len - eve_web::MAX_TRANSCRIPT_LINES]
            .text
            .clone();
        let newest = session.view.lines()[view_len - 1].text.clone();

        let windowed = CliWebService::state_locked("chat", &session);
        assert_eq!(
            windowed.transcript.len(),
            eve_web::MAX_TRANSCRIPT_LINES,
            "the served transcript is exactly the window, however long the \
             session grew"
        );
        assert!(
            windowed.transcript_truncated,
            "and the client is told it is a window rather than the whole \
             history"
        );
        assert_eq!(
            windowed
                .transcript
                .first()
                .expect("the window is not empty")
                .text,
            boundary,
            "the window starts exactly where the dropped prefix ends"
        );
        assert_eq!(
            windowed
                .transcript
                .last()
                .expect("the window is not empty")
                .text,
            newest,
            "and ends at the newest line, so the window is a tail"
        );
        assert!(
            !windowed
                .transcript
                .iter()
                .any(|line| line.text == view_len.to_string()),
            "and no interior line is presented as an endpoint"
        );
    }

    /// The list reports a session a turn owns as `busy` rather than
    /// failing the list or hiding it, and nothing exercised that.
    ///
    /// It is load-bearing in both directions. A busy session *omitted*
    /// from the list looks to the tab bar exactly like data loss — the
    /// session is still on disk and the user has no way to tell. And one
    /// running turn must not make the other sessions disappear either,
    /// which is why `WouldBlock` degrades that one row instead of
    /// failing the whole call.
    ///
    /// Busy also says only what is knowable. Reading a phase or a
    /// high-water mark needs the lock the turn holds, so `busy_summary`
    /// reports neither rather than guessing — a fabricated phase is one
    /// nobody could prove.
    ///
    /// Poisoned is the case that must *not* degrade to busy: a poisoned
    /// lock is a defect, and reporting it as a running turn would hide
    /// that behind a plausible-looking row. "Never guessed" and "never
    /// hidden" are different requirements and only one of them is
    /// satisfied by the busy row, so the two are pinned separately.
    #[test]
    fn the_list_reports_a_busy_session_without_hiding_it() {
        let dir = root();
        let service = CliWebService::open(&dir, None).expect("web service opens");

        // Idle: every session is listed with a readable phase.
        let idle = service.list_sessions().expect("the list serves");
        assert!(!idle.is_empty(), "the session is listed while idle");
        let row = idle.first().expect("at least one row");
        assert_eq!(row.id, "chat", "the fixture session is listed");
        assert_ne!(
            row.phase, "busy",
            "an idle session is not reported busy, and its phase is read"
        );

        // Contended: the same session, with the lock held by "a turn".
        let held = service
            .try_lock("chat")
            .expect("the fixture takes the session lock");
        let busy = service
            .list_sessions()
            .expect("a busy row does not fail the list");
        assert_eq!(
            busy.len(),
            idle.len(),
            "a busy session replaces its row rather than disappearing or \
             being added alongside"
        );
        let row = busy.first().expect("the row is still listed");
        assert_eq!(row.id, "chat", "a busy session is still listed, not hidden");
        assert_eq!(row.phase, "busy", "and is reported busy rather than read");
        assert_eq!(
            row.high_water, None,
            "with no high-water mark, because reading one needs the lock the \
             turn holds and a guessed value would be one nobody could prove"
        );

        // Releasing the lock restores the real phase, so busy is a
        // property of contention rather than a sticky label.
        drop(held);
        let recovered = service.list_sessions().expect("the list serves");
        assert_ne!(
            recovered.first().expect("a row").phase,
            "busy",
            "once the turn finishes the real phase is read again"
        );
    }

    /// A `DiffReport` "carries at most the first two divergent pairs,
    /// matching the CLI `/diff` report cap" — and that cap had no
    /// fixture. Every existing diff test produces at most one divergence,
    /// so the bound was never reached, let alone checked.
    ///
    /// It matters because the count is small enough to look like a
    /// formality and the report is served as a bounded JSON projection.
    /// Dropping `divergent.len() >= 2` would leave every assertion
    /// passing while a badly-diverged session returned one pair per
    /// mismatched line.
    ///
    /// Several divergences are built by adding assistant lines that exist
    /// only in the view. The journal is replayed from disk and the view
    /// is the live projection, so lines pushed straight onto the view are
    /// exactly the divergence `/diff` exists to report, and four of them
    /// sit well past a cap of two.
    ///
    /// The counts are the other half: `view_lines` and `journal_turns`
    /// report the true totals rather than being clipped alongside the
    /// pairs, so a client learns the scale of the divergence even when it
    /// is not shown all of it.
    #[test]
    fn a_diff_reports_at_most_two_divergent_pairs() {
        let dir = root();
        let service = CliWebService::open(&dir, None).expect("web service opens");

        // One real turn, so the journal holds a message to align against.
        service.submit("chat", "one").expect("the turn submits");
        // Converged to begin with, checked before the view is disturbed.
        assert!(
            service
                .diff("chat")
                .expect("the report is served")
                .divergent
                .is_empty(),
            "a converged session has no divergence to report"
        );
        {
            let mut session = service.try_lock("chat").expect("the session is idle");
            // Four assistant lines the journal never saw.
            for n in 0..4 {
                session.view.begin_assistant();
                session.view.append_chunk(&format!("view-only-{n}"));
            }
        }
        // The guard is released before the report is asked for: a session
        // a turn owns answers `session-busy` rather than its diff.
        let report = service.diff("chat").expect("the report is served");
        assert_eq!(
            report.divergent.len(),
            2,
            "the report carries at most the first two divergent pairs,              whatever the divergence: got {report:?}"
        );
        // The pairs are the *first* two, in index order, not an arbitrary
        // two.
        let indexes: Vec<u64> = report.divergent.iter().map(|pair| pair.index).collect();
        println!(
            "PROBE view={} journal={} indexes={:?} first_pair={:?}",
            report.view_lines,
            report.journal_turns,
            indexes,
            report.divergent.first()
        );
        // The turn's own reply sits at index 0 and matches, so the
        // view-only lines diverge from index 1 onward.
        assert_eq!(
            indexes,
            vec![1, 2],
            "and they are the first two divergent indices, in order: \
             {indexes:?}"
        );
        assert_eq!(
            indexes[0] + 1,
            indexes[1],
            "consecutive, so the cap cut a run rather than sampling it"
        );
        let first = &report.divergent[0];
        assert!(
            first.view.contains("view-only-0") && first.journal.is_empty(),
            "and the pair carries the view text against an empty journal \
             side: {first:?}"
        );

        // The counts are not clipped alongside the pairs: the client
        // learns the scale even when it is not shown all of it.
        assert_eq!(
            report.view_lines, 5,
            "the view count is the true total (one reply plus four \
             view-only lines), not the capped pair count"
        );
        assert_eq!(report.journal_turns, 1, "and the journal count likewise");
        assert!(
            report.view_lines > report.journal_turns,
            "which is the divergence the two clipped pairs were reporting"
        );
    }
}

pub fn run(root: &Path, live: Option<LiveProvider>, port: u16) -> ! {
    let service = match CliWebService::open(root, live) {
        Ok(service) => service,
        Err(error) => {
            eprintln!("web session failed: {error}");
            std::process::exit(1);
        }
    };
    let workbench = eve_web::Workbench::new(service);
    match workbench.bind(port) {
        Ok((port, listener)) => {
            println!("Eve web workbench: http://127.0.0.1:{port}/");
            workbench.serve(listener);
        }
        Err(error) => {
            eprintln!("web workbench failed: {error}");
            std::process::exit(1);
        }
    }
    std::process::exit(0)
}
