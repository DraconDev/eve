//! Read-only credential & catalog bridge for SubQ Savant and locally installed harnesses (Pi / OpenCode).
//!
//! Credentials remain in their own operator-owned stores (`~/.config/subq/key`,
//! `~/.pi/agent/auth.json`, `~/.local/share/opencode/auth.json`, or explicit `EVE_OPENCODE_AUTH_FILE` / `EVE_PI_AUTH_FILE` /
//! `EVE_SUBQ_KEY_FILE`). Eve reads them read-only at resolution time without copying
//! secrets into `credentials.env`. Eve's own env vars and `credentials.env` still win.
//!
//! A login another tool keeps in the home directory is only *offered* until the
//! operator says yes; the yes is one line in `shared-logins` beside Eve's own store,
//! naming the provider and the tool.
//! Naming a source file through its environment variable is itself that yes.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use eve_config::credentials::{
    normalize_provider, AuthSource, CredentialEntries, CredentialsError, ProviderCredentials,
    CREDENTIALS_FILE_ENV,
};
use eve_provider::{default_base_url, shape_for_provider, ApiShape, JVal};

/// Explicitly enables the OpenCode auth bridge and selects its source file.
pub const OPENCODE_AUTH_FILE_ENV: &str = "EVE_OPENCODE_AUTH_FILE";
/// Explicit path override for Pi's `auth.json` (defaults to `$HOME/.pi/agent/auth.json` when ambient).
pub const PI_AUTH_FILE_ENV: &str = "EVE_PI_AUTH_FILE";
/// Explicit path override for SubQ Savant's key file (defaults to `$HOME/.config/subq/key` when ambient).
pub const SUBQ_KEY_FILE_ENV: &str = "EVE_SUBQ_KEY_FILE";
/// Explicit path override for Pi's `models.json`.
pub const PI_MODELS_FILE_ENV: &str = "EVE_PI_MODELS_FILE";
/// Explicit path override for Pi's `models-store.json`.
pub const PI_MODELS_STORE_FILE_ENV: &str = "EVE_PI_MODELS_STORE_FILE";

const MAX_KEY_BYTES: usize = 8192;
const MAX_AUTH_BYTES: usize = 1 << 20;
const MAX_MODELS_FILE_BYTES: usize = 8 << 20;
const OAUTH_EXPIRY_SKEW_SECS: u64 = 30;
const MAX_PI_CATALOG_PER_PROVIDER: usize = 512;

/// Eve provider name, source auth field, normalized Eve name for `EVE_OPENCODE_AUTH_FILE`.
const OPENCODE_BRIDGES: &[(&str, &str, &str)] = &[
    ("opencode-go", "opencode-go", "opencode_go"),
    (
        "minimax-coding-plan",
        "minimax-coding-plan",
        "minimax_coding_plan",
    ),
];

/// Metadata for a model discovered from Pi's `models.json` or `models-store.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiModelInfo {
    pub id: String,
    pub label: String,
    pub reasoning: bool,
    pub image_input: bool,
    pub context_tokens: Option<u64>,
    /// The effort names it takes, when Pi would send them the way Eve does.
    pub efforts: Option<eve_provider::EffortNames>,
    /// The reply cap to ask for, when Eve reaches the model as Pi would.
    pub output: Option<eve_provider::OutputCap>,
}

/// The reply cap Pi's list gives a model, held to a quarter of its window so
/// that asking for it never crowds out the conversation. Like Pi, the older
/// field name goes only to the hosts that need it, or where the list says so.
fn declared_output(model: &JVal, base_url: Option<&str>) -> Option<eve_provider::OutputCap> {
    const OLD_FIELD_HOSTS: &[&str] = &[
        "chutes.ai",
        "moonshot.",
        "gateway.ai.cloudflare.com",
        "together.",
        "nvidia.com",
        "ant-ling.com",
    ];
    let whole = |key: &str| model.get(key).and_then(JVal::as_u64).filter(|&n| n > 0);
    let tokens = whole("maxTokens")?.min(whole("contextWindow").map_or(32_000, |w| w / 4));
    let field = model
        .get("compat")
        .and_then(|compat| compat.get("maxTokensField"))
        .and_then(JVal::as_str);
    Some(eve_provider::OutputCap {
        tokens: u32::try_from(tokens).ok().filter(|&n| n > 0)?,
        old_field: match field {
            Some(name) => name == "max_tokens",
            None => base_url.is_some_and(|url| OLD_FIELD_HOSTS.iter().any(|h| url.contains(h))),
        },
    })
}

