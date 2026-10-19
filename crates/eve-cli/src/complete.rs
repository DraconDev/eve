//! Pure completion candidates and bounded prompt history for the
//! interactive prompt loop.
//!
//! No terminal handling lives here: the editor in `plain.rs` owns
//! input bytes, this module owns strings. Candidates are a pure
//! function of a [`CompletionContext`] snapshot plus the line and
//! cursor, so every source (commands, models, paths, sessions) is
//! unit-testable without a terminal. History is a bounded,
//! owner-only line file beside the credential store; it is never
//! journaled and never fed back to a provider.

use std::path::PathBuf;

/// Cap on candidates handed to the editor for one Tab press. A
/// directory with thousands of entries must not turn one keystroke
/// into an unbounded allocation or a screen-filling list.
pub(crate) const MAX_CANDIDATES: usize = 64;

/// History bounds. The entry cap and the byte cap both apply: the
/// byte cap is what a hostile or accidental paste hits first, the
/// entry cap is what normal use hits. A single line longer than
/// [`MAX_HISTORY_LINE_BYTES`] is not persisted at all.
pub(crate) const MAX_HISTORY_ENTRIES: usize = 500;
pub(crate) const MAX_HISTORY_BYTES: usize = 64 * 1024;
pub(crate) const MAX_HISTORY_LINE_BYTES: usize = 4096;

/// Env override for the history file location, mirroring
/// `EVE_CREDENTIALS_FILE` for the credential store.
pub(crate) const HISTORY_FILE_ENV: &str = "EVE_HISTORY_FILE";

/// The offset of the first whole line in `bytes` whose tail fits in
/// `limit` bytes.
///
/// The reader and the writer must agree on which end of the history
/// file is the one that gives way. The writer drops whole lines from
/// the front, so the newest entries are the ones it keeps; a reader
/// that cut at a byte offset instead kept the oldest ones and threw
/// the newest away, and the cut could land inside a multi-byte
/// character, which then went missing with no diagnostic.
fn whole_line_start(bytes: &[u8], limit: usize) -> usize {
    if bytes.len() <= limit {
        return 0;
    }
    let mut start = 0;
    while bytes.len() - start > limit {
        match bytes[start..].iter().position(|byte| *byte == b'\n') {
            Some(at) => start += at + 1,
            None => return bytes.len(),
        }
    }
    start
}

/// Everything one Tab press may draw on, snapshotted by the session
/// at press time so a mid-session `/model` switch or `/checkpoint`
/// is reflected by the next line.
#[derive(Debug, Default, Clone)]
pub(crate) struct CompletionContext {
    /// Session-surface command names (canonical plus aliases), no `/`.
    pub commands: Vec<String>,
    /// Contributed `owner/command` names the trust standing permits.
    pub contrib: Vec<String>,
    /// Provider names a `/model` switch may name.
    pub providers: Vec<String>,
    /// The live provider, whose catalog feeds one-arg `/model`.
    pub live_provider: Option<String>,
    /// Cached model ids per provider name.
    pub models: Vec<(String, Vec<String>)>,
    /// Durable session ids under the session root, for `/resume`.
    pub sessions: Vec<String>,
    /// Named journal snapshots, for `/restore`.
    pub checkpoints: Vec<String>,
    /// Theme names on disk, for `/styles <name>`.
    pub styles: Vec<String>,
    /// Connected MCP server names, for `/mcp disconnect <server>`.
    pub mcp_servers: Vec<String>,
    /// Base directory for relative path completion (project dir).
    pub cwd: PathBuf,
}

/// One completion result: replace `line[start..cursor]` with any of
/// `candidates` (full token replacements, already filtered to the
/// typed prefix and capped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Completion {
    pub start: usize,
    pub candidates: Vec<String>,
}

