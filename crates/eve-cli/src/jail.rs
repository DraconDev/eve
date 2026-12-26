//! The `project` sandbox: commands work as usual and can change only the
//! project.
//!
//! The strict `workspace` level hides the computer and makes even the
//! project read-only, which suits a one-shot question and no build. Here a
//! command sees the real file system, its tools and its caches, but every
//! mount is read-only except the project and a private `/tmp`. It cannot
//! see other processes, and the usual ways of asking something outside to
//! act for it (the user's service manager, Docker, the system bus) and the
//! usual keys are covered.
//!
//! It guards against accidents and careless code. It is no virtual
//! machine: the network is open, most files can be read, and a fault in
//! the kernel is a way out. Anything that cannot be set up stops the
//! command before it runs.

use std::path::{Path, PathBuf};

const SCRIPT: &str = r##"
set -euC
project=$1
command=$2
started=$3
uid=$4
gid=$5
printf started > "$started" || {
    printf "EVE_SANDBOX: startup marker failed\n" >&2
    exit 125
}
fail() {
    printf "EVE_SANDBOX: %s\n" "$1" >&2
    exit 125
}
command -v setpriv >/dev/null || fail "setpriv is missing (it is part of util-linux)"
mount --make-rprivate / || fail "mount propagation isolation failed"
# The new /tmp is put together aside, because the project may lie in the
# old one, and moved into place last.
new=$(dirname "$started")/tmp
mkdir "$new" || fail "cannot prepare a private /tmp"
mount -t tmpfs -o mode=1777,nosuid,nodev tmpfs "$new" || fail "private /tmp failed"
case $project in
    /tmp/*) place=$new${project#/tmp}; mkdir -p "$place" ;;
    *) place=$project ;;
esac
mount --bind "$project" "$place" || fail "project bind failed"
mount -o bind,remount,ro=recursive / || fail "read-only file system failed"
mount -o remount,bind,rw "$place" || fail "writable project failed"
mount -o remount,bind,rw,nosuid,nodev "$new" || fail "writable /tmp failed"
# What runs later outside the sandbox stays as it was: Git's hooks and
# settings, and Eve's own folders. Binding .git to itself also keeps it
# from being swapped for another.
if test -d "$place/.git" && test ! -L "$place/.git"; then
    mount --bind "$place/.git" "$place/.git" || fail "cannot hold .git"
    for path in hooks config; do
        if test -e "$place/.git/$path"; then
            mount --bind "$place/.git/$path" "$place/.git/$path" || fail "cannot hold .git/$path"
            mount -o remount,bind,ro "$place/.git/$path" || fail "cannot protect .git/$path"
        fi
    done
fi
for path in "$place"/.eve "$place"/.eve-chat*; do
    if test -d "$path" && test ! -L "$path"; then
        mount --bind "$path" "$path" || fail "cannot hold $path"
        mount -o remount,bind,ro "$path" || fail "cannot protect $path"
    fi
done
mount --move "$new" /tmp || fail "private /tmp failed"
# Services that would act for the command outside, and keys it has no
# business reading.
for path in /var/tmp /dev/shm; do
    if test -d "$path" && test ! -L "$path"; then
        mount -t tmpfs -o mode=1777,nosuid,nodev tmpfs "$path" || fail "private $path failed"
    fi
done
for path in /run/user "$HOME/.ssh" "$HOME/.gnupg" "$HOME/.aws" "$HOME/.kube" "$HOME/.docker" "$HOME/.config/eve" "$HOME/.config/gcloud" "$HOME/.config/gh"; do
    if test -d "$path"; then
        mount -t tmpfs -o mode=755,ro tmpfs "$path" || fail "cannot cover $path"
    fi
done
for path in /run/docker.sock /run/podman/podman.sock /run/containerd/containerd.sock /run/dbus/system_bus_socket "$HOME/.git-credentials" "$HOME/.netrc"; do
    if test -e "$path"; then
        mount --bind /dev/null "$path" || fail "cannot cover $path"
    fi
done
mount -t proc -o nosuid,nodev,noexec proc /proc || fail "private /proc failed"
cd "$project" || fail "cannot enter the project"
export TMPDIR=/tmp
# A second user namespace: the mounts above belong to the first, so from
# here they can neither be undone nor made writable.
exec unshare --user --map-user="$uid" --map-group="$gid" \
    setpriv --no-new-privs \
    sh -c "$command"
"##;

/// Why the project cannot be sandboxed at all.
fn unfit(root: &Path, home: Option<&Path>) -> Option<String> {
    let covers = root == Path::new("/")
        || home.is_some_and(|home| home.starts_with(root))
        || ["/tmp", "/var/tmp", "/run", "/dev", "/proc", "/sys"]
            .iter()
            .any(|dir| root == Path::new(dir));
    covers.then(|| {
        format!(
            "sandbox project: {} holds more than a project; start Eve in the project's own folder",
            root.display()
        )
    })
}

/// The command that runs `command` with only `root` writable.
pub(crate) fn command(
    root: &Path,
    command: &str,
    marker: &Path,
) -> Result<std::process::Command, String> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if let Some(reason) = unfit(root, home.as_deref()) {
        return Err(reason);
    }
    let mut spawn = std::process::Command::new("unshare");
    spawn
        .args([
            "--user",
            "--map-root-user",
            "--mount",
            "--pid",
            "--fork",
            "--kill-child",
        ])
        .args(["sh", "-c", SCRIPT, "eve-sandbox"])
        .arg(root)
        .arg(command)
        .arg(marker)
        .arg(rustix::process::getuid().as_raw().to_string())
        .arg(rustix::process::getgid().as_raw().to_string());
    if home.is_none() {
        // The script covers folders under it by name.
        spawn.env("HOME", "/nonexistent");
    }
    Ok(spawn)
}

/// Checks a file Eve itself is about to write for the model: inside the
/// project, and nothing that runs or is trusted outside the sandbox later.
/// The file need not exist yet.
pub(crate) fn check_write(root: &Path, path: &str) -> Result<(), String> {
    let refuse = |why: &str| Err(format!("sandbox project: {path:?} {why}"));
    let root = std::fs::canonicalize(root)
        .map_err(|error| format!("sandbox project: folder unavailable: {error}"))?;
    let wanted = root.join(path);
    if wanted
        .components()
        .any(|part| part == std::path::Component::ParentDir)
    {
        return refuse("goes up a folder; name the file directly");
    }
    let mut base = wanted.as_path();
    let mut rest = Vec::new();
    // `symlink_metadata`: a link to nowhere is there, and must not be
    // taken for a new file's name.
    while base.symlink_metadata().is_err() {
        let (Some(name), Some(parent)) = (base.file_name(), base.parent()) else {
            return refuse("cannot be resolved");
        };
        rest.push(name.to_owned());
        base = parent;
    }
    let mut target = std::fs::canonicalize(base)
        .map_err(|error| format!("sandbox project: {path:?} cannot be resolved: {error}"))?;
    target.extend(rest.iter().rev());
    let Ok(inside) = target.strip_prefix(&root) else {
        return refuse("is outside the project");
    };
    let mut parts = inside
        .components()
        .map(|part| part.as_os_str().to_string_lossy());
    if parts.clone().any(|part| part == ".git") || parts.next().is_some_and(|p| is_eve_folder(&p)) {
        return refuse("belongs to Git or Eve and stays as it is");
    }
    Ok(())
}

fn is_eve_folder(name: &str) -> bool {
    name == ".eve" || name.starts_with(".eve-chat")
}

/// `PATH` as the strict sandbox can use it: it holds only the system's own
/// folders, so an entry that is a link elsewhere is given by its target.
pub(crate) fn resolved_path() -> Option<std::ffi::OsString> {
    let path = std::env::var_os("PATH")?;
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in std::env::split_paths(&path) {
        let real = std::fs::canonicalize(&dir).unwrap_or(dir);
        let kept = ["/bin", "/usr", "/nix/store"]
            .iter()
            .any(|top| real.starts_with(top));
        if kept && !dirs.contains(&real) {
            dirs.push(real);
        }
    }
    dirs.extend(["/usr/bin", "/bin"].map(PathBuf::from));
    std::env::join_paths(dirs).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_project_can_be_one() {
        let home = Path::new("/home/me");
        for whole in ["/", "/home", "/home/me", "/tmp"] {
            assert!(unfit(Path::new(whole), Some(home)).is_some(), "{whole}");
        }
        for project in ["/home/me/code", "/tmp/try", "/srv/app"] {
            assert_eq!(unfit(Path::new(project), Some(home)), None, "{project}");
        }
    }

    #[test]
    fn a_write_stays_in_the_project_and_off_what_runs_later() {
        let scratch = eve_test_support::scratch::scratch("eve-jail-write");
        let root = scratch.as_path().join("app");
        std::fs::create_dir_all(root.join(".git/hooks")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(scratch.as_path().join("outside"), "x").unwrap();
        std::os::unix::fs::symlink(scratch.as_path(), root.join("up")).unwrap();
        std::os::unix::fs::symlink("/nowhere/at/all", root.join("dangling")).unwrap();
        std::os::unix::fs::symlink(".git", root.join("alias")).unwrap();
        for fine in ["a.txt", "src/new/deep.rs", ".gitignore", ".github/ci.yml"] {
            assert_eq!(check_write(&root, fine), Ok(()), "{fine}");
        }
        for bad in [
            "../outside",
            "/etc/passwd",
            "up/outside",
            "up/new",
            "dangling",
            ".git/hooks/pre-commit",
            "alias/hooks/new",
            "lib/.git/config",
            ".eve/config",
            ".eve-chat-2/segments/x",
        ] {
            assert!(check_write(&root, bad).is_err(), "{bad}");
        }
    }
}
