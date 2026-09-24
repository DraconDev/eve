//! Byte-stable terminal goldens for the core command-shell states.

mod support;

use eve_tui::chat::{render_unified_diff, ChatView, PaletteCommand, StatusSnapshot, ToolStatus};
use support::snapshot_view;

fn status(phase: &str, state: &str) -> StatusSnapshot {
    StatusSnapshot {
        loadout: "coding".to_string(),
        provider: "mock".to_string(),
        model: "m1".to_string(),
        trust: "ok".to_string(),
        policy: "ask".to_string(),
        phase: phase.to_string(),
        status: state.to_string(),
        hints: "/h y/n".to_string(),
    }
}

fn palette_commands() -> Vec<PaletteCommand> {
    vec![
        PaletteCommand::new(
            "help",
            "",
            "show command help",
            "navigation",
            "session",
            "builtin",
            false,
        ),
        PaletteCommand::new(
            "model",
            "[id]",
            "show or switch the active model",
            "provider",
            "session",
            "builtin",
            false,
        ),
        PaletteCommand::new(
            "policy",
            "[allow|ask|deny]",
            "show or set tool approval policy",
            "trust/policy",
            "session",
            "approval",
            true,
        ),
        PaletteCommand::new(
            "trust",
            "[always|never|forget]",
            "show or set project trust",
            "trust/policy",
            "session",
            "project",
            true,
        ),
        PaletteCommand::new(
            "edit",
            "<path> :: <old> :: <new>",
            "preview and dispatch a file edit",
            "coding",
            "session",
            "approval",
            true,
        ),
    ]
}

fn empty() -> ChatView {
    let mut view = ChatView::new();
    view.set_status(status("startup", "ready"));
    for character in "describe the next change".chars() {
        view.insert_char(character);
    }
    view
}

fn streaming() -> ChatView {
    let mut view = empty();
    view.push_user("explain the failing test");
    view.begin_assistant();
    view.append_chunk("The durable loop keeps the call admitted until ");
    view.append_chunk("the tool result settles.");
    view.set_status(status("stream", "receiving"));
    view
}

fn tool_activity() -> ChatView {
    let mut view = empty();
    view.push_user("run the focused tests");
    view.begin_assistant();
    view.append_chunk("I found one regression and repaired its argument handling.");
    view.set_tool("cargo test -p eve-tui", ToolStatus::Running);
    view.set_tool("fs/read", ToolStatus::Done);
    view.set_status(status("tool", "running"));
    view
}

fn approval() -> ChatView {
    let mut view = empty();
    view.push_user("apply the recovered change");
    view.set_tool("tool/edit", ToolStatus::Running);
    view.show_permission(
        "tool/edit",
        "src/main.rs :: old call -> registry-backed dispatch",
    );
    view.set_status(status("approval", "waiting"));
    view
}

fn error() -> ChatView {
    let mut view = empty();
    view.push_user("open the local plugin store");
    view.begin_assistant();
    view.append_chunk("The store is readable, but one manifest is invalid.");
    view.set_tool("plugin status", ToolStatus::Failed);
    view.show_error("local plugin delta: bad manifest: ABI tool descriptors do not match");
    view.set_status(status("tool", "recoverable error"));
    view
}

fn palette() -> ChatView {
    let mut view = empty();
    view.set_palette_commands(palette_commands());
    view.open_palette();
    for character in "policy".chars() {
        view.palette_mut().insert_char(character);
    }
    view.set_status(status("command", "palette"));
    view
}

fn help() -> ChatView {
    let mut view = empty();
    view.push_system(
        "eve commands:\nloadout commands:\n  /loadout [default|coding] — show the active coding loadout [surface=session; trust=builtin]\ntrust/policy commands:\n  /policy [allow|ask|deny] — show or set tool approval policy [surface=session; trust=approval; destructive]\n  /trust [always|never|forget] — show or set project trust [surface=session; trust=project; destructive]",
    );
    view.set_status(status("command", "help"));
    view
}

fn diff() -> ChatView {
    let mut view = empty();
    view.push_user("show the edit");
    view.push_system(&render_unified_diff(
        "src/registry.rs",
        "registry.stage(plugin)\n",
        "let staged = registry.stage(plugin)?;\nregistry.commit(staged);\n",
    ));
    view.set_tool("tool/edit", ToolStatus::Done);
    view.set_status(status("edit", "ready"));
    view
}

macro_rules! assert_golden {
    ($name:literal, $view:expr) => {{
        let actual = snapshot_view(&$view);
        let expected = include_str!(concat!("golden/", $name, ".snap"));
        assert_eq!(actual, expected.trim_end(), "golden {}", $name);
    }};
}

#[test]
fn command_shell_states_are_byte_stable() {
    assert_golden!("empty", empty());
    assert_golden!("streaming", streaming());
    assert_golden!("tool", tool_activity());
    assert_golden!("approval", approval());
    assert_golden!("error", error());
    assert_golden!("palette", palette());
    assert_golden!("help", help());
    assert_golden!("diff", diff());
}
