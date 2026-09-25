//! Local web-workbench process wiring.
//!
//! The browser is only a projection. This adapter owns the existing
//! `ChatSession` and translates its plain view/journal state into the
//! transport-neutral `eve-web` service contract.

use crate::session::{ChatSession, LiveProvider};
use eve_web::{
    view::Role, CommandReceipt, PendingApproval, ReplayPage, ServiceError, SessionEvent,
    SessionService, SessionState, SessionSummary, ToolState, TranscriptLine,
};
use std::path::Path;
use std::sync::Mutex;

pub struct CliWebService {
    session: Mutex<ChatSession>,
}

impl CliWebService {
    pub fn open(root: &Path, live: Option<LiveProvider>) -> Result<Self, ServiceError> {
        let session = ChatSession::open(root, live.clone())
            .map_err(|error| ServiceError::new("session-open-failed", error))?;
        Ok(Self {
            session: Mutex::new(session),
        })
    }

    fn state_locked(session: &ChatSession) -> SessionState {
        let status = session
            .view
            .status()
            .map(|status| status.line())
            .unwrap_or_default();
        let phase = session
            .view
            .status()
            .map(|status| status.phase.clone())
            .unwrap_or_else(|| "unknown".to_string());
        let high_water = session.high_water();
        let transcript = session
            .view
            .lines()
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
            id: "chat".to_string(),
            high_water,
            status,
            phase,
            pending_approval,
            transcript,
            tools,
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
    fn list_sessions(&self) -> Result<Vec<SessionSummary>, ServiceError> {
        let session = self
            .session
            .lock()
            .map_err(|_| ServiceError::new("session-lock-failed", "web session lock poisoned"))?;
        let state = Self::state_locked(&session);
        Ok(vec![SessionSummary {
            id: state.id,
            high_water: state.high_water,
            phase: state.phase,
            status: state.status,
        }])
    }

    fn replay(&self, session_id: &str, after: Option<u64>) -> Result<ReplayPage, ServiceError> {
        if session_id != "chat" {
            return Err(ServiceError::new("not-found", "unknown session"));
        }
        let state = self
            .session
            .lock()
            .map_err(|_| ServiceError::new("session-lock-failed", "web session lock poisoned"))?;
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
        if session != "chat" {
            return Err(ServiceError::new("not-found", "unknown session"));
        }
        let session = self
            .session
            .lock()
            .map_err(|_| ServiceError::new("session-lock-failed", "web session lock poisoned"))?;
        Ok(Self::state_locked(&session))
    }

    fn submit(&self, session: &str, text: &str) -> Result<CommandReceipt, ServiceError> {
        if session != "chat" {
            return Err(ServiceError::new("not-found", "unknown session"));
        }
        let mut session = self
            .session
            .lock()
            .map_err(|_| ServiceError::new("session-lock-failed", "web session lock poisoned"))?;
        session
            .submit_web(text)
            .map_err(|detail| ServiceError::new("submit-failed", detail))?;
        Ok(Self::receipt(&session, "queued"))
    }

    fn answer(&self, session: &str, decision: &str) -> Result<CommandReceipt, ServiceError> {
        if session != "chat" {
            return Err(ServiceError::new("not-found", "unknown session"));
        }
        let mut session = self
            .session
            .lock()
            .map_err(|_| ServiceError::new("session-lock-failed", "web session lock poisoned"))?;
        let accepted = matches!(decision, "allow" | "deny" | "cancel");
        if !accepted {
            return Err(ServiceError::new(
                "invalid-request",
                "decision must be allow, deny, or cancel",
            ));
        }
        session.answer_web(decision);
        Ok(Self::receipt(&session, "answered"))
    }

    fn cancel(&self, session: &str) -> Result<CommandReceipt, ServiceError> {
        if session != "chat" {
            return Err(ServiceError::new("not-found", "unknown session"));
        }
        let mut session = self
            .session
            .lock()
            .map_err(|_| ServiceError::new("session-lock-failed", "web session lock poisoned"))?;
        session.agent_loop_cancel();
        Ok(Self::receipt(&session, "cancelled"))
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
    fn replay_uses_the_post_fallback_session_root() {
        let root = root();
        let service = CliWebService::open(&root, None).expect("web service opens");
        {
            let mut session = service.session.lock().expect("session lock");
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
                error.contains("live session recovered"),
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
            let mut session = service.session.lock().expect("session lock");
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
            let mut session = service.session.lock().expect("session lock");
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
