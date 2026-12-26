//! The browser's preview of a reply still being written.
//!
//! The journal records a reply once it settles, so a reader polling it sees
//! nothing while the model writes. A run started by the web host keeps the
//! current round's text in one small file beside its journal. It is a
//! preview and never evidence: nothing replays it, each round replaces it,
//! and it is removed when the session drops.
//!
//! The first line is the journal's high-water mark when the round opened. A
//! reply with a later sequence has replaced this text.
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The journal refuses names it does not know in a session root. A `.tmp`
/// name is accounted as scratch, so one left by a killed run is harmless.
const FILE: &str = "ui.live.tmp";
/// Bytes one round may preview. The journal still receives the whole reply.
const ROUND_BYTES: usize = 256 * 1024;
/// Bytes one poll may return, taken from the end of the text.
const READ_BYTES: usize = 64 * 1024;
const FLUSH_EVERY: Duration = Duration::from_millis(100);

#[derive(Debug)]
pub(crate) struct LiveText {
    path: PathBuf,
    file: Option<File>,
    after: u64,
    pending: String,
    written: usize,
    flushed: Instant,
}

impl LiveText {
    pub(crate) fn new(root: &Path) -> Self {
        Self {
            path: root.join(FILE),
            file: None,
            after: 0,
            pending: String::new(),
            written: 0,
            flushed: Instant::now(),
        }
    }

    /// Opens a round. A preview that cannot be written is only missing.
    pub(crate) fn begin(&mut self, after: u64) {
        self.after = after;
        self.restart();
    }

    /// Replaces the preview with what the run waits for. The first character
    /// tells the page that this is a state and not the model's text.
    pub(crate) fn wait(&mut self, words: &str) {
        self.restart();
        self.push(&format!("\u{1f}{words}"));
    }

    /// Discards a failed attempt's partial text.
    pub(crate) fn restart(&mut self) {
        self.pending.clear();
        self.written = 0;
        self.flushed = Instant::now();
        self.file = create(&self.path)
            .and_then(|mut file| writeln!(file, "{}", self.after).map(|()| file))
            .ok();
    }

    pub(crate) fn push(&mut self, fragment: &str) {
        if self.file.is_some() && self.written + self.pending.len() + fragment.len() <= ROUND_BYTES
        {
            self.pending.push_str(fragment);
        }
        self.tick();
    }

    /// Writes held text once the interval has passed, so a pause in the
    /// stream does not strand the last words.
    pub(crate) fn tick(&mut self) {
        if self.pending.is_empty() || self.flushed.elapsed() < FLUSH_EVERY {
            return;
        }
        if let Some(file) = &mut self.file {
            if file.write_all(self.pending.as_bytes()).is_err() {
                self.file = None;
            }
        }
        self.written += self.pending.len();
        self.pending.clear();
        self.flushed = Instant::now();
    }
}

impl Drop for LiveText {
    fn drop(&mut self) {
        clear(&self.path);
    }
}

fn clear(path: &Path) {
    let _ = std::fs::remove_file(path);
}

fn create(path: &Path) -> std::io::Result<File> {
    clear(path);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)
}

/// Drops what an earlier run left behind if it was killed.
pub(crate) fn forget(root: &Path) {
    clear(&root.join(FILE));
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Preview {
    pub(crate) after: u64,
    pub(crate) text: String,
    pub(crate) clipped: bool,
}

pub(crate) fn read(root: &Path) -> Option<Preview> {
    let path = root.join(FILE);
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(ROUND_BYTES as u64 + 32)
        .read_to_end(&mut bytes)
        .ok()?;
    // A write in progress can end inside a character.
    let valid = match std::str::from_utf8(&bytes) {
        Ok(text) => text,
        Err(error) => std::str::from_utf8(&bytes[..error.valid_up_to()]).ok()?,
    };
    let (after, text) = valid.split_once('\n')?;
    let after = after.parse().ok()?;
    if text.is_empty() {
        return None;
    }
    let mut start = text.len().saturating_sub(READ_BYTES);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    Some(Preview {
        after,
        text: text[start..].to_owned(),
        clipped: start > 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("eve-live-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn settle(live: &mut LiveText) {
        live.flushed = Instant::now() - FLUSH_EVERY;
        live.tick();
    }

    #[test]
    fn the_journal_accounts_the_preview_as_scratch() {
        assert!(matches!(
            eve_core::quota::classify_name(FILE, false),
            Ok(eve_core::quota::Category::Temp)
        ));
    }

    #[test]
    fn a_round_replaces_the_last_and_drop_removes_the_file() {
        let dir = temp("round");
        let mut live = LiveText::new(&dir);
        live.begin(4);
        assert_eq!(read(&dir), None, "an open round with no text shows nothing");
        live.push("first\nline");
        settle(&mut live);
        let preview = read(&dir).unwrap();
        assert_eq!((preview.after, preview.text.as_str()), (4, "first\nline"));
        live.restart();
        live.push("retried");
        settle(&mut live);
        assert_eq!(read(&dir).unwrap().text, "retried");
        live.begin(9);
        live.push("second");
        settle(&mut live);
        assert_eq!(read(&dir).unwrap().after, 9);
        drop(live);
        assert!(!dir.join(FILE).exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_long_round_is_bounded_and_clipped_on_a_character() {
        let dir = temp("bound");
        let mut live = LiveText::new(&dir);
        live.begin(1);
        for _ in 0..20 {
            live.push(&"é".repeat(8 * 1024));
            settle(&mut live);
        }
        assert!(std::fs::metadata(dir.join(FILE)).unwrap().len() <= ROUND_BYTES as u64 + 8);
        let preview = read(&dir).unwrap();
        assert!(preview.clipped && preview.text.len() <= READ_BYTES);
        assert!(preview.text.chars().all(|c| c == 'é'));
        drop(live);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_split_character_and_a_symlink_are_not_shown() {
        let dir = temp("torn");
        std::fs::write(dir.join(FILE), b"3\nok \xc3").unwrap();
        assert_eq!(read(&dir).unwrap().text, "ok ");
        #[cfg(unix)]
        {
            std::fs::rename(dir.join(FILE), dir.join("elsewhere")).unwrap();
            std::os::unix::fs::symlink(dir.join("elsewhere"), dir.join(FILE)).unwrap();
            assert_eq!(read(&dir), None);
            let mut live = LiveText::new(&dir);
            live.begin(1);
            drop(live);
            assert!(dir.join("elsewhere").exists(), "the target is untouched");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