/// Candidates for the token ending at `cursor` in `line`, or `None`
/// when this position has no completion source. An empty candidate
/// list and `None` both leave the line untouched in the editor; the
/// distinction exists only so callers can tell "no source" apart
/// from "source, no matches" in tests.
pub(crate) fn candidates(ctx: &CompletionContext, line: &str, cursor: usize) -> Option<Completion> {
    let cursor = floor_boundary(line, cursor.min(line.len()));
    let head = &line[..cursor];
    let start = token_start(head);
    let token = &head[start..];

    if start == 0 {
        if let Some(name) = token.strip_prefix('/') {
            let mut all: Vec<String> = ctx
                .commands
                .iter()
                .chain(ctx.contrib.iter())
                .filter(|candidate| candidate.starts_with(name))
                .map(|candidate| format!("/{candidate}"))
                .collect();
            return Some(finish(start, &mut all));
        }
        if path_like(token) {
            let mut found = path_candidates(ctx, token);
            return Some(finish(start, &mut found));
        }
        return None;
    }

    let mut prior = head[..start].split_whitespace();
    let command_token = prior.next()?;
    if !command_token.starts_with('/') {
        if path_like(token) {
            let mut found = path_candidates(ctx, token);
            return Some(finish(start, &mut found));
        }
        return None;
    }
    let command = &command_token[1..];
    let prior_args: Vec<&str> = prior.collect();
    let arg_index = prior_args.len(); // 0 = first argument

    let mut found: Vec<String> = match command {
        "model" => model_candidates(ctx, arg_index, &prior_args, token),
        "policy" if arg_index == 0 => fixed(&["allow", "ask", "deny"], token),
        "trust" if arg_index == 0 => fixed(&["always", "never", "forget"], token),
        "loadout" if arg_index == 0 => fixed(&["default", "coding"], token),
        "goal" if arg_index == 0 => fixed(&["open", "report", "done", "block", "status"], token),
        "styles" if arg_index == 0 => {
            let mut verbs: Vec<String> = ["show", "reload", "reset", "list"]
                .iter()
                .map(|verb| verb.to_string())
                .collect();
            verbs.extend(ctx.styles.iter().cloned());
            filter_prefix(&verbs, token)
        }
        "resume" | "continue" if arg_index == 0 => filter_prefix(&ctx.sessions, token),
        "restore" if arg_index == 0 => filter_prefix(&ctx.checkpoints, token),
        "edit" | "import" | "export" if arg_index == 0 => path_candidates(ctx, token),
        "share" => match arg_index {
            0 => fixed(&["export", "import", "verify"], token),
            1 => path_candidates(ctx, token),
            _ => Vec::new(),
        },
        "mcp" => match (arg_index, prior_args.first().copied()) {
            (0, _) => fixed(&["connect", "list", "disconnect"], token),
            (1, Some("disconnect")) => filter_prefix(&ctx.mcp_servers, token),
            _ if path_like(token) => path_candidates(ctx, token),
            _ => Vec::new(),
        },
        _ if path_like(token) => path_candidates(ctx, token),
        _ => Vec::new(),
    };
    Some(finish(start, &mut found))
}

/// Longest common character prefix of the candidates, the text an
/// editor may insert on Tab when several candidates remain.
pub(crate) fn common_prefix(candidates: &[String]) -> String {
    let Some((first, rest)) = candidates.split_first() else {
        return String::new();
    };
    let mut prefix: Vec<char> = first.chars().collect();
    for candidate in rest {
        let chars: Vec<char> = candidate.chars().collect();
        let shared = prefix
            .iter()
            .zip(chars.iter())
            .take_while(|(left, right)| left == right)
            .count();
        prefix.truncate(shared);
        if prefix.is_empty() {
            break;
        }
    }
    prefix.into_iter().collect()
}

fn finish(start: usize, candidates: &mut Vec<String>) -> Completion {
    candidates.sort();
    candidates.dedup();
    candidates.truncate(MAX_CANDIDATES);
    Completion {
        start,
        candidates: std::mem::take(candidates),
    }
}

fn filter_prefix(values: &[String], prefix: &str) -> Vec<String> {
    values
        .iter()
        .filter(|value| value.starts_with(prefix))
        .cloned()
        .collect()
}

fn fixed(values: &[&str], prefix: &str) -> Vec<String> {
    values
        .iter()
        .filter(|value| value.starts_with(prefix))
        .map(|value| value.to_string())
        .collect()
}

fn model_candidates(
    ctx: &CompletionContext,
    arg_index: usize,
    prior_args: &[&str],
    token: &str,
) -> Vec<String> {
    match arg_index {
        0 => {
            // One argument is either a model id on the live provider,
            // a provider name (with the id to follow), or `save`.
            // Offer all three sets; the `/model` parser disambiguates
            // exactly as it does for a fully typed line.
            let mut values: Vec<String> = ctx.providers.clone();
            values.push("save".to_string());
            if let Some(live) = &ctx.live_provider {
                values.extend(models_for(ctx, live).iter().cloned());
            }
            filter_prefix(&values, token)
        }
        1 => {
            let Some(provider) = prior_args.first() else {
                return Vec::new();
            };
            filter_prefix(models_for(ctx, provider), token)
        }
        _ => Vec::new(),
    }
}

