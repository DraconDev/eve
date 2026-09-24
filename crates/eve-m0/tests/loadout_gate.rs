//! Default-loadout bundle gate (direction plan, Unit 7): the named
//! bundle in `dist/loadout/default.json` resolves against the
//! workspace, every subprocess member speaks protocol v0 behind the
//! same ABI third-party plugins use, and a clean-profile mocked
//! coding session calls the real `eve-fs` member with no extra
//! config, then resumes. Temp dirs only; no network, no paid
//! providers. Member binaries resolve as workspace sibling binaries;
//! the fixture builds missing siblings with locked/offline Cargo when a
//! package-only test command is used.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eve_config::{Config, LayerKind};
use eve_core::journal::ReplayItem;
use eve_core::quota::QuotaConfig;
use eve_core::segments::{AdmissionConfig, LockedSegmentWriter, SegmentConfig};
use eve_core::writer::WriteMode;
use eve_core::{BranchId, EventKind, SessionId};
use eve_loop::{
    AgentLoop, ExecutorCtx, LoopConfig, Provider, ProviderEvent, RunOutcome, ToolError,
    ToolExecutor,
};
use eve_plugin_api::approval::{
    ApprovalPolicy, ParamField, ParamKind, ParamSchema, PolicyRule, ToolCatalog, ToolDescriptor,
};
use eve_plugin_api::registry::{Activator, Contribution, ContributionKind, Disposable, Registry};
use eve_provider::{parse_json, JVal};
use eve_supervise::{SuperviseConfig, Supervisor};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

fn loadout_manifest() -> JVal {
    let bytes = std::fs::read(workspace_root().join("dist/loadout/default.json"))
        .expect("loadout manifest readable");
    parse_json(&bytes).expect("loadout manifest parses")
}

fn workspace_version() -> String {
    let text = std::fs::read_to_string(workspace_root().join("Cargo.toml")).expect("root manifest");
    let mut in_package = false;
    for line in text.lines() {
        let line = line.trim();
        if line == "[workspace.package]" {
            in_package = true;
            continue;
        }
        if line.starts_with('[') {
            in_package = false;
            continue;
        }
        if in_package && line.starts_with("version") {
            let version = line
                .split('=')
                .nth(1)
                .expect("version has a value")
                .trim()
                .trim_matches('"')
                .to_string();
            assert!(!version.is_empty(), "workspace version parses");
            return version;
        }
    }
    panic!("workspace version found");
}

fn member<'a>(manifest: &'a JVal, name: &str) -> &'a JVal {
    let members = match manifest.get("members") {
        Some(JVal::Arr(items)) => items,
        _ => panic!("loadout names a members array"),
    };
    members
        .iter()
        .find(|item| item.get("name").and_then(JVal::as_str) == Some(name))
        .unwrap_or_else(|| panic!("loadout names member {name}"))
}

fn member_str<'a>(item: &'a JVal, member: &str, key: &str) -> &'a str {
    item.get(key)
        .and_then(JVal::as_str)
        .unwrap_or_else(|| panic!("loadout member {member} names string field `{key}`"))
}

/// The bundle definition resolves: seven pinned members, every pin
/// tracking the workspace release line, subprocess members naming
/// their binary plus the ABI surface the gate checks below.
#[test]
fn loadout_pins_match_workspace() {
    let manifest = loadout_manifest();
    assert_eq!(
        manifest.get("bundle").and_then(JVal::as_str),
        Some("default")
    );
    assert_eq!(manifest.get("abi").and_then(JVal::as_str), Some("v0"));
    let version = workspace_version();
    let mut names = Vec::new();
    let members = match manifest.get("members") {
        Some(JVal::Arr(items)) => items,
        _ => panic!("loadout names a members array"),
    };
    assert_eq!(members.len(), 7, "core + fs/bash/git/provider/skills/tui");
    for item in members {
        let name = member_str(item, "?", "name");
        names.push(name.to_string());
        assert_eq!(
            member_str(item, name, "version"),
            version,
            "member {name} tracks the workspace"
        );
        assert!(!member_str(item, name, "crate").is_empty());
        match member_str(item, name, "kind") {
            "library" => {}
            "subprocess" => {
                assert!(
                    !member_str(item, name, "binary").is_empty(),
                    "{name} names its binary"
                );
                let methods = match item.get("methods") {
                    Some(JVal::Arr(methods)) => methods,
                    _ => panic!("loadout member {name} names its methods"),
                };
                assert!(!methods.is_empty(), "{name} names its ABI surface");
            }
            kind => panic!("loadout member {name} has unknown kind `{kind}`"),
        }
    }
    assert_eq!(
        names,
        vec!["core", "fs", "bash", "git", "provider", "skills", "tui"],
        "{names:?}"
    );
}

