//! A private HOME/XDG tree applied to one command at a time.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;

/// Variables that would connect a child to the developer's desktop session.
const SESSION_KEYS: &[&str] = &[
    "DISPLAY",
    "XAUTHORITY",
    "WAYLAND_DISPLAY",
    "DBUS_SESSION_BUS_ADDRESS",
    "SESSION_MANAGER",
    "LD_PRELOAD",
];

/// An isolated directory tree for one test process.
///
/// The directory is removed on drop. Nothing here mutates the test process's
/// own environment: [`configure`](Self::configure) edits a [`Command`] so
/// concurrent laboratories cannot observe each other's HOME or XDG paths.
pub struct PrivateEnvironment {
    root: TempDir,
}

impl PrivateEnvironment {
    /// Create the tree with `0700` directories under `prefix`.
    pub fn new(prefix: &str) -> io::Result<Self> {
        let root = tempfile::Builder::new().prefix(prefix).tempdir()?;
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700))?;
        for name in ["home", "runtime", "config", "state", "cache", "tmp"] {
            let path = root.path().join(name);
            fs::create_dir(&path)?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        }
        Ok(Self { root })
    }

    /// The tree root.
    pub fn root(&self) -> &Path {
        self.root.path()
    }

    /// A path inside the tree.
    pub fn join(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    /// `HOME` for children.
    pub fn home(&self) -> PathBuf {
        self.join("home")
    }

    /// `XDG_RUNTIME_DIR` for children (mode `0700`).
    pub fn runtime(&self) -> PathBuf {
        self.join("runtime")
    }

    /// `XDG_CONFIG_HOME` for children.
    pub fn config(&self) -> PathBuf {
        self.join("config")
    }

    /// `XDG_STATE_HOME` for children.
    pub fn state(&self) -> PathBuf {
        self.join("state")
    }

    /// `XDG_CACHE_HOME` for children.
    pub fn cache(&self) -> PathBuf {
        self.join("cache")
    }

    /// `TMPDIR` for children.
    pub fn tmp(&self) -> PathBuf {
        self.join("tmp")
    }

    /// Replace inherited session state on `command` with this tree.
    ///
    /// `MAVERICK_*` variables are removed so a child cannot inherit the
    /// mission or another test's configuration. A caller that needs `DISPLAY`
    /// (or `XAUTHORITY`) sets it afterwards, deliberately.
    pub fn configure(&self, command: &mut Command) {
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("MAVERICK_") {
                command.env_remove(&key);
            }
        }
        for key in SESSION_KEYS {
            command.env_remove(OsString::from(key));
        }
        command.env("HOME", self.home());
        command.env("XDG_RUNTIME_DIR", self.runtime());
        command.env("XDG_CONFIG_HOME", self.config());
        command.env("XDG_STATE_HOME", self.state());
        command.env("XDG_CACHE_HOME", self.cache());
        command.env("TMPDIR", self.tmp());
    }
}

#[cfg(test)]
mod tests {
    use super::PrivateEnvironment;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    #[test]
    fn the_tree_is_private_and_removed_on_drop() {
        let environment = PrivateEnvironment::new("testkit-env-").unwrap();
        let root = environment.root().to_path_buf();
        let mode = std::fs::metadata(environment.runtime())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
        drop(environment);
        assert!(!root.exists(), "the private tree survived its guard");
    }

    #[test]
    fn configuration_does_not_touch_this_process() {
        let before = std::env::var_os("HOME");
        let environment = PrivateEnvironment::new("testkit-env-").unwrap();
        let mut command = Command::new("true");
        environment.configure(&mut command);
        assert_eq!(std::env::var_os("HOME"), before);
    }
}