fn models_for<'a>(ctx: &'a CompletionContext, provider: &str) -> &'a [String] {
    let wanted = eve_config::credentials::normalize_provider(provider);
    for (name, models) in &ctx.models {
        if name == provider
            || eve_config::credentials::normalize_provider(name) == wanted && wanted.is_some()
        {
            return models;
        }
    }
    &[]
}

/// A token the filesystem should complete: anything already naming
/// a path (separator, home, dot-relative) rather than a bare word,
/// so ordinary prompt words never become surprise file lists.
fn path_like(token: &str) -> bool {
    token.contains('/') || token.starts_with('.') || token.starts_with('~')
}

fn path_candidates(ctx: &CompletionContext, token: &str) -> Vec<String> {
    let (dir_part, file_prefix) = match token.rfind('/') {
        Some(at) => (&token[..=at], &token[at + 1..]),
        None => ("", token),
    };
    let base: PathBuf = if let Some(rest) = dir_part.strip_prefix("~/") {
        let Some(home) = std::env::var_os("HOME") else {
            return Vec::new();
        };
        PathBuf::from(home).join(rest)
    } else if dir_part.starts_with('/') {
        PathBuf::from(dir_part)
    } else if dir_part.is_empty() {
        ctx.cwd.clone()
    } else {
        ctx.cwd.join(dir_part)
    };
    let Ok(entries) = std::fs::read_dir(&base) else {
        return Vec::new();
    };
    let mut found: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(file_prefix) {
            continue;
        }
        if name.starts_with('.') && !file_prefix.starts_with('.') {
            continue;
        }
        let suffix = if entry.path().is_dir() { "/" } else { "" };
        found.push(format!("{dir_part}{name}{suffix}"));
        if found.len() >= MAX_CANDIDATES {
            break;
        }
    }
    found
}

fn token_start(head: &str) -> usize {
    head.char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
        .map_or(0, |(at, ch)| at + ch.len_utf8())
}

fn floor_boundary(text: &str, at: usize) -> usize {
    let mut at = at;
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

// -------------------------------------------------------------------
// Prompt history
// -------------------------------------------------------------------

static HISTORY_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Bounded in-memory prompt history with an owner-only file behind
/// it. Entries are oldest-first; navigation state lives in the
/// editor, not here.
#[derive(Debug, Default)]
pub(crate) struct History {
    path: Option<PathBuf>,
    entries: Vec<String>,
}

impl History {
    /// The default history path: `EVE_HISTORY_FILE` when set,
    /// otherwise `history.txt` beside the credential store (the same
    /// directory `catalog-*.json` lives in). `None` keeps history in
    /// memory only, which is the honest fallback when no home or
    /// credential path can be named.
    pub(crate) fn default_path() -> Option<PathBuf> {
        if let Some(path) = std::env::var_os(HISTORY_FILE_ENV) {
            if !path.is_empty() {
                return Some(PathBuf::from(path));
            }
        }
        eve_config::credentials::default_path()
            .ok()
            .and_then(|path| {
                path.parent()
                    .filter(|dir| !dir.as_os_str().is_empty())
                    .map(|dir| dir.join("history.txt"))
            })
    }

    /// Load history from `path` (or memory-only when `None`). A
    /// missing or malformed file loads as empty: history is a
    /// convenience, never a precondition for the prompt loop.
    pub(crate) fn load(path: Option<PathBuf>) -> Self {
        let mut entries: Vec<String> = Vec::new();
        if let Some(path) = &path {
            if let Ok(bytes) = std::fs::read(path) {
                // The same shape the writer uses: drop whole lines
                // from the front until the tail fits. A byte-offset
                // cut kept the OLDEST entries, discarded the newest
                // ones the writer had just kept, and could land
                // inside a multi-byte character, which then went
                // missing with no diagnostic.
                let start = whole_line_start(&bytes, MAX_HISTORY_BYTES);
                for raw in bytes[start..].split(|byte| *byte == b'\n') {
                    if raw.len() > MAX_HISTORY_LINE_BYTES {
                        continue;
                    }
                    let Ok(line) = std::str::from_utf8(raw) else {
                        continue;
                    };
                    let line = line.trim_end_matches('\r');
                    if !line.is_empty() {
                        entries.push(line.to_string());
                    }
                }
            }
        }
        let excess = entries.len().saturating_sub(MAX_HISTORY_ENTRIES);
        if excess > 0 {
            entries.drain(..excess);
        }
        Self { path, entries }
    }

    pub(crate) fn entries(&self) -> &[String] {
        &self.entries
    }
    /// Record one submitted line and persist best-effort. Empty,
    /// oversized, control-bearing, and credential-shaped lines are
    /// not recorded: the history file must never become a second
    /// credential store.
    pub(crate) fn push(&mut self, line: &str) {
        let line = line.trim();
        if line.is_empty()
            || line.len() > MAX_HISTORY_LINE_BYTES
            || line.chars().any(char::is_control)
            || looks_secret(line)
        {
            return;
        }
        self.entries.retain(|entry| entry != line);
        self.entries.push(line.to_string());
        let excess = self.entries.len().saturating_sub(MAX_HISTORY_ENTRIES);
        if excess > 0 {
            self.entries.drain(..excess);
        }
        self.save();
    }

    fn save(&self) {
        let Some(path) = &self.path else {
            return;
        };
        let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) else {
            return;
        };
        if std::fs::create_dir_all(parent).is_err() {
            return;
        }
        let mut text = String::new();
        for entry in &self.entries {
            text.push_str(entry);
            text.push('\n');
        }
        if text.len() > MAX_HISTORY_BYTES {
            // Drop whole lines from the front until the tail fits. A
            // byte-offset cut (`text[text.len() - MAX_HISTORY_BYTES..]`)
            // can land inside a multi-byte character and panic, and
            // the half line it leaves is not an entry anyway.
            let mut start = 0;
            while text.len() - start > MAX_HISTORY_BYTES {
                match text[start..].find('\n') {
                    Some(at) => start += at + 1,
                    None => {
                        start = text.len();
                        break;
                    }
                }
            }
            text = text[start..].to_string();
        }
        // Same placement as the credential store: exclusive temp
        // created 0600 while still empty, filled, renamed over.
        let pid = std::process::id();
        for _ in 0..32 {
            let id = HISTORY_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let tmp = path.with_extension(format!("{pid}-{id}.tmp"));
            #[cfg(unix)]
            use std::os::unix::fs::OpenOptionsExt as _;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            options.mode(0o600);
            let file = match options.open(&tmp) {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => return,
            };
            let written = (|| -> std::io::Result<()> {
                use std::io::Write;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
                }
                let mut file = file;
                file.write_all(text.as_bytes())?;
                drop(file);
                std::fs::rename(&tmp, path)
            })();
            if written.is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
            return;
        }
    }
}

