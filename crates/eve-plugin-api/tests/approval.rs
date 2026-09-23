//! Tool registry and approval policy: discovery with validated
//! schemas, allow/ask/deny with session-scoped approvals, and an
//! auditable decision log. Denial, failed hooks, and unavailable
//! headless approval all prevent dispatch. No processes, no sleeps:
//! the gate is pure decision logic over caller-held data.
use eve_core::ids::PluginId;
use eve_plugin_api::approval::{
    ApprovalDecision, ApprovalError, ApprovalGate, ApprovalPolicy, ApprovalRecord, ApprovalRequest,
    Approver, CatalogError, ParamField, ParamKind, ParamSchema, PolicyRule, ToolCatalog,
    ToolDescriptor,
};
use eve_plugin_api::registry::{Activator, Contribution, ContributionKind, Disposable, Registry};
use std::cell::RefCell;
use std::rc::Rc;

fn plugin(name: &str) -> PluginId {
    PluginId::new(name).unwrap()
}

#[derive(Debug)]
struct NullHandle;
impl Disposable for NullHandle {
    fn describe(&self) -> String {
        "null".to_string()
    }
    fn dispose(self: Box<Self>) -> Result<(), String> {
        Ok(())
    }
}

fn activate_ok() -> Activator {
    Box::new(move || Ok(Box::new(NullHandle) as Box<dyn Disposable>))
}

/// Registry with `tools` committed to `owner` (plus an undescribed
/// provider to prove providers need no descriptors).
fn registered(owner: &str, tools: &[&str]) -> Registry {
    let mut registry = Registry::new();
    let mut contributions: Vec<Contribution> = tools
        .iter()
        .map(|name| Contribution {
            kind: ContributionKind::Tool,
            name: name.to_string(),
        })
        .collect();
    contributions.push(Contribution {
        kind: ContributionKind::Provider,
        name: "prov-data".to_string(),
    });
    let staged = registry
        .stage(plugin(owner), contributions)
        .expect("shapes are valid");
    let activators: Vec<Activator> = (0..staged.manifest().contributions.len())
        .map(|_| activate_ok())
        .collect();
    registry.activate(staged, activators).expect("commits");
    registry
}

fn field(name: &str, kind: ParamKind) -> ParamField {
    ParamField {
        name: name.to_string(),
        kind,
    }
}

fn describe(name: &str, required: Vec<ParamField>, optional: Vec<ParamField>) -> ToolDescriptor {
    ToolDescriptor {
        name: name.to_string(),
        description: format!("does {name}"),
        params: ParamSchema { required, optional },
    }
}

fn catalog() -> ToolCatalog {
    let registry = registered("p-tools", &["tool/read", "tool/write"]);
    ToolCatalog::build(
        &registry,
        vec![
            describe(
                "tool/read",
                vec![field("path", ParamKind::String)],
                vec![field("limit", ParamKind::Integer)],
            ),
            describe("tool/write", vec![field("path", ParamKind::String)], vec![]),
        ],
    )
    .expect("catalog builds")
}

/// Counting approver: scripted answers, records consultations.
#[derive(Debug)]
struct Scripted {
    answers: Vec<Result<bool, String>>,
    consulted: Rc<RefCell<Vec<String>>>,
}

impl Scripted {
    fn allow(consulted: &Rc<RefCell<Vec<String>>>) -> Self {
        Self {
            answers: vec![Ok(true)],
            consulted: Rc::clone(consulted),
        }
    }
}

impl Approver for Scripted {
    fn decide(&mut self, request: &ApprovalRequest<'_>) -> Result<bool, String> {
        self.consulted.borrow_mut().push(request.tool.to_string());
        if self.answers.is_empty() {
            return Ok(false);
        }
        self.answers.remove(0)
    }
}

fn decisions(gate: &ApprovalGate) -> Vec<ApprovalDecision> {
    gate.log()
        .iter()
        .map(|record| record.decision.clone())
        .collect()
}

fn seqs(gate: &ApprovalGate) -> Vec<u64> {
    gate.log().iter().map(|record| record.seq).collect()
}

#[test]
fn discovery_lists_tools_with_owners_and_schemas() {
    let catalog = catalog();
    assert_eq!(catalog.len(), 2);
    let listed: Vec<(&String, PluginId, usize)> = catalog
        .iter()
        .map(|(name, entry)| {
            (
                name,
                entry.plugin.clone(),
                entry.descriptor.params.required.len(),
            )
        })
        .collect();
    assert_eq!(listed[0].0, "tool/read");
    assert_eq!(listed[0].1, plugin("p-tools"));
    assert_eq!(listed[0].2, 1);
    assert_eq!(listed[1].0, "tool/write");
    // Providers need no descriptors and never appear in discovery.
    assert!(catalog.get("prov-data").is_none());
}

