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
/// The matrix says a wrong-surface command "produces a stable
/// `unavailable on argv|session` error and names the other surface" —
/// symmetric wording, and neither side had a fixture. The existing ones
/// cover a session typo and an argv wrong-surface command; nothing ran
/// an argv-only command through a *session*, which is the one case that
/// shows the session side produces its own half of the wording rather
/// than reusing argv's.
///
/// Both halves are checked here, each naming the surface to use
/// instead, and the wording is checked exactly because it is built from
/// a surface field at runtime — the literal appears nowhere in the
/// source, so nothing else pins it.
#[test]
fn a_wrong_surface_command_names_the_other_surface_on_both_sides() {
    let registry = CommandRegistry::builtins().expect("built-in registry");

    // argv given a session-only command.
    let on_argv = registry
        .resolve_argv(&["policy".into()])
        .expect_err("policy is session-only");
    assert_eq!(
        on_argv.to_string(),
        "command /policy is unavailable on argv: use it from an interactive session",
        "argv names the other surface and how to get there"
    );

    // The same mismatch seen from the other side, which the argv
    // fixture cannot reach: a session given an argv-only command.
    let on_session = registry
        .resolve_session("/version")
        .expect_err("version is argv-only");
    assert_eq!(
        on_session.to_string(),
        "command /version is unavailable on session: run it as an eve subcommand",
        "the session side names argv in its own words rather than reusing \
         the argv message"
    );

    // Neither message suggests close names: a wrong surface is not a
    // typo, and offering `/model` for `/version` would be noise.
    for error in [&on_argv, &on_session] {
        assert!(
            !error.to_string().contains("did you mean"),
            "a wrong-surface command is not a near miss: {error}"
        );
    }

    // And a genuine typo on the session side still suggests, so the
    // unavailable wording has not swallowed that path.
    let typo = registry
        .resolve_session("/modle")
        .expect_err("a typo is unknown");
    assert!(
        typo.to_string().contains("did you mean model"),
        "a typo still suggests: {typo}"
    );
}

#[test]
fn both_surfaces_report_stable_unknown_and_unavailable_errors() {
    let registry = CommandRegistry::builtins().expect("built-in registry");
    let unknown = registry
        .resolve_session("/modle")
        .expect_err("typo is unknown");
    assert_eq!(
        unknown.to_string(),
        "unknown session command \"modle\" (did you mean model, models, goal)"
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

/// "The first whitespace-delimited token selects the command. The
/// remaining tail is preserved for legacy leaf parsing, including
/// argument values that happen to resemble another command" — the
/// "including" clause is the whole point and had no fixture. Every
/// existing case passes ordinary arguments like `check openai`, which
/// would resolve identically under either reading.
///
/// The failure it rules out is specific: a resolver that looked for a
/// command name anywhere in the line would treat `/policy /login` as a
/// request to run `/login` with `/policy` as an argument. A user
/// writing a literal command name as an argument — a path, a query, a
/// quoted fragment — would silently have it executed instead.
#[test]
fn the_first_token_selects_the_command_and_command_like_arguments_stay_arguments() {
    let registry = CommandRegistry::builtins().expect("built-in registry");

    // An argument that is itself a real, available command name. It
    // stays an argument.
    let invocation = registry
        .resolve_session("/policy /login")
        .expect("policy takes an argument");
    assert_eq!(invocation.id, CommandId::Policy, "the first token wins");
    assert_eq!(
        invocation.args,
        vec!["/login"],
        "a command name in the tail stays a verbatim argument"
    );

    // Both forms of it, so the rule is not specific to one command.
    let diff = registry
        .resolve_session("/diff /policy")
        .expect("diff takes an argument");
    assert_eq!(diff.id, CommandId::Diff);
    assert_eq!(diff.args, vec!["/policy"]);

    // The slash is part of the argument, not stripped: the leaf parser
    // is handed the tail verbatim, and a path beginning with a slash is
    // exactly the kind of value that must survive untouched.
    let session = registry
        .resolve_session("/policy /tmp/session-root")
        .expect("policy takes an argument");
    assert_eq!(
        session.args,
        vec!["/tmp/session-root"],
        "an absolute path argument is preserved whole"
    );

    // And ordinary arguments still split on whitespace, which is the
    // other half of "the remaining tail is preserved" — preserved, not
    // treated as one blob.
    let many = registry
        .resolve_session("/policy allow deny always")
        .expect("policy takes arguments");
    assert_eq!(many.args, vec!["allow", "deny", "always"]);

    // A bare `/` still resolves to help, which is the degenerate case
    // of "the first token selects the command" with no token at all.
    let bare = registry.resolve_session("/").expect("bare slash is help");
    assert_eq!(bare.id, CommandId::Help);
    assert!(bare.args.is_empty(), "and takes no arguments");
}

/// "Unknown names produce a stable `unknown session command ...` error;
/// argv uses its corresponding stable wording" — the session half is
/// pinned, the argv half is not. Nothing asserted that argv says
/// "unknown **argv** command" rather than reusing the session sentence,
/// which is the mistake the word "corresponding" is there to prevent: a
/// user reading an argv error and being told it came from an interactive
/// session has been told the wrong surface.
///
/// The suggestion list is pinned in the same assertion, because the two
/// halves are one message and the argv side of both was unasserted.
/// The ranking itself is covered elsewhere; what matters here is that
/// argv carries it at all, and in the distance order the shared helper
/// produces rather than a fixed list.
#[test]
fn argv_unknown_names_use_the_argv_wording_and_carry_suggestions() {
    let registry = CommandRegistry::builtins().expect("built-in registry");

    // The argv wording, exactly.
    let unknown = registry
        .resolve_argv(&["bogus".to_string()])
        .expect_err("bogus is not a command");
    assert_eq!(
        unknown.to_string(),
        "unknown argv command \"bogus\" (did you mean docs, goals, login)",
        "argv names its own surface rather than reusing the session wording"
    );

    // And the session wording is genuinely different, so the two cannot
    // have converged without one of these assertions failing.
    let session = registry
        .resolve_session("/bogus")
        .expect_err("bogus is not a session command");
    assert_eq!(
        session.to_string(),
        "unknown session command \"bogus\" (did you mean docs, goals, login)",
        "the session surface keeps its own wording"
    );

    // A typo that has a close name is ranked by distance, on both
    // surfaces, so the argv message carries a real suggestion rather
    // than the first three names in the registry.
    let typo = registry
        .resolve_argv(&["modle".to_string()])
        .expect_err("modle is a typo");
    assert_eq!(
        typo.to_string(),
        "unknown argv command \"modle\" (did you mean model, models, goal)",
        "argv carries the same distance-ranked suggestions as the session"
    );

    // The token is quoted verbatim, so a name containing a quote cannot
    // forge the rest of the sentence.
    let quoted = registry
        .resolve_argv(&["a\"b".to_string()])
        .expect_err("a\"b is not a command");
    assert!(
        quoted.to_string().contains("\"a\\\"b\""),
        "the refused token is escaped inside the message: {quoted}"
    );
}
