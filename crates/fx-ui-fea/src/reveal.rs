//! Show a finished export in the system file browser, or open it with its default app.
//!
//! The command for each platform is built by [`command_for`] (pure, unit-tested) and started by
//! [`run`] without waiting: a short-lived helper thread reaps the child so no zombie is left, and
//! the window thread never blocks. Native only; the panel hides these buttons in the browser.

use std::ffi::OsString;
use std::path::Path;

/// What to do with an exported file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileAction {
    /// Show the file selected in the system file browser (macOS, Windows) or open its folder (Linux).
    Reveal,
    /// Open the file with the app the system associates with it.
    Open,
}

/// The desktop platforms a command is built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    Windows,
    Linux,
}

impl Platform {
    /// The platform this build runs on (other Unix desktops use the Linux `xdg-open` path).
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }

    /// The Reveal button's text on this platform.
    #[must_use]
    pub const fn reveal_label(self) -> &'static str {
        match self {
            Self::MacOs => "Reveal in Finder",
            Self::Windows | Self::Linux => "Show in Folder",
        }
    }
}

/// A program and its arguments, ready to spawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsCommand {
    pub program: &'static str,
    pub args: Vec<OsString>,
}

/// The command that performs `action` on `path` on `platform`.
///
/// macOS: `open -R <path>` / `open <path>`. Windows: `explorer /select, <path>` /
/// `explorer <path>` (never `cmd /c start`: cmd re-parses `&`, `^` and `%VAR%` in the path).
/// Linux: `xdg-open <folder>` / `xdg-open <path>`.
#[must_use]
pub fn command_for(action: FileAction, path: &Path, platform: Platform) -> OsCommand {
    let p = path.as_os_str().to_os_string();
    match (platform, action) {
        (Platform::MacOs, FileAction::Reveal) => OsCommand { program: "open", args: vec!["-R".into(), p] },
        (Platform::MacOs, FileAction::Open) => OsCommand { program: "open", args: vec![p] },
        (Platform::Windows, FileAction::Reveal) => OsCommand { program: "explorer", args: vec!["/select,".into(), p] },
        (Platform::Windows, FileAction::Open) => OsCommand { program: "explorer", args: vec![p] },
        (Platform::Linux, FileAction::Reveal) => {
            let folder = path.parent().filter(|d| !d.as_os_str().is_empty()).map_or(p, |d| d.as_os_str().to_os_string());
            OsCommand { program: "xdg-open", args: vec![folder] }
        }
        (Platform::Linux, FileAction::Open) => OsCommand { program: "xdg-open", args: vec![p] },
    }
}

/// Perform `action` on `path` on this platform without waiting for it.
///
/// # Errors
/// The path does not exist (a moved or deleted export), or the helper program could not start.
pub fn run(action: FileAction, path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("{} no longer exists", path.display()));
    }
    let cmd = command_for(action, path, Platform::current());
    let mut child = std::process::Command::new(cmd.program)
        .args(&cmd.args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("Could not start `{}`: {e}", cmd.program))?;
    // Reap the helper off the window thread so it never lingers as a zombie. A failed thread
    // spawn only leaves the short-lived child unreaped until SolidCraft exits.
    let _ = std::thread::Builder::new().name("fx-fea-reveal".into()).spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn args(cmd: &OsCommand) -> Vec<String> {
        cmd.args.iter().map(|a| a.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn each_platform_builds_its_reveal_and_open_commands() {
        let file = PathBuf::from("/cache/exports/my study/result.vtu");
        let reveal = command_for(FileAction::Reveal, &file, Platform::MacOs);
        assert_eq!((reveal.program, args(&reveal)), ("open", vec!["-R".to_owned(), "/cache/exports/my study/result.vtu".to_owned()]));
        let open = command_for(FileAction::Open, &file, Platform::MacOs);
        assert_eq!((open.program, args(&open)), ("open", vec!["/cache/exports/my study/result.vtu".to_owned()]));

        // The path stays one argument, spaces and all: no shell splits it.
        let reveal = command_for(FileAction::Reveal, &file, Platform::Windows);
        assert_eq!((reveal.program, args(&reveal)), ("explorer", vec!["/select,".to_owned(), "/cache/exports/my study/result.vtu".to_owned()]));
        let open = command_for(FileAction::Open, &file, Platform::Windows);
        assert_eq!((open.program, args(&open)), ("explorer", vec!["/cache/exports/my study/result.vtu".to_owned()]));
        // No shell sits between the path and the program, so `&` or `%` in it is never re-parsed.
        let odd = command_for(FileAction::Open, Path::new(r"C:\Users\R&D\%TEMP%\r.vtu"), Platform::Windows);
        assert_eq!((odd.program, args(&odd)), ("explorer", vec![r"C:\Users\R&D\%TEMP%\r.vtu".to_owned()]));

        // Linux opens the folder (file managers differ on selecting a file), and the file itself.
        let reveal = command_for(FileAction::Reveal, &file, Platform::Linux);
        assert_eq!((reveal.program, args(&reveal)), ("xdg-open", vec!["/cache/exports/my study".to_owned()]));
        let open = command_for(FileAction::Open, &file, Platform::Linux);
        assert_eq!((open.program, args(&open)), ("xdg-open", vec!["/cache/exports/my study/result.vtu".to_owned()]));

        // A bare file name has no folder to open: the path itself is used.
        let bare = command_for(FileAction::Reveal, Path::new("result.vtu"), Platform::Linux);
        assert_eq!(args(&bare), vec!["result.vtu".to_owned()]);
    }

    #[test]
    fn labels_follow_the_platform() {
        assert_eq!(Platform::MacOs.reveal_label(), "Reveal in Finder");
        assert_eq!(Platform::Windows.reveal_label(), "Show in Folder");
        assert_eq!(Platform::Linux.reveal_label(), "Show in Folder");
        if cfg!(target_os = "macos") {
            assert_eq!(Platform::current(), Platform::MacOs);
        }
    }

    #[test]
    fn missing_paths_are_refused_before_anything_starts() {
        let gone = std::env::temp_dir().join("fx-ui-fea-reveal-test-missing").join("nothing-here.vtu");
        for action in [FileAction::Reveal, FileAction::Open] {
            let err = run(action, &gone).unwrap_err();
            assert!(err.contains("no longer exists") && err.contains("nothing-here.vtu"), "{err}");
        }
    }
}