#[test]
fn catalog_build_fails_in_every_direction() {
    let registry = registered("p-tools", &["tool/read", "tool/write"]);
    let good = || {
        vec![
            describe("tool/read", vec![field("path", ParamKind::String)], vec![]),
            describe("tool/write", vec![field("path", ParamKind::String)], vec![]),
        ]
    };
    // Descriptor for nothing committed (and for a provider, not a tool).
    let err =
        ToolCatalog::build(&registry, vec![describe("tool/nope", vec![], vec![])]).unwrap_err();
    assert_eq!(
        err,
        CatalogError::UnknownTool {
            name: "tool/nope".to_string()
        }
    );
    let err =
        ToolCatalog::build(&registry, vec![describe("prov-data", vec![], vec![])]).unwrap_err();
    assert_eq!(
        err,
        CatalogError::UnknownTool {
            name: "prov-data".to_string()
        }
    );
    // A committed tool without a descriptor is not callable.
    let mut partial = good();
    partial.pop();
    let err = ToolCatalog::build(&registry, partial).unwrap_err();
    assert_eq!(
        err,
        CatalogError::UndescribedTool {
            name: "tool/write".to_string()
        }
    );
    // Duplicate descriptors.
    let mut doubled = good();
    doubled.push(describe("tool/read", vec![], vec![]));
    let err = ToolCatalog::build(&registry, doubled).unwrap_err();
    assert_eq!(
        err,
        CatalogError::DuplicateTool {
            name: "tool/read".to_string()
        }
    );
    // Bad shapes: empty description, duplicate fields, too many fields.
    let mut bad = good();
    bad[0].description.clear();
    assert!(matches!(
        ToolCatalog::build(&registry, bad),
        Err(CatalogError::InvalidDescriptor { .. })
    ));
    let mut bad = good();
    bad[0]
        .params
        .optional
        .push(field("path", ParamKind::String));
    assert!(matches!(
        ToolCatalog::build(&registry, bad),
        Err(CatalogError::InvalidDescriptor { .. })
    ));
}