fn sibling_bin(name: &str) -> PathBuf {
    let exe = std::env::current_exe().expect("test executable path");
    let profile_dir = exe
        .parent()
        .expect("deps dir")
        .parent()
        .expect("profile dir");
    let bin = profile_dir.join(name);
    if !bin.is_file() {
        ensure_workspace_binaries(profile_dir.parent().expect("Cargo target directory"));
    }
    assert!(bin.is_file(), "sibling binary built: {}", bin.display());
    bin
}

fn ensure_workspace_binaries(target_dir: &Path) {
    use std::sync::OnceLock;
    static RESULT: OnceLock<Result<(), String>> = OnceLock::new();
    let result = RESULT.get_or_init(|| {
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let mut command = std::process::Command::new(cargo);
        command
            .current_dir(workspace_root())
            .args([
                "build",
                "--locked",
                "--offline",
                "--bins",
                "-p",
                "eve-cli",
                "-p",
                "eve-fs",
                "-p",
                "eve-bash",
                "-p",
                "eve-git",
                "--target-dir",
            ])
            .arg(target_dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let mut child = command.spawn().map_err(|error| format!("spawn sibling build: {error}"))?;
        let deadline = std::time::Instant::now() + Duration::from_secs(180);
        loop {
            match child
                .try_wait()
                .map_err(|error| format!("poll sibling build: {error}"))?
            {
                Some(_) => break,
                None if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                None => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("sibling build exceeded 180 seconds".to_string());
                }
            }
        }
        let status = child
            .wait()
            .map_err(|error| format!("reap sibling build: {error}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!(
                "locked offline sibling build failed: {status}; run cargo build --workspace --bins --locked --offline"
            ))
        }
    });
    if let Err(error) = result {
        panic!("{error}");
    }
}

fn profile(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "eve-loadout-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn git_binary() -> PathBuf {
    let path = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join("git");
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!("no git on PATH for fixtures");
}

/// Spawn argv for a subprocess member: the manifest's `args` with
/// runtime placeholders substituted (`<root>` is the caller's temp
/// root, `<git-binary>` resolves off PATH like the per-crate gates).
fn member_argv(item: &JVal, name: &str, root: &Path) -> Vec<String> {
    let args = match item.get("args") {
        Some(JVal::Arr(args)) => args,
        _ => panic!("loadout member {name} names its argv"),
    };
    args.iter()
        .map(|arg| match arg.as_str() {
            Some("<root>") => root.display().to_string(),
            Some("<git-binary>") => git_binary().display().to_string(),
            Some(placeholder) if placeholder.starts_with('<') => {
                panic!("loadout member {name} names unknown placeholder `{placeholder}`")
            }
            Some(raw) => raw.to_string(),
            None => panic!("loadout member {name} argv holds strings"),
        })
        .collect()
}

fn conformance_target(name: &str, root: &Path) -> eve_conformance::PluginTarget {
    let manifest = loadout_manifest();
    let item = member(&manifest, name);
    let binary = member_str(item, name, "binary");
    eve_conformance::PluginTarget::new(sibling_bin(binary), member_argv(item, name, root))
}

