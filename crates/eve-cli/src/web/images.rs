//! Images pasted, dropped or chosen in the browser.
//!
//! The page has bytes and a prompt names files, so a pasted image becomes
//! a file in the project and the message mentions it: from there it is an
//! ordinary `@image`, with the same caps, the same refusal by a model that
//! cannot see, and the same copy kept with the chat. The files live in one
//! folder that ignores itself in git, named by their content, so pasting
//! the same picture twice keeps one file.

use crate::session::{image_dimensions, image_media_type, MAX_IMAGE_BYTES};
use std::io::{Read as _, Write as _};
use std::path::Path;

const FOLDER: &str = ".eve-images";
const KINDS: [(&str, &str); 4] = [
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
];

type Refusal = (u16, String);

fn cannot_save(_: std::io::Error) -> Refusal {
    (500, "Cannot save the image in this project".to_string())
}

/// Writes `bytes` to a new `name` in `folder` through a temporary file.
/// A file already there is left alone.
fn write_once(folder: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    let target = folder.join(name);
    if std::fs::symlink_metadata(&target).is_ok_and(|meta| meta.is_file()) {
        return Ok(());
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_nanos());
    let temp = folder.join(format!(".{name}.{}.{nanos}", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let written = options
        .open(&temp)
        .and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()))
        .and_then(|()| std::fs::rename(&temp, &target));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

/// Saves one image in `project` and answers with the path that mentions it.
/// The bytes decide the type; what the browser called the file does not.
pub(super) fn save(project: &Path, bytes: &[u8]) -> Result<String, Refusal> {
    use std::hash::{Hash as _, Hasher as _};
    let Some((ext, _)) = KINDS
        .into_iter()
        .find(|(_, media)| image_dimensions(bytes, media).is_some())
    else {
        return Err((
            415,
            "That is not a PNG, JPEG, GIF or WebP image".to_string(),
        ));
    };
    let folder = project.join(FOLDER);
    match std::fs::create_dir(&folder) {
        Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => {
            return Err(cannot_save(error))
        }
        _ => {}
    }
    // A link here would put the picture somewhere nobody chose.
    if !std::fs::symlink_metadata(&folder).is_ok_and(|meta| meta.is_dir()) {
        return Err((409, format!("{FOLDER} is not a folder in this project")));
    }
    write_once(&folder, ".gitignore", b"*\n").map_err(cannot_save)?;
    let half = |n: u8| {
        let mut hasher = std::hash::DefaultHasher::new();
        (n, bytes).hash(&mut hasher);
        hasher.finish()
    };
    // Short enough to read in a message; the long form is for the day two
    // pictures share the short one.
    let digest = format!("{:016x}{:016x}", half(0), half(1));
    let short = format!("{}.{ext}", &digest[..8]);
    let taken = std::fs::read(folder.join(&short)).is_ok_and(|other| other != bytes);
    let name = if taken {
        format!("{digest}.{ext}")
    } else {
        short
    };
    write_once(&folder, &name, bytes).map_err(cannot_save)?;
    Ok(format!("{FOLDER}/{name}"))
}

/// One image kept with a chat, by its file name in the chat's `assets`.
pub(super) fn kept(session: &Path, name: &str) -> Result<(&'static str, Vec<u8>), Refusal> {
    let missing = || (404, "Image unavailable".to_string());
    let media = image_media_type(name).ok_or_else(missing)?;
    if name.starts_with('.') || name.contains(['/', '\\', '\0']) {
        return Err(missing());
    }
    let assets = session.join("assets");
    let path = assets.join(name);
    let plain = |path: &Path, dir: bool| {
        std::fs::symlink_metadata(path)
            .is_ok_and(|meta| if dir { meta.is_dir() } else { meta.is_file() })
    };
    if !plain(&assets, true) || !plain(&path, false) {
        return Err(missing());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .and_then(|file| {
            file.take(MAX_IMAGE_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
        })
        .map_err(|_| missing())?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(missing());
    }
    Ok((media, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u8) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        bytes.extend([0, 0, 0, width, 0, 0, 0, 2, 8, 6, 0, 0, 0]);
        bytes
    }

    #[test]
    fn a_pasted_image_is_saved_once_and_only_as_an_image() {
        let root = std::env::temp_dir().join(format!("eve-paste-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("fixture");
        let first = save(&root, &png(1)).expect("saved");
        assert!(first.starts_with(".eve-images/") && first.ends_with(".png"));
        assert_eq!(save(&root, &png(1)).expect("again"), first);
        assert_ne!(save(&root, &png(3)).expect("another"), first);
        assert_eq!(std::fs::read(root.join(&first)).expect("file"), png(1));
        std::fs::write(root.join(&first), "someone else").expect("fixture");
        let longer = save(&root, &png(1)).expect("beside it");
        assert!(longer.len() > first.len(), "{longer}");
        assert_eq!(std::fs::read(root.join(&longer)).expect("file"), png(1));
        let count = std::fs::read_dir(root.join(FOLDER))
            .expect("folder")
            .count();
        assert_eq!(count, 4, "three images and the ignore file, no leftovers");
        assert_eq!(save(&root, b"<svg/>").expect_err("not an image").0, 415);
        // The mention grammar has to read back the name that was given.
        let expanded = crate::session::expand_mentions(&root, &format!("see @{first} please"));
        assert!(expanded.is_ok());

        #[cfg(unix)]
        {
            let linked = root.join("linked");
            std::fs::create_dir(&linked).expect("fixture");
            std::os::unix::fs::symlink(&root, linked.join(FOLDER)).expect("link");
            assert_eq!(save(&linked, &png(1)).expect_err("a link").0, 409);
        }

        let chat = root.join("chat");
        std::fs::create_dir_all(chat.join("assets")).expect("fixture");
        std::fs::write(chat.join("assets/a.png"), png(1)).expect("fixture");
        std::fs::write(chat.join("secret.png"), png(1)).expect("fixture");
        assert_eq!(kept(&chat, "a.png").expect("kept"), ("image/png", png(1)));
        for name in ["../secret.png", "b.png", "a.txt", ".a.png"] {
            assert_eq!(kept(&chat, name).expect_err(name).0, 404);
        }
        std::fs::remove_dir_all(&root).expect("cleanup");
    }
}