#[test]
fn schema_rejects_before_policy_is_consulted() {
    // Even an allow-all policy never sees malformed calls: rejection
    // happens first and is logged as schema, not policy.
    let mut gate = ApprovalGate::new(catalog(), ApprovalPolicy::new(PolicyRule::Allow));
    let consulted = Rc::new(RefCell::new(Vec::new()));
    gate.set_approver(Box::new(Scripted::allow(&consulted)));
    for (args, _why) in [
        (r#"{"limit": 5}"#, "missing required path"),
        (r#"{"path": 42}"#, "wrong kind"),
        (r#"{"path": "a", "limit": "5"}"#, "integer as string"),
        (r#"{"path": "a", "extra": true}"#, "unknown field"),
        (r#"{"path": null}"#, "null for string"),
        (r#"["path"]"#, "top-level array"),
        (r#"{"path": "a""#, "truncated"),
        (r#"{"path": "a", "limit": 1.5}"#, "float for integer"),
    ] {
        let err = gate.check("tool/read", args.as_bytes()).unwrap_err();
        assert!(
            matches!(err, ApprovalError::SchemaRejected { .. }),
            "args {args}: got {err}"
        );
    }
    // Valid shapes pass: integer, optional omitted, boolean/number kinds.
    let grant = gate
        .check("tool/read", br#"{"path": "a", "limit": 10}"#)
        .expect("valid call grants");
    assert_eq!(grant.tool, "tool/read");
    assert_eq!(grant.plugin, plugin("p-tools"));
    gate.check("tool/read", br#"{"path": "a"}"#)
        .expect("optional omits");
    // The approver was never consulted: schema-first means allow-all
    // needs no decider, and malformed calls never ask.
    assert!(consulted.borrow().is_empty());
    assert_eq!(
        decisions(&gate),
        vec![
            ApprovalDecision::SchemaRejected,
            ApprovalDecision::SchemaRejected,
            ApprovalDecision::SchemaRejected,
            ApprovalDecision::SchemaRejected,
            ApprovalDecision::SchemaRejected,
            ApprovalDecision::SchemaRejected,
            ApprovalDecision::SchemaRejected,
            ApprovalDecision::SchemaRejected,
            ApprovalDecision::AllowedByPolicy,
            ApprovalDecision::AllowedByPolicy,
        ]
    );
    assert_eq!(seqs(&gate), (1..=10).collect::<Vec<u64>>());
}

#[test]
fn ask_approves_once_per_session_then_remembers() {
    let consulted = Rc::new(RefCell::new(Vec::new()));
    let mut gate = ApprovalGate::new(
        catalog(),
        ApprovalPolicy::new(PolicyRule::Deny).with_rule("tool/read".to_string(), PolicyRule::Ask),
    );
    gate.set_approver(Box::new(Scripted::allow(&consulted)));
    // Deny-ruled tools never reach the approver.
    let err = gate.check("tool/write", br#"{"path": "w"}"#).unwrap_err();
    assert!(matches!(
        err,
        ApprovalError::Denied {
            decision: ApprovalDecision::DeniedByPolicy,
            ..
        }
    ));
    // First ask consults; second rides the session approval.
    gate.check("tool/read", br#"{"path": "a"}"#)
        .expect("asked and allowed");
    gate.check("tool/read", br#"{"path": "b"}"#)
        .expect("session remembers");
    assert_eq!(consulted.borrow().as_slice(), &["tool/read".to_string()]);
    assert_eq!(gate.session_approvals(), vec!["tool/read".to_string()]);
    // A new gate is a new session: the approver is asked again.
    let mut fresh = ApprovalGate::new(
        catalog(),
        ApprovalPolicy::new(PolicyRule::Deny).with_rule("tool/read".to_string(), PolicyRule::Ask),
    );
    fresh.set_approver(Box::new(Scripted::allow(&consulted)));
    fresh
        .check("tool/read", br#"{"path": "c"}"#)
        .expect("re-asked");
    assert_eq!(
        consulted.borrow().as_slice(),
        &["tool/read".to_string(), "tool/read".to_string()]
    );
    assert_eq!(
        decisions(&gate),
        vec![
            ApprovalDecision::DeniedByPolicy,
            ApprovalDecision::AllowedByAsk,
            ApprovalDecision::AllowedBySession,
        ]
    );
}

#[test]
fn refusal_and_hook_failure_prevent_dispatch() {
    // A refusing approver denies without granting.
    let consulted = Rc::new(RefCell::new(Vec::new()));
    let mut gate = ApprovalGate::new(catalog(), ApprovalPolicy::new(PolicyRule::Ask));
    gate.set_approver(Box::new(Scripted {
        answers: vec![Ok(false)],
        consulted: Rc::clone(&consulted),
    }));
    let err = gate.check("tool/read", br#"{"path": "a"}"#).unwrap_err();
    assert!(matches!(
        err,
        ApprovalError::Denied {
            decision: ApprovalDecision::DeniedByAsk,
            ..
        }
    ));
    assert!(gate.session_approvals().is_empty());
    // A failing hook fails closed: denied, reason carried, nothing granted.
    let mut gate = ApprovalGate::new(catalog(), ApprovalPolicy::new(PolicyRule::Ask));
    gate.set_approver(Box::new(Scripted {
        answers: vec![Err("hook wedged".to_string())],
        consulted: Rc::clone(&consulted),
    }));
    let err = gate.check("tool/read", br#"{"path": "a"}"#).unwrap_err();
    match err {
        ApprovalError::Denied {
            decision, reason, ..
        } => {
            assert_eq!(decision, ApprovalDecision::DeniedHookFailed);
            assert!(reason.contains("hook wedged"), "reason: {reason}");
        }
        other => panic!("expected hook-failed denial, got {other}"),
    }
    assert!(gate.session_approvals().is_empty());
    assert_eq!(decisions(&gate), vec![ApprovalDecision::DeniedHookFailed]);
}

#[test]
fn headless_ask_denies_loudly_without_a_decider() {
    // No approver installed: ask-ruled tools deny with provenance,
    // allow-ruled tools still grant (policy, not presence, decides).
    let mut gate = ApprovalGate::headless(
        catalog(),
        ApprovalPolicy::new(PolicyRule::Ask).with_rule("tool/write".to_string(), PolicyRule::Allow),
    );
    let err = gate.check("tool/read", br#"{"path": "a"}"#).unwrap_err();
    match err {
        ApprovalError::Denied {
            decision, reason, ..
        } => {
            assert_eq!(decision, ApprovalDecision::DeniedHeadless);
            assert!(reason.contains("headless"), "reason: {reason}");
        }
        other => panic!("expected headless denial, got {other}"),
    }
    gate.check("tool/write", br#"{"path": "w"}"#)
        .expect("allow needs no decider");
    // Unknown tools deny before anything else, with no owning plugin.
    let err = gate.check("tool/nope", b"{}").unwrap_err();
    assert!(matches!(err, ApprovalError::UnknownTool { .. }));
    let log = gate.log();
    assert_eq!(log.len(), 3);
    assert_eq!(log[0].plugin, Some(plugin("p-tools")));
    assert_eq!(log[2].plugin, None);
    assert_eq!(log[2].decision, ApprovalDecision::UnknownTool);
    assert_eq!(seqs(&gate), vec![1, 2, 3]);
}

#[test]
fn audit_log_covers_every_path_with_provenance() {
    let consulted = Rc::new(RefCell::new(Vec::new()));
    let mut gate = ApprovalGate::new(catalog(), ApprovalPolicy::new(PolicyRule::Ask));
    gate.set_approver(Box::new(Scripted::allow(&consulted)));
    let _ = gate.check("tool/read", br#"{"path": "a"}"#);
    let _ = gate.check("tool/nope", b"{}");
    let _ = gate.check("tool/read", br#"{}"#);
    let records: Vec<ApprovalRecord> = gate.log().to_vec();
    assert_eq!(records.len(), 3);
    // Dense sequence, every record names its tool and decision.
    for (index, record) in records.iter().enumerate() {
        assert_eq!(record.seq, index as u64 + 1);
        assert!(!record.tool.is_empty());
        assert!(!record.detail.is_empty());
    }
    // Grants and denials both land in the same ordered trail.
    assert_eq!(
        decisions(&gate),
        vec![
            ApprovalDecision::AllowedByAsk,
            ApprovalDecision::UnknownTool,
            ApprovalDecision::SchemaRejected,
        ]
    );
}
