//! Public command-registry contract tests.

use eve_cli::command_registry::{
    CommandCategory, CommandError, CommandId, CommandRegistry, InvocationSource,
};

#[test]
fn registry_covers_declared_taxonomy_and_compatibility_names() {
    let registry = CommandRegistry::builtins().expect("built-in registry");
    for category in [
        CommandCategory::Session,
        CommandCategory::Provider,
        CommandCategory::Loadout,
        CommandCategory::Tools,
        CommandCategory::TrustPolicy,
        CommandCategory::Navigation,
        CommandCategory::Coding,
    ] {
        assert!(
            registry.specs().any(|spec| spec.category == category),
            "missing category {category:?}"
        );
    }
    let invocation = registry
        .resolve_argv(&["auth".into(), "check".into(), "openai".into()])
        .expect("legacy auth syntax resolves");
    assert_eq!(invocation.id, CommandId::Auth);
    assert_eq!(invocation.args, vec!["check", "openai"]);
    let alias = registry.resolve_session("/h").expect("help alias resolves");
    assert_eq!(alias.id, CommandId::Help);
}

#[test]
fn help_exposes_argument_surface_trust_and_destructive_markers() {
    let registry = CommandRegistry::builtins().expect("built-in registry");
    let help = registry.help();
    assert!(help.contains("/policy [allow|ask|deny]"), "{help}");
    assert!(
        help.contains("surface=session; trust=approval; destructive"),
        "{help}"
    );
    assert!(help.contains("/trust [always|never|forget]"), "{help}");
    assert!(
        help.contains("surface=session; trust=project; destructive"),
        "{help}"
    );
    assert!(help.contains("/loadout [default|coding]"), "{help}");
    assert!(help.contains("surface=session; trust=builtin"), "{help}");
}

#[test]
fn both_surfaces_report_stable_unknown_and_unavailable_errors() {
    let registry = CommandRegistry::builtins().expect("built-in registry");
    let unknown = registry
        .resolve_session("/modle")
        .expect_err("typo is unknown");
    assert_eq!(
        unknown.to_string(),
        "unknown session command \"modle\" (did you mean model, models, tools)"
    );
    let unavailable = registry
        .resolve_argv(&["policy".into()])
        .expect_err("session-only policy");
    assert_eq!(
        unavailable.to_string(),
        "command /policy is unavailable on argv: use it from an interactive session"
    );
    assert_eq!(
        registry.resolve_id("chat", InvocationSource::Session),
        Err(CommandError::Unavailable {
            id: CommandId::Chat,
            source: InvocationSource::Session,
            guidance: "run it as an eve subcommand",
        })
    );
}