/// The effort names Pi's list gives a model, or `None` when it takes no
/// level or takes it in a form Eve does not send. Pi's rules: a level the
/// map leaves out keeps its own name, except the top two, which must be
/// named, and `null` refuses a level.
fn declared_efforts(model: &JVal) -> Option<eve_provider::EffortNames> {
    use eve_provider::ThinkingLevel;
    let compat = |key: &str| model.get("compat").and_then(|compat| compat.get(key));
    if !matches!(model.get("reasoning"), Some(JVal::Bool(true)))
        || matches!(compat("supportsReasoningEffort"), Some(JVal::Bool(false)))
        || compat("thinkingFormat").is_some_and(|format| format.as_str() != Some("openai"))
    {
        return None;
    }
    eve_provider::EffortNames::new(|level| {
        let name = level.to_string();
        match model.get("thinkingLevelMap").and_then(|map| map.get(&name)) {
            Some(value) => value
                .as_str()
                .filter(|name| {
                    (1..=32).contains(&name.len())
                        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
                .map(str::to_string),
            None => (!matches!(level, ThinkingLevel::XHigh | ThinkingLevel::Max)).then_some(name),
        }
    })
}

/// Whether `model` takes a thinking level: the built-in table knows it, or
/// Pi's list gives its effort names.
pub fn takes_thinking(provider: &str, model: &str) -> bool {
    eve_provider::thinking_supported(shape_for_provider(provider), model)
        || pi_catalog_models(provider)
            .iter()
            .any(|known| known.id == model && known.efforts.is_some())
}

/// Whether `model` takes images: the built-in table knows it, or Pi's list
/// says so.
pub fn takes_images(provider: &str, model: &str) -> bool {
    eve_provider::image_supported(shape_for_provider(provider), model)
        || pi_catalog_models(provider)
            .iter()
            .any(|known| known.id == model && known.image_input)
}

/// An endpoint adapter for `provider` that knows what Pi's list says its
/// models take: effort names and images. The request names the model.
pub fn live_adapter(
    provider: &str,
    url: &str,
    api_key: &str,
) -> Result<eve_provider::OpenAiAdapter, eve_provider::ProviderError> {
    let mut adapter = eve_provider::OpenAiAdapter::with_shape(
        &eve_provider::ProviderConfig::new(url, api_key, eve_provider::UNSET_MODEL),
        shape_for_provider(provider),
    )?;
    for model in pi_catalog_models(provider) {
        if model.image_input {
            adapter.set_image_input(&model.id);
        }
        if let Some(names) = model.efforts {
            adapter.set_effort_names(&model.id, names);
        }
        if let Some(cap) = model.output {
            adapter.set_output_cap(&model.id, cap);
        }
    }
    Ok(adapter)
}

fn ambient_home_bridge_enabled() -> bool {
    std::env::var_os(CREDENTIALS_FILE_ENV).is_none()
}

fn env_path_or_default(
    env_name: &str,
    default_rel: &[&str],
    allow_ambient: bool,
) -> Option<PathBuf> {
    if let Some(raw) = std::env::var_os(env_name) {
        if raw.is_empty() {
            return None;
        }
        return Some(PathBuf::from(raw));
    }
    if !allow_ambient {
        return None;
    }
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    let mut path = PathBuf::from(home);
    for segment in default_rel {
        path.push(segment);
    }
    Some(path)
}

/// A login another tool keeps on this machine that Eve could use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedLogin {
    /// Normalized Eve provider name.
    pub provider: String,
    /// The tool that owns the login.
    pub source: &'static str,
    /// Whether the operator allowed Eve to use it.
    pub allowed: bool,
}

const SUBQ: &str = "SubQ";
const PI: &str = "Pi";
const OPENCODE: &str = "OpenCode";

const SHARED_LOGINS_FILE: &str = "shared-logins";
const MAX_SHARED_LOGINS_BYTES: usize = 64 << 10;

fn shared_logins_path() -> Option<PathBuf> {
    let store = eve_config::credentials::default_path().ok()?;
    Some(store.with_file_name(SHARED_LOGINS_FILE))
}

/// The logins the operator allowed, as (normalized provider, tool). A yes
/// covers one provider from one tool: allowing Pi's key never brings in
/// another tool's key for the same service.
fn allowed_logins() -> BTreeSet<(String, String)> {
    shared_logins_path()
        .and_then(|path| read_bounded_file(&path, MAX_SHARED_LOGINS_BYTES))
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .map(|text| {
            text.lines()
                .filter_map(|line| {
                    let (provider, source) = line.trim().split_once(' ')?;
                    Some((normalize_provider(provider)?, source.trim().to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn login_allowed(provider: &str, source: &str) -> bool {
    allowed_logins().contains(&(provider.to_string(), source.to_string()))
}

fn named_explicitly(env_name: &str) -> bool {
    std::env::var_os(env_name).is_some_and(|value| !value.is_empty())
}

/// Every login found in another tool's store, allowed or not, one per
/// provider and tool. No key leaves this module.
pub fn shared_logins() -> Vec<SharedLogin> {
    let allowed = allowed_logins();
    let mut found = Vec::new();
    let mut add = |provider: String, source: &'static str, named: bool| {
        found.push(SharedLogin {
            allowed: named || allowed.contains(&(provider.clone(), source.to_string())),
            provider,
            source,
        });
    };
    if subq_file_key().is_some() {
        add(
            "subq".to_string(),
            SUBQ,
            named_explicitly(SUBQ_KEY_FILE_ENV),
        );
    }
    for (norm, login) in pi_logins() {
        // Eve reads SubQ's key where SubQ keeps it.
        if norm == "subq" && !login.from_auth_file {
            continue;
        }
        if pi_compatible_base_url(&norm, &login.raw_name).is_some() {
            let named = login.allowed(&norm);
            add(norm, PI, named);
        }
    }
    for norm in opencode_home_entries().into_keys() {
        add(norm, OPENCODE, false);
    }
    found
}

/// Lets Eve use one tool's login for `provider`, in place of any other tool's.
/// Without a `source`, the first tool that has the login is used. Returns the
/// tool now in use.
pub fn allow_shared_login(provider: &str, source: Option<&str>) -> Result<&'static str, String> {
    let name = normalize_provider(provider).ok_or("unknown provider")?;
    let login = shared_logins()
        .into_iter()
        .find(|login| {
            login.provider == name
                && source.is_none_or(|source| login.source.eq_ignore_ascii_case(source))
        })
        .ok_or_else(|| {
            format!(
                "no login for {name} was found in {}",
                source.unwrap_or("another tool")
            )
        })?;
    let mut allowed = allowed_logins();
    allowed.retain(|(provider, _)| *provider != name);
    allowed.insert((name, login.source.to_string()));
    save_allowed_logins(&allowed)?;
    Ok(login.source)
}

/// Stops using another tool's login. Reports whether one was in use.
pub fn stop_shared_login(provider: &str) -> Result<bool, String> {
    let name = normalize_provider(provider).ok_or("unknown provider")?;
    let mut allowed = allowed_logins();
    let before = allowed.len();
    allowed.retain(|(provider, _)| *provider != name);
    if allowed.len() == before {
        return Ok(false);
    }
    save_allowed_logins(&allowed)?;
    Ok(true)
}

fn save_allowed_logins(allowed: &BTreeSet<(String, String)>) -> Result<(), String> {
    let path = shared_logins_path().ok_or("cannot find Eve's config folder")?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let text: String = allowed
        .iter()
        .map(|(provider, source)| format!("{provider} {source}\n"))
        .collect();
    crate::session::write_file_atomic(&path, text.as_bytes())
        .map_err(|error| format!("cannot save {}: {error}", path.display()))
}

fn opencode_auth_file() -> Option<PathBuf> {
    std::env::var_os(OPENCODE_AUTH_FILE_ENV)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
}

/// OpenCode's own store, read only for logins the operator may allow.
/// Setting `EVE_OPENCODE_AUTH_FILE` at all replaces this lookup.
fn opencode_home_auth_file() -> Option<PathBuf> {
    if !ambient_home_bridge_enabled() || std::env::var_os(OPENCODE_AUTH_FILE_ENV).is_some() {
        return None;
    }
    let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let data = match set("XDG_DATA_HOME") {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(set("HOME")?).join(".local/share"),
    };
    Some(data.join("opencode").join("auth.json"))
}

/// API keys in OpenCode's store, by normalized provider, for services Eve has
/// its own address for. OpenCode's subscription sign-ins are left alone: those
/// tokens belong to that app and only it can refresh them.
fn opencode_home_entries() -> BTreeMap<String, (String, String)> {
    let Some(JVal::Obj(entries)) = opencode_home_auth_file()
        .and_then(|path| read_bounded_file(&path, MAX_AUTH_BYTES))
        .and_then(|bytes| eve_provider::parse_json_floats(&bytes).ok())
    else {
        return BTreeMap::new();
    };
    entries
        .into_iter()
        .filter_map(|(raw_name, entry)| {
            if entry.get("type")?.as_str()? != "api" {
                return None;
            }
            let norm = normalize_provider(&raw_name)?;
            let base_url = default_base_url(&norm)?.to_owned();
            // OpenCode keeps a pasted key's trailing newline.
            let key = valid_bearer(entry.get("key")?.as_str()?, true)?;
            Some((norm, (key, base_url)))
        })
        .collect()
}

fn opencode_home_credentials(norm_provider: &str) -> Option<ProviderCredentials> {
    if !login_allowed(norm_provider, OPENCODE) {
        return None;
    }
    let (api_key, base_url) = opencode_home_entries().remove(norm_provider)?;
    Some(ProviderCredentials {
        provider: norm_provider.to_string(),
        api_key,
        base_url,
        from_env: false,
        auth: AuthSource::External,
    })
}

fn pi_auth_file() -> Option<PathBuf> {
    env_path_or_default(
        PI_AUTH_FILE_ENV,
        &[".pi", "agent", "auth.json"],
        ambient_home_bridge_enabled(),
    )
}

/// Pi's own list of tool servers, for the ones the user may copy to Eve.
pub(crate) fn pi_tool_servers() -> Option<Vec<u8>> {
    let path = pi_auth_file()?.with_file_name("mcp.json");
    read_bounded_file(&path, MAX_AUTH_BYTES)
}

fn subq_key_file() -> Option<PathBuf> {
    env_path_or_default(
        SUBQ_KEY_FILE_ENV,
        &[".config", "subq", "key"],
        ambient_home_bridge_enabled(),
    )
}

fn pi_models_enabled() -> bool {
    ambient_home_bridge_enabled()
        || std::env::var_os(PI_AUTH_FILE_ENV).is_some_and(|v| !v.is_empty())
        || std::env::var_os(PI_MODELS_FILE_ENV).is_some_and(|v| !v.is_empty())
        || std::env::var_os(PI_MODELS_STORE_FILE_ENV).is_some_and(|v| !v.is_empty())
}

fn pi_models_file() -> Option<PathBuf> {
    env_path_or_default(
        PI_MODELS_FILE_ENV,
        &[".pi", "agent", "models.json"],
        pi_models_enabled(),
    )
}

fn pi_models_store_file() -> Option<PathBuf> {
    env_path_or_default(
        PI_MODELS_STORE_FILE_ENV,
        &[".pi", "agent", "models-store.json"],
        pi_models_enabled(),
    )
}

fn open_auth_file(path: &Path) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::File::open(path)
    }
}

fn read_bounded_file(path: &Path, max_bytes: usize) -> Option<Vec<u8>> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > max_bytes as u64 {
        return None;
    }
    let file = open_auth_file(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > max_bytes as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take((max_bytes + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > max_bytes {
        return None;
    }
    Some(bytes)
}

fn valid_bearer(raw: &str, trim_newlines: bool) -> Option<String> {
    let key = if trim_newlines {
        raw.trim()
    } else {
        raw.trim_matches(' ')
    };
    if key.is_empty()
        || key.len() > MAX_KEY_BYTES
        || !key.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return None;
    }
    Some(key.to_string())
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn oauth_token_unexpired(entry: &JVal) -> bool {
    let Some(exp_val) = entry.get("expires") else {
        return true;
    };
    let Some(raw_exp) = exp_val.as_u64() else {
        return false;
    };
    let exp_secs = if raw_exp > 10_000_000_000 {
        raw_exp / 1000
    } else {
        raw_exp
    };
    exp_secs > now_secs().saturating_add(OAUTH_EXPIRY_SKEW_SECS)
}

/// Reads one named bearer key from OpenCode auth (`{"<src>":{"type":"api","key":"..."}}`).
fn opencode_key_for(path: &Path, source: &str) -> Option<String> {
    let bytes = read_bounded_file(path, MAX_AUTH_BYTES)?;
    let doc = eve_provider::parse_json(&bytes).ok()?;
    let entry = doc.get(source)?;
    if entry.get("type")?.as_str()? != "api" {
        return None;
    }
    valid_bearer(entry.get("key")?.as_str()?, false)
}

fn pi_entry_bearer(entry: &JVal) -> Option<String> {
    match entry.get("type").and_then(JVal::as_str) {
        Some("api" | "api_key") | None => valid_bearer(entry.get("key")?.as_str()?, false),
        Some("oauth") => {
            if !oauth_token_unexpired(entry) {
                return None;
            }
            valid_bearer(entry.get("access")?.as_str()?, false)
        }
        _ => None,
    }
}

fn api_matches_shape(api: Option<&str>, shape: ApiShape) -> bool {
    match shape {
        ApiShape::OpenAi => matches!(api, None | Some("openai-completions" | "openai")),
        ApiShape::Anthropic => matches!(api, None | Some("anthropic-messages" | "anthropic")),
        ApiShape::Gemini => matches!(api, None | Some("google-generative-ai" | "gemini")),
    }
}

fn valid_http_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if (trimmed.starts_with("https://") || trimmed.starts_with("http://"))
        && trimmed.len() <= 512
        && !trimmed.bytes().any(|b| b <= b' ' || b == 0x7f)
    {
        Some(trimmed.to_string())
    } else {
        None
    }
}

#[derive(Debug, Clone)]
struct PiProviderModels {
    compatible_base_url: Option<String>,
    from_user_models_json: bool,
    models: Vec<PiModelInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    path: Option<PathBuf>,
    len: u64,
    modified_ns: u128,
}

fn file_stamp(path: Option<PathBuf>) -> FileStamp {
    let Some(ref p) = path else {
        return FileStamp {
            path: None,
            len: 0,
            modified_ns: 0,
        };
    };
    match std::fs::symlink_metadata(p) {
        Ok(meta) if meta.is_file() => {
            let modified_ns = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            FileStamp {
                path,
                len: meta.len(),
                modified_ns,
            }
        }
        _ => FileStamp {
            path,
            len: 0,
            modified_ns: 0,
        },
    }
}

struct CachedPiCatalog {
    models_stamp: FileStamp,
    store_stamp: FileStamp,
    by_provider: BTreeMap<String, PiProviderModels>,
}

static PI_CATALOG_CACHE: std::sync::Mutex<Option<CachedPiCatalog>> = std::sync::Mutex::new(None);

fn collect_pi_provider_models_into(
    doc: &JVal,
    is_models_json: bool,
    out_map: &mut BTreeMap<String, PiProviderModels>,
    seen_map: &mut BTreeMap<String, BTreeSet<String>>,
) {
    let root = if is_models_json {
        doc.get("providers")
    } else {
        Some(doc)
    };
    let Some(JVal::Obj(entries)) = root else {
        return;
    };
    for (raw_name, cfg) in entries {
        let Some(norm_target) = normalize_provider(raw_name) else {
            continue;
        };
        let shape = shape_for_provider(&norm_target);
        let out = out_map
            .entry(norm_target.clone())
            .or_insert_with(|| PiProviderModels {
                compatible_base_url: None,
                from_user_models_json: is_models_json,
                models: Vec::new(),
            });
        if is_models_json {
            out.from_user_models_json = true;
        }
        let seen = seen_map.entry(norm_target).or_default();

        let prov_api = cfg.get("api").and_then(JVal::as_str);
        if out.compatible_base_url.is_none() && api_matches_shape(prov_api, shape) {
            if let Some(url) = cfg
                .get("baseUrl")
                .and_then(JVal::as_str)
                .and_then(valid_http_url)
            {
                out.compatible_base_url = Some(url);
            }
        }
        let Some(JVal::Arr(models)) = cfg.get("models") else {
            continue;
        };
        for m in models {
            if out.models.len() >= MAX_PI_CATALOG_PER_PROVIDER {
                break;
            }
            let Some(id) = m.get("id").and_then(JVal::as_str) else {
                continue;
            };
            let id_trimmed = id.trim();
            if id_trimmed.is_empty()
                || id_trimmed.len() > 160
                || id_trimmed.starts_with('-')
                || id_trimmed
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control())
            {
                continue;
            }
            let model_api = m.get("api").and_then(JVal::as_str).or(prov_api);
            if out.compatible_base_url.is_none() && api_matches_shape(model_api, shape) {
                if let Some(url) = m
                    .get("baseUrl")
                    .and_then(JVal::as_str)
                    .and_then(valid_http_url)
                {
                    out.compatible_base_url = Some(url);
                }
            }
            if !seen.insert(id_trimmed.to_string()) {
                continue;
            }
            let label = m
                .get("name")
                .and_then(JVal::as_str)
                .map(str::trim)
                // "House: model-id" only repeats the id behind its provider.
                .filter(|name| !name.is_empty() && !name.ends_with(id_trimmed))
                .unwrap_or(id_trimmed)
                .to_string();
            let reasoning = m
                .get("reasoning")
                .and_then(|v| match v {
                    JVal::Bool(b) => Some(*b),
                    _ => None,
                })
                .unwrap_or(false);
            // Only for a model reached the way Eve reaches this provider.
            let image_input = match m.get("input") {
                Some(JVal::Arr(inputs)) if api_matches_shape(model_api, shape) => {
                    inputs.iter().any(|item| item.as_str() == Some("image"))
                }
                _ => false,
            };
            let context_tokens = m
                .get("contextWindow")
                .and_then(JVal::as_u64)
                .filter(|&w| w > 0);
            out.models.push(PiModelInfo {
                id: id_trimmed.to_string(),
                label,
                reasoning,
                image_input,
                context_tokens,
                efforts: (shape == ApiShape::OpenAi && api_matches_shape(model_api, shape))
                    .then(|| declared_efforts(m))
                    .flatten(),
                output: (shape == ApiShape::OpenAi && api_matches_shape(model_api, shape))
                    .then(|| {
                        let own = m.get("baseUrl").and_then(JVal::as_str);
                        declared_output(m, own.or(out.compatible_base_url.as_deref()))
                    })
                    .flatten(),
            });
        }
    }
}

#[cfg(test)]
fn collect_pi_provider_models(
    doc: &JVal,
    norm_target: &str,
    _shape: ApiShape,
    is_models_json: bool,
) -> PiProviderModels {
    let mut map = BTreeMap::new();
    let mut seen = BTreeMap::new();
    collect_pi_provider_models_into(doc, is_models_json, &mut map, &mut seen);
    map.remove(norm_target).unwrap_or(PiProviderModels {
        compatible_base_url: None,
        from_user_models_json: false,
        models: Vec::new(),
    })
}

fn load_pi_provider_models(norm_provider: &str) -> PiProviderModels {
    let models_path = pi_models_file();
    let store_path = pi_models_store_file();
    let models_stamp = file_stamp(models_path);
    let store_stamp = file_stamp(store_path);

    let mut guard = PI_CATALOG_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let cache_hit = guard
        .as_ref()
        .is_some_and(|c| c.models_stamp == models_stamp && c.store_stamp == store_stamp);
    if !cache_hit {
        let mut by_provider = BTreeMap::new();
        let mut seen_map = BTreeMap::new();
        for (maybe_path, is_models_json) in [(&models_stamp.path, true), (&store_stamp.path, false)]
        {
            let Some(path) = maybe_path else {
                continue;
            };
            let Some(bytes) = read_bounded_file(path, MAX_MODELS_FILE_BYTES) else {
                continue;
            };
            let Ok(doc) = eve_provider::parse_json_floats(&bytes) else {
                continue;
            };
            collect_pi_provider_models_into(&doc, is_models_json, &mut by_provider, &mut seen_map);
        }
        *guard = Some(CachedPiCatalog {
            models_stamp,
            store_stamp,
            by_provider,
        });
    }
    guard
        .as_ref()
        .and_then(|c| c.by_provider.get(norm_provider))
        .cloned()
        .unwrap_or(PiProviderModels {
            compatible_base_url: None,
            from_user_models_json: false,
            models: Vec::new(),
        })
}

/// Models discovered from Pi (`models.json` + `models-store.json`) for `provider`.
pub fn pi_catalog_models(provider: &str) -> Vec<PiModelInfo> {
    let Some(norm) = normalize_provider(provider) else {
        return Vec::new();
    };
    load_pi_provider_models(&norm).models
}

/// Context window from Pi (`models.json` + `models-store.json`), if recorded.
pub fn pi_model_context_window(provider: &str, model: &str) -> Option<u64> {
    pi_catalog_models(provider)
        .into_iter()
        .find(|m| m.id == model)
        .and_then(|m| m.context_tokens)
}

fn subq_file_key() -> Option<String> {
    subq_key_file()
        .and_then(|path| read_bounded_file(&path, MAX_KEY_BYTES))
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|text| valid_bearer(&text, true))
}

fn subq_credentials(norm_provider: &str) -> Option<ProviderCredentials> {
    if norm_provider != "subq" {
        return None;
    }
    let key_from_file = subq_file_key()
        .filter(|_| named_explicitly(SUBQ_KEY_FILE_ENV) || login_allowed("subq", SUBQ));
    let (api_key, from_env) = match key_from_file {
        Some(key) => (key, false),
        None => {
            if !ambient_home_bridge_enabled()
                && std::env::var_os(SUBQ_KEY_FILE_ENV).is_none_or(|v| v.is_empty())
            {
                return None;
            }
            let env_key = std::env::var("SUBQ_API_KEY")
                .ok()
                .and_then(|text| valid_bearer(&text, true))?;
            (env_key, true)
        }
    };
    let pi_info = load_pi_provider_models("subq");
    let base_url = pi_info
        .compatible_base_url
        .or_else(|| default_base_url("subq").map(str::to_owned))?;
    Some(ProviderCredentials {
        provider: "subq".to_string(),
        api_key,
        base_url,
        from_env,
        auth: AuthSource::External,
    })
}

/// A login Pi holds: the name Pi files it under, and the key.
struct PiLogin {
    raw_name: String,
    key: String,
    /// From `auth.json`, the file `EVE_PI_AUTH_FILE` names and so allows. A
    /// key written in `models.json` always needs its own yes.
    from_auth_file: bool,
}

impl PiLogin {
    fn allowed(&self, norm: &str) -> bool {
        (self.from_auth_file && named_explicitly(PI_AUTH_FILE_ENV)) || login_allowed(norm, PI)
    }
}

/// A path as a shell would read it, for the plain spellings only.
fn home_path(raw: &str) -> Option<PathBuf> {
    let raw = match raw.chars().next()? {
        quote @ ('"' | '\'') => raw[1..].strip_suffix(quote)?,
        _ => raw,
    };
    let under_home = ["~/", "$HOME/", "${HOME}/"]
        .iter()
        .find_map(|prefix| raw.strip_prefix(prefix));
    let (base, rest) = match under_home {
        Some(rest) => (
            std::env::var_os("HOME").filter(|home| !home.is_empty())?,
            rest,
        ),
        None => ("/".into(), raw.strip_prefix('/')?),
    };
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-@+".contains(c);
    (!rest.is_empty() && rest.chars().all(plain)).then(|| PathBuf::from(base).join(rest))
}

/// The key an `apiKey` in Pi's `models.json` stands for: the key itself, an
/// environment variable, or a command that prints a file or a variable. Pi
/// hands commands to a shell. Eve never runs one: it reads the file or the
/// variable the command names, and treats any other command as no key.
fn pi_configured_key(spec: &str) -> Option<String> {
    let env_key = |name: &str| {
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '_';
        if name.is_empty() || !name.chars().all(plain) {
            return None;
        }
        valid_bearer(&std::env::var(name).ok()?, true)
    };
    let Some(command) = spec.strip_prefix('!') else {
        return match spec.strip_prefix('$') {
            Some(name) => env_key(
                name.strip_prefix('{')
                    .and_then(|name| name.strip_suffix('}'))
                    .unwrap_or(name),
            ),
            None => valid_bearer(spec, false),
        };
    };
    command.split("||").find_map(|step| {
        let mut words: Vec<&str> = step.split_whitespace().collect();
        if words.last() == Some(&"2>/dev/null") {
            words.pop();
        }
        match words.as_slice() {
            ["printenv", name] => env_key(name),
            ["cat", path] => {
                let bytes = read_bounded_file(&home_path(path)?, MAX_KEY_BYTES)?;
                valid_bearer(&String::from_utf8(bytes).ok()?, true)
            }
            _ => None,
        }
    })
}

/// Providers the operator set up in Pi's `models.json` with a key.
fn pi_configured_logins() -> BTreeMap<String, PiLogin> {
    let doc = pi_models_file()
        .and_then(|path| read_bounded_file(&path, MAX_MODELS_FILE_BYTES))
        .and_then(|bytes| eve_provider::parse_json_floats(&bytes).ok());
    let Some(JVal::Obj(entries)) = doc.as_ref().and_then(|doc| doc.get("providers")) else {
        return BTreeMap::new();
    };
    entries
        .iter()
        .filter_map(|(raw_name, entry)| {
            let key = pi_configured_key(entry.get("apiKey")?.as_str()?)?;
            let login = PiLogin {
                raw_name: raw_name.clone(),
                key,
                from_auth_file: false,
            };
            Some((normalize_provider(raw_name)?, login))
        })
        .collect()
}

/// Every login Pi holds. As in Pi, `auth.json` wins over `models.json`.
fn pi_logins() -> BTreeMap<String, PiLogin> {
    // An empty `EVE_PI_AUTH_FILE` turns Pi's logins off altogether.
    if pi_auth_file().is_none() {
        return BTreeMap::new();
    }
    let mut map = pi_configured_logins();
    for (norm, (raw_name, key)) in pi_auth_entries() {
        let login = PiLogin {
            raw_name,
            key,
            from_auth_file: true,
        };
        map.insert(norm, login);
    }
    map
}

fn pi_auth_entries() -> BTreeMap<String, (String, String)> {
    let mut map = BTreeMap::new();
    let Some(path) = pi_auth_file() else {
        return map;
    };
    let Some(bytes) = read_bounded_file(&path, MAX_AUTH_BYTES) else {
        return map;
    };
    let Ok(JVal::Obj(entries)) = eve_provider::parse_json_floats(&bytes) else {
        return map;
    };
    for (raw_name, entry) in entries {
        let Some(mut norm) = normalize_provider(&raw_name) else {
            continue;
        };
        if norm == "kilo" {
            norm = "kilocode".to_string();
        }
        if let Some(token) = pi_entry_bearer(&entry) {
            if norm == "kilocode" && raw_name == "kilo" && map.contains_key("kilocode") {
                continue;
            }
            map.insert(norm, (raw_name, token));
        }
    }
    map
}

fn pi_compatible_base_url(norm: &str, raw_name: &str) -> Option<String> {
    let known = default_base_url(norm).or_else(|| default_base_url(raw_name));
    let pi_info = load_pi_provider_models(norm);
    // Only advertise Pi providers that either have a known compatible Eve default URL
    // or were explicitly configured by the user in Pi's `models.json` (excludes broken
    // `models-store`-only harnesses like `workbuddy`).
    if known.is_none() && !pi_info.from_user_models_json {
        return None;
    }
    pi_info
        .compatible_base_url
        .or_else(|| known.map(str::to_owned))
}

fn pi_credentials(norm_provider: &str) -> Option<ProviderCredentials> {
    let login = pi_logins().remove(norm_provider)?;
    if !login.allowed(norm_provider) {
        return None;
    }
    let base_url = pi_compatible_base_url(norm_provider, &login.raw_name)?;
    Some(ProviderCredentials {
        provider: norm_provider.to_string(),
        api_key: login.key,
        base_url,
        from_env: false,
        auth: AuthSource::External,
    })
}

fn opencode_credentials_from_file(path: &Path, normalized: &str) -> Option<ProviderCredentials> {
    let bridge = OPENCODE_BRIDGES
        .iter()
        .find(|(_, _, normalized_source)| *normalized_source == normalized)?;
    let api_key = opencode_key_for(path, bridge.1)?;
    let base_url = default_base_url(bridge.0)?.to_owned();
    Some(ProviderCredentials {
        provider: normalized.to_string(),
        api_key,
        base_url,
        from_env: false,
        auth: AuthSource::External,
    })
}

/// The bridge's credentials for one provider, when an external store owns one.
pub fn external_credentials(provider: &str) -> Option<ProviderCredentials> {
    let normalized = normalize_provider(provider)?;
    if let Some(path) = opencode_auth_file() {
        if let Some(creds) = opencode_credentials_from_file(&path, &normalized) {
            return Some(creds);
        }
    }
    if let Some(creds) = subq_credentials(&normalized) {
        return Some(creds);
    }
    pi_credentials(&normalized).or_else(|| opencode_home_credentials(&normalized))
}

/// Human description of which external mechanism enabled `provider`, for `eve logout`.
pub fn bridge_source_hint(provider: &str) -> &'static str {
    let Some(normalized) = normalize_provider(provider) else {
        return OPENCODE_AUTH_FILE_ENV;
    };
    if let Some(path) = opencode_auth_file() {
        if opencode_credentials_from_file(&path, &normalized).is_some() {
            return OPENCODE_AUTH_FILE_ENV;
        }
    }
    if subq_credentials(&normalized).is_some() {
        return "~/.config/subq/key (or EVE_SUBQ_KEY_FILE)";
    }
    if pi_credentials(&normalized).is_some() {
        return "~/.pi/agent/auth.json (EVE_PI_AUTH_FILE)";
    }
    OPENCODE_AUTH_FILE_ENV
}

/// Resolve Eve's own stored credentials first, then the read-only
/// external bridges (OpenCode, SubQ Savant key file, Pi `auth.json`).
pub fn resolve(
    entries: &CredentialEntries,
    provider: &str,
) -> Result<ProviderCredentials, CredentialsError> {
    with_bridge(eve_config::credentials::resolve(entries, provider), || {
        external_credentials(provider)
    })
}

fn with_bridge(
    primary: Result<ProviderCredentials, CredentialsError>,
    bridge: impl FnOnce() -> Option<ProviderCredentials>,
) -> Result<ProviderCredentials, CredentialsError> {
    match primary {
        Ok(creds) => Ok(creds),
        Err(error @ CredentialsError::UnknownProvider { .. }) => bridge().ok_or(error),
        Err(error) => Err(error),
    }
}

/// Providers made usable by the read-only external bridges, normalized like `list_providers`.
pub fn providers() -> Vec<String> {
    let mut found: BTreeSet<String> = BTreeSet::new();
    if let Some(path) = opencode_auth_file() {
        for (name, _, normalized) in OPENCODE_BRIDGES {
            if opencode_credentials_from_file(&path, name)
                .or_else(|| opencode_credentials_from_file(&path, normalized))
                .is_some()
            {
                found.insert((*normalized).to_string());
            }
        }
    }
    if subq_credentials("subq").is_some() {
        found.insert("subq".to_string());
    }
    found.extend(
        shared_logins()
            .into_iter()
            .filter(|login| login.allowed)
            .map(|login| login.provider),
    );
    found.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opencode_from_file(path: &Path, provider: &str) -> Option<ProviderCredentials> {
        let normalized = normalize_provider(provider)?;
        opencode_credentials_from_file(path, &normalized)
    }

    #[test]
    fn borrowed_credentials_use_only_the_matching_api_entry_and_canonical_target() {
        let scratch = eve_test_support::scratch::scratch("eve-external-auth");
        let path = scratch.as_path().join("auth.json");
        std::fs::write(
            &path,
            r#"{"opencode-go":{"type":"api","key":"bridge-key"},"minimax-coding-plan":{"type":"api","key":"plan-key"}}"#,
        )
        .expect("write auth");
        let go = opencode_from_file(&path, "opencode-go").expect("opencode-go resolves");
        assert_eq!(go.api_key, "bridge-key");
        assert_eq!(go.auth, AuthSource::External);
        assert!(!format!("{go:?}").contains("bridge-key"));

        let plan = opencode_from_file(&path, "minimax_coding_plan").expect("minimax resolves");
        assert_eq!(plan.api_key, "plan-key");
        assert_eq!(plan.base_url, "https://api.minimax.io/anthropic");
        assert!(opencode_from_file(&path, "openai").is_none());
        assert!(opencode_from_file(&path, "unknown").is_none());
    }

    #[test]
    fn a_key_command_is_read_and_never_run() {
        let scratch = eve_test_support::scratch::scratch("eve-pi-key-command");
        let dir = scratch.as_path();
        let (key, ran) = (dir.join("key"), dir.join("ran"));
        std::fs::write(&key, "file-key\n").expect("write key");
        let (key, ran) = (key.display(), ran.display());
        let read = |spec: String| pi_configured_key(&spec);

        assert_eq!(read("literal-key".into()).as_deref(), Some("literal-key"));
        for spec in [
            format!("!cat {key}"),
            format!("!cat \"{key}\" 2>/dev/null"),
            format!("!printenv EVE_TEST_UNSET_KEY || cat {key}"),
        ] {
            assert_eq!(read(spec.clone()).as_deref(), Some("file-key"), "{spec}");
        }
        for spec in [
            format!("!touch {ran}"),
            format!("!cat {key}; touch {ran}"),
            format!("!cat {key} | tee {ran}"),
            format!("!cat $(touch {ran})"),
            "!cat \"".to_string(),
            "!cat \"/home/josé".to_string(),
            format!("!cat \"{key}'"),
            format!("!cat \"{key}"),
            "!cat relative/key".to_string(),
            "$EVE_TEST_UNSET_KEY".to_string(),
            "!".to_string(),
        ] {
            assert_eq!(read(spec.clone()), None, "{spec}");
        }
        assert!(!dir.join("ran").exists(), "no command ran");
    }

    #[test]
    fn primary_credentials_and_expired_grants_take_precedence() {
        let primary = ProviderCredentials {
            provider: "minimax_coding_plan".to_string(),
            api_key: "own-key".to_string(),
            base_url: "http://localhost:8080".to_string(),
            from_env: false,
            auth: AuthSource::ApiKey,
        };
        let result = with_bridge(Ok(primary), || panic!("must keep primary credentials"));
        assert_eq!(result.expect("primary").api_key, "own-key");

        let expired = CredentialsError::TokenExpired {
            name: "minimax_coding_plan".to_string(),
        };
        let result = with_bridge(Err(expired.clone()), || {
            panic!("must refresh existing grant")
        });
        assert_eq!(result.unwrap_err(), expired);
    }

    #[test]
    fn bounded_reader_rejects_oversize_non_file_and_non_api_entries() {
        let scratch = eve_test_support::scratch::scratch("eve-bridge-bounds");
        let path = scratch.as_path().join("auth.json");
        let source = "minimax-coding-plan";
        assert!(super::opencode_key_for(scratch.as_path(), source).is_none());
        std::fs::File::create(&path)
            .expect("create")
            .set_len((super::MAX_AUTH_BYTES + 1) as u64)
            .expect("set_len");
        assert!(super::opencode_key_for(&path, source).is_none());
        std::fs::write(
            &path,
            r#"{"minimax-coding-plan":{"type":"oauth","key":"k"}}"#,
        )
        .expect("write");
        assert!(super::opencode_key_for(&path, source).is_none());
        std::fs::write(
            &path,
            r#"{"minimax-coding-plan":{"type":"api","key":"bad line\n"}}"#,
        )
        .expect("write");
        assert!(super::opencode_key_for(&path, source).is_none());
        #[cfg(unix)]
        {
            let target = scratch.as_path().join("target.json");
            let link = scratch.as_path().join("link.json");
            std::fs::write(
                &target,
                r#"{"opencode-go":{"type":"api","key":"bridge-key"}}"#,
            )
            .expect("write");
            std::os::unix::fs::symlink(&target, &link).expect("symlink");
            assert!(super::opencode_key_for(&link, "opencode-go").is_none());
        }
    }

    #[test]
    fn pi_effort_names_follow_pi_and_skip_what_eve_cannot_send() {
        use eve_provider::ThinkingLevel::{High, Low, Max, Minimal};
        let efforts = |json: &str| {
            declared_efforts(&eve_provider::parse_json(json.as_bytes()).expect("model json"))
        };
        let plain = efforts(r#"{"reasoning":true,"thinkingLevelMap":{"max":"max"}}"#)
            .expect("takes levels");
        assert_eq!(plain.get(Low), Some("low"));
        assert_eq!(plain.get(Max), Some("max"));
        let partial = efforts(
            r#"{"reasoning":true,"thinkingLevelMap":{"minimal":null,"low":"high","max":"a\nb"}}"#,
        )
        .expect("takes levels");
        assert_eq!(partial.get(Minimal), Some("high"), "a refused level clamps");
        assert_eq!(partial.get(Max), partial.get(High), "a bad name is refused");
        for none in [
            r#"{"id":"plain"}"#,
            r#"{"reasoning":false}"#,
            r#"{"reasoning":true,"compat":{"supportsReasoningEffort":false}}"#,
            r#"{"reasoning":true,"compat":{"thinkingFormat":"qwen"}}"#,
        ] {
            assert_eq!(efforts(none), None, "{none}");
        }
    }

    #[test]
    fn a_reply_cap_leaves_room_for_the_conversation() {
        let cap = |json: &str, url: &str| {
            declared_output(
                &eve_provider::parse_json(json.as_bytes()).expect("model json"),
                Some(url),
            )
            .map(|cap| (cap.tokens, cap.old_field))
        };
        let big = r#"{"maxTokens":128000,"contextWindow":1000000}"#;
        assert_eq!(cap(big, "https://a.example/v1"), Some((128_000, false)));
        assert_eq!(
            cap(big, "https://api.moonshot.ai/v1"),
            Some((128_000, true))
        );
        let small = r#"{"maxTokens":32768,"contextWindow":32768}"#;
        assert_eq!(cap(small, "http://127.0.0.1:1/v1"), Some((8_192, false)));
        let named = r#"{"maxTokens":9000,"compat":{"maxTokensField":"max_tokens"}}"#;
        assert_eq!(cap(named, "https://a.example/v1"), Some((9_000, true)));
        for none in [r#"{"contextWindow":9000}"#, r#"{"maxTokens":0}"#] {
            assert_eq!(cap(none, "https://a.example/v1"), None, "{none}");
        }
    }

    #[test]
    fn pi_auth_and_models_parser_supports_api_key_oauth_expiry_and_shape_filtering() {
        let valid = eve_provider::parse_json(
            br#"{
                "subq":{"type":"api_key","key":"sk-subq"},
                "kilocode":{"type":"oauth","access":"kilo-tok","expires":4102444800000},
                "stale":{"type":"oauth","access":"old-tok","expires":1000}
            }"#,
        )
        .expect("auth json");
        assert_eq!(
            pi_entry_bearer(valid.get("subq").expect("subq")).as_deref(),
            Some("sk-subq")
        );
        assert_eq!(
            pi_entry_bearer(valid.get("kilocode").expect("kilo")).as_deref(),
            Some("kilo-tok")
        );
        assert!(pi_entry_bearer(valid.get("stale").expect("stale")).is_none());

        let models_doc = eve_provider::parse_json_floats(
            br#"{"providers":{
                "subq":{
                    "baseUrl":"https://api.subq.ai/v1",
                    "api":"openai-completions",
                    "models":[
                        {"id":"subq-savant-1.4","name":"Savant 1.4","reasoning":true,"input":["text","image"],"cost":{"input":0.25,"output":1.25},"contextWindow":128000}
                    ]
                },
                "mistral":{
                    "models":[
                        {"id":"codestral-latest","baseUrl":"https://api.mistral.ai","api":"mistral-conversations","cost":{"input":0.3,"output":0.9},"contextWindow":256000}
                    ]
                }
            }}"#,
        )
        .expect("models json with decimal cost");

        let subq_models = collect_pi_provider_models(&models_doc, "subq", ApiShape::OpenAi, true);
        assert_eq!(
            subq_models.compatible_base_url.as_deref(),
            Some("https://api.subq.ai/v1")
        );
        assert_eq!(subq_models.models.len(), 1);
        assert_eq!(subq_models.models[0].id, "subq-savant-1.4");
        assert_eq!(subq_models.models[0].label, "Savant 1.4");
        let echoed = eve_provider::parse_json_floats(
            br#"{"providers":{"subq":{"api":"openai-completions","models":[{"id":"m-1","name":"SubQ: m-1"}]}}}"#,
        )
        .expect("models json");
        let echoed = collect_pi_provider_models(&echoed, "subq", ApiShape::OpenAi, true);
        assert_eq!(echoed.models[0].label, "m-1", "a name that repeats the id");
        assert!(subq_models.models[0].reasoning);
        assert!(subq_models.models[0].image_input);
        assert_eq!(subq_models.models[0].context_tokens, Some(128000));

        // Mistral's `mistral-conversations` baseUrl must NOT override OpenAi `/v1` default!
        let mistral_models =
            collect_pi_provider_models(&models_doc, "mistral", ApiShape::OpenAi, true);
        assert!(mistral_models.compatible_base_url.is_none());
        assert_eq!(mistral_models.models.len(), 1);
        assert_eq!(mistral_models.models[0].id, "codestral-latest");
    }
}