/// Every subprocess member passes the binary-agnostic protocol and
/// lifecycle checks: nothing about being first-party exempts a
/// member from the ABI third parties speak.
#[test]
fn loadout_subprocess_members_pass_protocol() {
    use eve_conformance::Suite;
    let root = profile("protocol");
    for name in ["fs", "bash", "git"] {
        let target = conformance_target(name, &root);
        let report = Suite::new(Default::default())
            .protocol()
            .lifecycle()
            .run(&target);
        assert_eq!(report.failed(), 0, "{name}: {}", report.render(&target));
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// The fs and bash members additionally prove a real tool roundtrip
/// through the ABI (git semantics stay in the per-crate gate, which
/// owns repo fixtures).
#[test]
fn loadout_members_answer_tool_calls() {
    use eve_conformance::{Suite, ToolCase, ToolExpect};
    let root = profile("tools");
    std::fs::write(root.join("note.txt"), b"loadout-ok\n").unwrap();

    let fs = conformance_target("fs", &root);
    let params = format!(r#"{{"path": "{}"}}"#, root.join("note.txt").display());
    let report = Suite::new(Default::default())
        .tools(vec![ToolCase {
            method: "fs/read".to_string(),
            params_json: params,
            expect: ToolExpect::OkEquals(b"loadout-ok\n".to_vec()),
        }])
        .run(&fs);
    assert_eq!(report.failed(), 0, "fs: {}", report.render(&fs));

    let bash = conformance_target("bash", &root);
    let report = Suite::new(Default::default())
        .tools(vec![ToolCase {
            method: "bash/run".to_string(),
            params_json: r#"{"command": "echo loadout-ok"}"#.to_string(),
            expect: ToolExpect::OkEquals(b"loadout-ok\n".to_vec()),
        }])
        .run(&bash);
    assert_eq!(report.failed(), 0, "bash: {}", report.render(&bash));
    let _ = std::fs::remove_dir_all(&root);
}

fn write_config(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}

fn segment() -> SegmentConfig {
    SegmentConfig {
        max_segment_bytes: 1 << 20,
    }
}

fn budget() -> QuotaConfig {
    QuotaConfig {
        budget_bytes: 1 << 26,
    }
}

fn loop_config() -> LoopConfig {
    LoopConfig {
        max_turns: 16,
        max_turn_bytes: 1 << 20,
        admission: AdmissionConfig {
            max_output_bytes: 1024,
        },
    }
}

fn supervise_config() -> SuperviseConfig {
    SuperviseConfig {
        handshake_deadline: Duration::from_secs(5),
        shutdown_grace: Duration::from_secs(5),
        stderr_cap_bytes: 1 << 16,
        max_restarts: 0,
        restart_base: Duration::from_millis(10),
        restart_max: Duration::from_millis(50),
    }
}

#[derive(Debug)]
struct NullHandle;
impl Disposable for NullHandle {
    fn describe(&self) -> String {
        "loadout".to_string()
    }
    fn dispose(self: Box<Self>) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct ScriptedProvider {
    events: VecDeque<ProviderEvent>,
}

impl Provider for ScriptedProvider {
    fn poll(&mut self, _now_ms: u64) -> ProviderEvent {
        self.events.pop_front().unwrap_or(ProviderEvent::RunEnd)
    }

    fn cancel(&mut self) {}
}

/// Executor bridging the loadout's `fs/read` tool to the real
/// spawned `eve-fs` member. Only that tool dispatches; anything
/// else is unavailable, never guessed.
struct FsExecutor {
    supervisor: Supervisor,
    plugin: eve_core::ids::PluginId,
}

impl ToolExecutor for FsExecutor {
    fn execute(
        &mut self,
        _ctx: &ExecutorCtx,
        name: &str,
        args: &[u8],
    ) -> Result<Vec<u8>, ToolError> {
        if name != "fs/read" {
            return Err(ToolError::Unavailable("loadout gate serves fs/read"));
        }
        match self
            .supervisor
            .call(&self.plugin, name, args, Duration::from_secs(5))
        {
            Ok(Ok(output)) => Ok(output),
            Ok(Err(failure)) => Err(ToolError::Failed(
                format!("fs/read refused: {} {}", failure.code, failure.message).into_bytes(),
            )),
            Err(error) => Err(ToolError::Failed(error.to_string().into_bytes())),
        }
    }
}

/// Opens the loadout loop: `fs/read` registered through the real
/// registry path and served by the spawned member binary.
fn open_loadout_loop_settled(
    root: &Path,
    set_dir: &Path,
    session: SessionId,
    provider: ScriptedProvider,
) -> AgentLoop<ScriptedProvider, FsExecutor> {
    let start = Instant::now();
    loop {
        let (supervisor, plugin) = spawn_fs(root);
        match open_loadout_loop(
            set_dir,
            session.clone(),
            supervisor,
            plugin,
            provider.clone(),
        ) {
            Ok(loop_) => return loop_,
            Err(error)
                if error.to_string().contains("Held")
                    && start.elapsed() < Duration::from_secs(5) =>
            {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(error) => panic!("loadout loop reopen failed: {error}"),
        }
    }
}

fn open_segment_writer_settled(
    set_dir: &Path,
    session: SessionId,
) -> LockedSegmentWriter {
    let start = Instant::now();
    loop {
        match LockedSegmentWriter::create_or_recover_with_quota(
            set_dir,
            session.clone(),
            WriteMode::Strict,
            segment(),
            budget(),
        ) {
            Ok((writer, _)) => return writer,
            Err(error)
                if format!("{error:?}").contains("Held")
                    && start.elapsed() < Duration::from_secs(5) =>
            {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(error) => panic!("segment writer reopen failed: {error:?}"),
        }
    }
}

fn open_loadout_loop(
    set_dir: &Path,
    session: SessionId,
    supervisor: Supervisor,
    plugin: eve_core::ids::PluginId,
    provider: ScriptedProvider,
) -> Result<AgentLoop<ScriptedProvider, FsExecutor>, eve_core::writer::WriterError> {
    let plugin_id = eve_core::ids::PluginId::new("p-fs").expect("static id");
    assert_eq!(plugin, plugin_id, "executor serves the staged plugin");
    let mut registry = Registry::new();
    let staged = registry
        .stage(
            plugin_id,
            vec![Contribution {
                kind: ContributionKind::Tool,
                name: "fs/read".to_string(),
            }],
        )
        .expect("shape is valid");
    let activators: Vec<Activator> = vec![Box::new(move || {
        Ok(Box::new(NullHandle) as Box<dyn Disposable>)
    })];
    registry.activate(staged, activators).expect("commits");
    let descriptor = ToolDescriptor {
        name: "fs/read".to_string(),
        description: "loadout fs member".to_string(),
        params: ParamSchema {
            required: vec![ParamField {
                name: "path".to_string(),
                kind: ParamKind::String,
            }],
            optional: Vec::new(),
        },
    };
    let catalog = ToolCatalog::build(&registry, vec![descriptor]).expect("catalog builds");
    std::fs::create_dir_all(set_dir).expect("session dir exists");
    Ok(AgentLoop::open(
        set_dir,
        session,
        BranchId::new("b").expect("static branch"),
        segment(),
        budget(),
        catalog,
        ApprovalPolicy::new(PolicyRule::Allow),
        loop_config(),
        FsExecutor { supervisor, plugin },
        provider,
    )?)
}

fn spawn_fs(root: &Path) -> (Supervisor, eve_core::ids::PluginId) {
    let manifest = loadout_manifest();
    let item = member(&manifest, "fs");
    let binary = member_str(item, "fs", "binary");
    let mut supervisor = Supervisor::new(supervise_config());
    let plugin = eve_core::ids::PluginId::new("p-fs").expect("static id");
    supervisor
        .spawn(
            plugin.clone(),
            &sibling_bin(binary),
            &member_argv(item, "fs", root),
        )
        .expect("fs member spawns");
    (supervisor, plugin)
}

/// A clean profile allowlists exactly the loadout set with no extra
/// configuration: lifecycle state and effective config agree.
#[test]
fn loadout_clean_profile_needs_no_extra_config() {
    let root = profile("config");
    let user = root.join("config-user");
    write_config(
        &user,
        "provider.model = mock-chat\nprovider.api_key_env = EVE_TEST_API_KEY\nplugins.allow = core,fs,bash,git,provider,skills,tui\n",
    );
    let mut config = Config::default();
    config.load(&user, LayerKind::User).expect("config loads");
    for name in ["core", "fs", "bash", "git", "provider", "skills", "tui"] {
        config.require_plugin(name).expect("loadout member allowed");
    }
    let effective = config.resolve().expect("profile resolves");
    assert_eq!(effective.plugins_allow.len(), 7, "{effective:?}");
    let _ = std::fs::remove_dir_all(&root);
}

/// A mocked coding session calls the real `eve-fs` loadout member
/// through the subprocess ABI, then resumes on reopen with
/// numbering continued and history dense.
#[test]
fn loadout_clean_profile_coding_session_and_resume() {
    let root = profile("session");
    let wanted = b"loadout session bytes\n".to_vec();
    std::fs::write(root.join("note.txt"), &wanted).unwrap();
    let path = root.join("note.txt").display().to_string();

    let set_dir = root.join("sessions/run.segments");
    let session = SessionId::new("s-loadout").unwrap();
    let script = || ScriptedProvider {
        events: [
            ProviderEvent::TextChunk(b"loadout alpha session".to_vec()),
            ProviderEvent::ToolCall {
                id: "call-1".to_string(),
                name: "fs/read".to_string(),
                args: format!(r#"{{"path": "{path}"}}"#).into_bytes(),
            },
            ProviderEvent::TurnEnd,
            ProviderEvent::RunEnd,
        ]
        .into_iter()
        .collect(),
    };

    let (supervisor, plugin) = spawn_fs(&root);
    let mut loopy = open_loadout_loop(&set_dir, session.clone(), supervisor, plugin, script())
        .expect("loop opens");
    let report = loopy.run(0).expect("run completes");
    assert_eq!(report.outcome, Some(RunOutcome::Completed));
    assert_eq!(report.turns_completed, 1);
    assert_eq!(report.calls_settled, 1, "the fs/read settles");
    drop(loopy);

    let mut resumed = open_loadout_loop_settled(
        &root,
        &set_dir,
        session.clone(),
        ScriptedProvider {
            events: [ProviderEvent::RunEnd].into_iter().collect(),
        },
    );
    assert_eq!(resumed.next_turn(), 2, "numbering resumes across restart");
    let report = resumed.run(0).expect("resume completes");
    assert_eq!(report.outcome, Some(RunOutcome::Completed));
    drop(resumed);

    let mut writer = open_segment_writer_settled(&set_dir, session);
    let mut seqs = Vec::new();
    let mut settled_call = false;
    let mut durable_output = false;
    writer
        .replay(|item| {
            if let ReplayItem::Record(record) = item {
                let event = record.event();
                seqs.push(event.sequence.get());
                if event.kind == EventKind::CallSettled
                    && event.call.as_ref().is_some_and(|c| c.as_str() == "call-1")
                {
                    settled_call = true;
                }
                if event.kind == EventKind::Message
                    && event
                        .payload
                        .windows(wanted.len())
                        .any(|window| window == wanted.as_slice())
                {
                    durable_output = true;
                }
            }
            true
        })
        .expect("replay works");
    assert_eq!(seqs, vec![1, 2, 3, 4, 5], "dense across resume");
    assert!(settled_call, "the fs/read call settled");
    assert!(durable_output, "the member output is durable history");
    let _ = std::fs::remove_dir_all(&root);
}

/// The real `eve` host activates the production coding bundle before
/// creating a session. An invalid git override fails during preflight;
/// valid startup then reopens the same journal and continues numbering.
#[test]
fn loadout_production_host_startup_and_resume() {
    let root = profile("production-host");
    let project = root.join("project");
    let home = root.join("home");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let session_root = root.join("session");
    let credentials = root.join("credentials");
    let config = root.join("config");
    let trust = root.join("trust");
    write_config(&credentials, "");
    write_config(&config, "policy.destructive_ask = false\n");
    let missing_git = root.join("missing-git");

    let run = |git: &Path, prompt: &str| {
        let mut command = std::process::Command::new(sibling_bin("eve"));
        command
            .current_dir(&project)
            .args(["exec", session_root.to_str().unwrap(), "--", prompt])
            .env_clear()
            .env(
                "PATH",
                std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned()),
            )
            .env("HOME", &home)
            .env("EVE_CREDENTIALS_FILE", &credentials)
            .env("EVE_CONFIG_FILE", &config)
            .env("EVE_TRUST_FILE", &trust)
            .env("EVE_GIT_BINARY", git)
            .output()
            .expect("spawn production eve")
    };

    let rejected = run(&missing_git, "must not start");
    assert!(!rejected.status.success());
    let rejected_error = String::from_utf8_lossy(&rejected.stderr);
    assert!(
        rejected_error.contains("missing or not executable"),
        "preflight error: {rejected_error}"
    );

    let first = run(&git_binary(), "production first");
    assert!(
        first.status.success(),
        "first startup failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(String::from_utf8_lossy(&first.stdout).contains("production first"));

    let second = run(&git_binary(), "production second");
    assert!(
        second.status.success(),
        "resumed startup failed: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert!(String::from_utf8_lossy(&second.stdout).contains("production second"));
    assert!(session_root.join("segments/seg-000001.evej").is_file());
    let _ = std::fs::remove_dir_all(&root);
}
