//! Project-trust store (direction plan, Unit 9).
//!
//! Pi-style trust for repo-local resources: the first open of a
//! project asks, and the answer (`always` / `never`) persists per
//! canonical project path. No entry means undecided — the host
//! prompts (or, where it cannot, says so) but never invents an
//! answer. The file holds decisions only, never secrets, and is
//! created 0600 + atomic like the credential file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Env override for the trust file location (tests, portable homes).
pub const TRUST_FILE_ENV: &str = "EVE_TRUST_FILE";
const TRUST_FILE_NAME: &str = "trust";
const TRUST_DIR: &str = "eve";

/// A stored project-trust decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    Always,
    Never,
}

impl Trust {
    fn word(self) -> &'static str {
        match self {
            Trust::Always => "always",
            Trust::Never => "never",
        }
    }

    fn parse(word: &str) -> Option<Trust> {
        match word {
            "always" => Some(Trust::Always),
            "never" => Some(Trust::Never),
            _ => None,
        }
    }
}

/// Trust store failures carry the file path they came from.
#[derive(Debug, PartialEq, Eq)]
pub enum TrustError {
    Io { path: PathBuf, message: String },
    Malformed { path: PathBuf, line: u32 },
}

impl std::fmt::Display for TrustError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TrustError::Io { path, message } => {
                write!(f, "trust store {}: {message}", path.display())
            }
            TrustError::Malformed { path, line } => {
                write!(
                    f,
                    "trust store {} line {line}: expected `<path> = always|never`",
                    path.display()
                )
            }
        }
    }
}

/// Resolves the trust file: explicit env override, else
/// `$HOME/.config/eve/trust`.
pub fn default_path() -> Result<PathBuf, TrustError> {
    if let Some(path) = std::env::var_os(TRUST_FILE_ENV) {
        return Ok(PathBuf::from(path));
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or(TrustError::Io {
            path: PathBuf::from("~/.config/eve/trust"),
            message: format!("{TRUST_FILE_ENV} unset and HOME unset"),
        })?;
    Ok(home.join(".config").join(TRUST_DIR).join(TRUST_FILE_NAME))
}

static SAVE_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Per-project trust decisions keyed by canonical path string.
#[derive(Debug, Default)]
pub struct TrustStore {
    entries: BTreeMap<String, Trust>,
}

impl TrustStore {
    /// Loads the store; a missing file means no decisions yet.
    /// Anything else unreadable or malformed is an error.
    pub fn load(path: &Path) -> Result<Self, TrustError> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(TrustStore::default());
            }
            Err(error) => {
                return Err(TrustError::Io {
                    path: path.to_path_buf(),
                    message: error.to_string(),
                });
            }
        };
        let mut entries = BTreeMap::new();
        for (index, raw_line) in text.lines().enumerate() {
            let line = (index + 1) as u32;
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let Some(eq) = trimmed.find('=') else {
                return Err(TrustError::Malformed {
                    path: path.to_path_buf(),
                    line,
                });
            };
            let key = trimmed[..eq].trim().to_string();
            let word = trimmed[eq + 1..].trim();
            let Some(trust) = Trust::parse(word) else {
                return Err(TrustError::Malformed {
                    path: path.to_path_buf(),
                    line,
                });
            };
            if key.is_empty() {
                return Err(TrustError::Malformed {
                    path: path.to_path_buf(),
                    line,
                });
            }
            entries.insert(key, trust);
        }
        Ok(TrustStore { entries })
    }

    /// The stored decision for a canonical project path, if any.
    /// No entry means undecided — never a default answer.
    pub fn decide(&self, canonical: &str) -> Option<Trust> {
        self.entries.get(canonical).copied()
    }

    /// Records a decision for a canonical project path.
    pub fn set(&mut self, canonical: String, trust: Trust) {
        self.entries.insert(canonical, trust);
    }

    /// Forgets the decision for a canonical project path.
    pub fn forget(&mut self, canonical: &str) {
        self.entries.remove(canonical);
    }

    /// Persists atomically (exclusive sibling temp file + rename)
    /// with 0600 permissions: a killed write never leaves a half
    /// store, and group/other never read decisions. The temp is
    /// `O_EXCL` and pid-qualified so concurrent sessions never
    /// share — or hijack — each other's file.
    pub fn save(&self, path: &Path) -> Result<(), TrustError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|error| TrustError::Io {
                    path: path.to_path_buf(),
                    message: error.to_string(),
                })?;
            }
        }
        let mut text = String::from("# eve project trust: `<canonical-path> = always|never`\n");
        for (key, trust) in &self.entries {
            text.push_str(key);
            text.push_str(" = ");
            text.push_str(trust.word());
            text.push('\n');
        }
        let pid = std::process::id();
        for _ in 0..100 {
            let id = SAVE_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let tmp = path.with_extension(format!("{pid}-{id}.tmp"));
            let file = match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)
            {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(TrustError::Io {
                        path: path.to_path_buf(),
                        message: error.to_string(),
                    });
                }
            };
            let write = (|| -> std::io::Result<()> {
                use std::io::Write;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
                }
                let mut file = file;
                file.write_all(text.as_bytes())?;
                drop(file);
                std::fs::rename(&tmp, path)?;
                Ok(())
            })();
            if write.is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
            return write.map_err(|error| TrustError::Io {
                path: path.to_path_buf(),
                message: error.to_string(),
            });
        }
        Err(TrustError::Io {
            path: path.to_path_buf(),
            message: "temp file contention".to_string(),
        })
    }
}

/// Canonical store key for a project dir: the resolved absolute
/// path, so a symlinked entry and its target decide once.
pub fn canonical_key(dir: &Path) -> Result<String, String> {
    let absolute = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| format!("project dir unreachable: {error}"))?
            .join(dir)
    };
    std::fs::canonicalize(&absolute)
        .map(|resolved| resolved.display().to_string())
        .map_err(|error| format!("project dir unreachable: {error}"))
}