/// A line that must not be persisted: names a credential variable
/// or carries a long token-shaped value. Deliberately conservative
/// toward *skipping* — a prompt lost from history costs a retype, a
/// persisted secret costs more.
fn looks_secret(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    if lower.contains("api_key")
        || lower.contains("api-key")
        || lower.contains("access_token")
        || lower.contains("password")
    {
        return true;
    }
    line.split_whitespace().any(|token| {
        token.len() >= 40
            && token
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    })
}

impl CompletionContext {
    /// Every command token the first position may offer, as a set:
    /// used by tests to assert aliases ride along with canonicals.
    #[cfg(test)]
    fn command_set(&self) -> std::collections::BTreeSet<&str> {
        self.commands
            .iter()
            .chain(self.contrib.iter())
            .map(String::as_str)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> CompletionContext {
        CompletionContext {
            commands: vec![
                "help".into(),
                "model".into(),
                "models".into(),
                "policy".into(),
                "resume".into(),
                "continue".into(),
                "restore".into(),
                "edit".into(),
                "styles".into(),
                "mcp".into(),
                "loadout".into(),
            ],
            contrib: vec!["team/deploy".into()],
            providers: vec!["agnes".into(), "mock".into()],
            live_provider: Some("mock".into()),
            models: vec![
                ("mock".into(), vec!["mock-model".into(), "mock-fast".into()]),
                ("agnes".into(), vec!["agnes-flash".into()]),
            ],
            sessions: vec!["chat".into(), "chat-1".into()],
            checkpoints: vec!["before-refactor".into()],
            styles: vec!["solar".into()],
            mcp_servers: vec!["fs-server".into()],
            cwd: std::env::temp_dir(),
        }
    }

    fn complete(ctx: &CompletionContext, line: &str) -> Vec<String> {
        candidates(ctx, line, line.len())
            .map(|completion| completion.candidates)
            .unwrap_or_default()
    }

    #[test]
    fn completion_slash_commands_come_from_registry_names() {
        let ctx = ctx();
        assert_eq!(complete(&ctx, "/mod"), vec!["/model", "/models"]);
        assert_eq!(complete(&ctx, "/team/d"), vec!["/team/deploy"]);
        assert_eq!(complete(&ctx, "/h"), vec!["/help"]);
        assert!(ctx.command_set().contains("continue"));
        // The replacement starts at the slash, not mid-token.
        let completion = candidates(&ctx, "/mod", 4).expect("candidates exist");
        assert_eq!(completion.start, 0);
    }

    #[test]
    fn completion_model_first_arg_unions_providers_models_and_save() {
        let ctx = ctx();
        assert_eq!(
            complete(&ctx, "/model mo"),
            vec!["mock", "mock-fast", "mock-model"]
        );
        assert_eq!(complete(&ctx, "/model ag"), vec!["agnes"]);
        assert_eq!(complete(&ctx, "/model sa"), vec!["save"]);
    }

    #[test]
    fn completion_model_second_arg_reads_that_providers_catalog() {
        let ctx = ctx();
        assert_eq!(complete(&ctx, "/model agnes ag"), vec!["agnes-flash"]);
        assert_eq!(complete(&ctx, "/model mock mock-f"), vec!["mock-fast"]);
        assert!(complete(&ctx, "/model a b c").is_empty());
    }

    #[test]
    fn completion_enum_and_session_arguments() {
        let ctx = ctx();
        assert_eq!(complete(&ctx, "/policy a"), vec!["allow", "ask"]);
        assert_eq!(complete(&ctx, "/loadout c"), vec!["coding"]);
        assert_eq!(complete(&ctx, "/resume ch"), vec!["chat", "chat-1"]);
        assert_eq!(complete(&ctx, "/restore be"), vec!["before-refactor"]);
        assert_eq!(complete(&ctx, "/styles so"), vec!["solar"]);
        assert_eq!(complete(&ctx, "/styles s"), vec!["show", "solar"]);
        assert_eq!(complete(&ctx, "/mcp disconnect f"), vec!["fs-server"]);
    }

    #[test]
    fn completion_paths_read_the_real_directory() {
        let dir = eve_test_support::scratch::scratch("eve-complete-paths");
        std::fs::write(dir.join("hello.py"), "x").unwrap();
        std::fs::write(dir.join("help.md"), "x").unwrap();
        std::fs::write(dir.join("other.txt"), "x").unwrap();
        std::fs::write(dir.join(".hidden"), "x").unwrap();
        std::fs::create_dir(dir.join("heapdir")).unwrap();
        let mut ctx = ctx();
        ctx.cwd = dir.clone();
        assert_eq!(
            complete(&ctx, "/edit he"),
            vec!["heapdir/", "hello.py", "help.md"]
        );
        assert_eq!(complete(&ctx, "/edit .h"), vec![".hidden"]);
        assert_eq!(complete(&ctx, "/edit heapdir/"), Vec::<String>::new());
        // A bare prompt word is not a path until it looks like one.
        assert!(candidates(&ctx, "hel", 3).is_none());
        assert!(complete(&ctx, "./he").contains(&"./hello.py".to_string()));
    }

    #[test]
    fn completion_common_prefix_extends_only_shared_text() {
        assert_eq!(
            common_prefix(&["/model".into(), "/models".into()]),
            "/model"
        );
        assert_eq!(common_prefix(&[]), "");
        assert_eq!(common_prefix(&["alpha".into()]), "alpha");
    }

    /// The reader and the writer must agree on which end of the
    /// history file gives way. The writer drops whole lines from the
    /// front, so the newest entries are the ones it keeps; a reader
    /// that cut at a byte offset kept the oldest ones and threw the
    /// newest away, and the cut could land inside a multi-byte
    /// character, which then went missing with no diagnostic.
    #[test]
    fn the_history_reader_keeps_the_newest_entries_and_whole_lines() {
        let dir = eve_test_support::scratch::scratch("eve-history-reader");
        let path = dir.join("history.txt");
        let mut text = String::new();
        for index in 0..2000 {
            text.push_str(&format!("{index:04} "));
            text.push_str(&"x".repeat(40));
            text.push('\n');
        }
        assert!(
            text.len() > MAX_HISTORY_BYTES,
            "the fixture exceeds the cap: {} bytes",
            text.len()
        );
        std::fs::write(&path, &text).expect("write");
        let history = History::load(Some(path.clone()));
        let entries = history.entries();
        assert!(!entries.is_empty(), "the file loads");
        assert_eq!(
            entries.last().map(String::as_str),
            Some("1999 xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"),
            "the newest entry survives the truncation"
        );
        assert_ne!(
            entries.first().map(String::as_str),
            Some("0000 xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"),
            "the oldest entry is the one that gives way"
        );
        // Every loaded entry is a whole line: no cut ever lands
        // inside one.
        for entry in entries {
            assert_eq!(
                entry.len(),
                45,
                "every loaded entry is a whole line: {entry:?}"
            );
        }
    }

    #[test]
    fn history_is_bounded_deduped_and_never_persists_secrets() {
        let dir = eve_test_support::scratch::scratch("eve-history");
        let path = dir.join("history.txt");
        let mut history = History::load(Some(path.clone()));
        history.push("first prompt");
        history.push("second prompt");
        history.push("first prompt");
        history.push(&"x".repeat(64));
        history.push("export API_KEY=whatever-it-is");
        history.push("");
        assert_eq!(history.entries(), ["second prompt", "first prompt"]);

        let reloaded = History::load(Some(path.clone()));
        assert_eq!(reloaded.entries(), history.entries());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "history file is owner-only");
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("whatever-it-is"));
    }

    /// The history file is capped in bytes, and the cap is applied to
    /// the whole file. A byte-offset cut can land inside a multi-byte
    /// character, and slicing there panics — a prompt with an accent
    /// in it is enough to reach it, and the panic takes the prompt
    /// loop down with it.
    #[test]
    fn history_survives_a_multibyte_cut_at_the_byte_cap() {
        let dir = eve_test_support::scratch::scratch("eve-history-multibyte");
        let path = dir.join("history.txt");
        let mut history = History::load(Some(path.clone()));
        // Lay the entries out so the byte cap cuts exactly at a
        // multi-byte character. The cap applies to the file as it
        // stands, so the cut that matters is the one taken by the
        // first save that passes the cap — not the last.
        let per_line = 700;
        let entry_bytes = per_line + 1;
        let first_over = MAX_HISTORY_BYTES / entry_bytes + 1;
        let total = first_over * entry_bytes;
        assert!(total > MAX_HISTORY_BYTES, "the fixture exceeds the cap");
        let cut = total - MAX_HISTORY_BYTES;
        let offset = cut % entry_bytes;
        assert!(
            offset >= 5 && offset + 3 <= per_line,
            "the cut lands inside a line: {offset}"
        );
        // Filler that is neither secret-shaped nor space-terminated:
        // a run of forty plain characters is a token the history
        // refuses to keep, and a trailing space would be trimmed and
        // change the line's length.
        let filler = |bytes: usize| -> String {
            let mut out = String::new();
            let mut written = 0;
            while written + 21 <= bytes {
                out.push_str(&"x".repeat(20));
                out.push(' ');
                written += 21;
            }
            out.push_str(&"x".repeat(bytes - written));
            out
        };
        for index in 0..first_over {
            let prefix = format!("{index:03} ");
            // The character straddles the cut: its first byte sits
            // just before it, so the cut lands on the second byte of
            // a two-byte character — inside it, not on its edge.
            let head = filler(offset - 1 - prefix.len());
            let tail = filler(per_line - prefix.len() - head.len() - 2);
            let line = format!("{prefix}{head}é{tail}");
            assert_eq!(line.len(), per_line, "every line is the same length");
            history.push(&line);
        }
        let written = std::fs::read(&path).expect("history file written");
        assert!(
            written.len() <= MAX_HISTORY_BYTES,
            "the file stays under the byte cap: {}",
            written.len()
        );
        let text = String::from_utf8(written).expect("the file is valid UTF-8");
        assert!(
            text.lines()
                .all(|line| line.len() <= MAX_HISTORY_LINE_BYTES),
            "the file holds whole lines only"
        );
    }

    #[test]
    fn history_caps_entries_and_survives_malformed_files() {
        let dir = eve_test_support::scratch::scratch("eve-history-cap");
        let path = dir.join("history.txt");
        let mut history = History::load(Some(path.clone()));
        for index in 0..MAX_HISTORY_ENTRIES + 10 {
            history.push(&format!("prompt {index}"));
        }
        assert_eq!(history.entries().len(), MAX_HISTORY_ENTRIES);
        assert_eq!(history.entries()[0], "prompt 10");

        std::fs::write(&path, b"ok line\n\xffnot utf8\n").unwrap();
        let reloaded = History::load(Some(path));
        assert_eq!(reloaded.entries(), ["ok line"]);
    }
}
