//! `-e`, `--dir`, `--title` and `--app-id`: a new window on a new session on This
//! Computer, which is how desktops use Rex Ox as their default terminal.

use std::{
    fmt,
    path::{Path, PathBuf},
};

use anyhow::{Result, bail};

/// What the command line asked of the new session's first terminal.
#[derive(Clone, Default, PartialEq)]
pub struct Request {
    pub command: Option<Vec<String>>,
    pub dir: Option<String>,
    pub title: Option<String>,
    pub app_id: Option<String>,
}

// The command can carry secrets, so it never reaches a log or Copy Debug Info.
impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("command", &self.command.as_ref().map(|_| "…"))
            .field("dir", &self.dir)
            .field("title", &self.title)
            .finish()
    }
}

impl Request {
    pub fn is_requested(&self) -> bool {
        self.command.is_some() || self.dir.is_some() || self.title.is_some() || self.app_id.is_some()
    }

    /// The option an error names, never the command itself.
    pub fn option(&self) -> &'static str {
        if self.command.is_some() {
            "-e"
        } else if self.dir.is_some() {
            "--dir"
        } else if self.app_id.is_some() {
            "--app-id"
        } else {
            "--title"
        }
    }

    /// Resolves the folder against `working_dir` and checks that the terminal
    /// can enter it before any window or session opens.
    pub fn shell(self, working_dir: impl FnOnce() -> std::io::Result<PathBuf>) -> Result<Shell> {
        let Self { command, dir, title, app_id } = self;
        let cwd = match (dir, &command) {
            (Some(dir), _) => Some(existing_folder(&absolute(Path::new(&dir), working_dir)?, "--dir")?),
            (None, Some(_)) => {
                let here = working_dir().map_err(|_| anyhow::anyhow!("-e: the current folder is unavailable"))?;
                Some(existing_folder(&here, "-e")?)
            }
            (None, None) => None,
        };
        let label = title.map(|title| title.trim().to_owned()).filter(|title| !title.is_empty());
        Ok(Shell { command, cwd, label, app_id, launched: true })
    }
}

fn absolute(dir: &Path, working_dir: impl FnOnce() -> std::io::Result<PathBuf>) -> Result<PathBuf> {
    if dir.is_absolute() {
        return Ok(dir.to_path_buf());
    }
    match working_dir() {
        Ok(base) => Ok(base.join(dir)),
        Err(_) => bail!("--dir {}: the current folder is unavailable", dir.display()),
    }
}

fn existing_folder(path: &Path, option: &str) -> Result<String> {
    if let Err(reason) = crate::folder_io::check_working_directory(path) {
        bail!("{option} {}: {reason}", path.display());
    }
    match path.to_str() {
        Some(path) => Ok(path.to_owned()),
        None => bail!("{option} {}: the folder name is not UTF-8", path.display()),
    }
}

/// The first terminal of a window's new session. Empty for **New Window**.
#[derive(Clone, Default, PartialEq)]
pub struct Shell {
    /// Runs without a shell, and in place of **Startup command**.
    pub command: Option<Vec<String>>,
    pub cwd: Option<String>,
    pub label: Option<String>,
    pub app_id: Option<String>,
    /// Asked for on the command line, even when every value turned out
    /// empty, such as a blank `--title`.
    pub launched: bool,
}

impl fmt::Debug for Shell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shell")
            .field("command", &self.command.as_ref().map(|_| "…"))
            .field("cwd", &self.cwd)
            .field("label", &self.label)
            .field("launched", &self.launched)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lab_dir() -> tempfile::TempDir {
        tempfile::Builder::new().prefix("rex-launch-").tempdir().unwrap()
    }

    #[test]
    fn a_command_starts_in_the_working_directory_and_a_dir_overrides_it() {
        let lab = lab_dir();
        let base = lab.path().to_path_buf();
        std::fs::create_dir(base.join("Lab Alpha")).unwrap();
        let command = Some(vec!["sh".to_owned(), "-c".to_owned(), "echo ready".to_owned()]);
        let request = Request { command: command.clone(), ..Request::default() };
        let shell = request.shell(|| Ok(base.clone())).unwrap();
        assert_eq!(shell.command, command);
        assert_eq!(shell.cwd.as_deref(), base.to_str());

        let request = Request { dir: Some("Lab Alpha".into()), title: Some("  Lab ".into()), ..Request::default() };
        let shell = request.shell(|| Ok(base.clone())).unwrap();
        assert_eq!(shell.command, None);
        assert_eq!(shell.cwd.as_deref(), base.join("Lab Alpha").to_str());
        assert_eq!(shell.label.as_deref(), Some("Lab"));

        let absolute = base.join("Lab Alpha").to_str().unwrap().to_owned();
        let request = Request { dir: Some(absolute.clone()), ..Request::default() };
        assert_eq!(request.shell(|| Err(std::io::ErrorKind::NotFound.into())).unwrap().cwd, Some(absolute));
    }

    #[test]
    fn a_title_alone_names_the_session_and_leaves_the_folder_to_the_server() {
        let request = Request { title: Some("Lab Beta".into()), ..Request::default() };
        let shell = request.shell(|| panic!("no folder to resolve")).unwrap();
        assert_eq!(shell, Shell { label: Some("Lab Beta".into()), launched: true, ..Shell::default() });
        // A blank title leaves the name to the server but is still a launch.
        let blank = Request { title: Some(" ".into()), ..Request::default() };
        assert_eq!(
            blank.shell(|| panic!("no folder to resolve")).unwrap(),
            Shell { launched: true, ..Shell::default() }
        );
    }

    #[test]
    fn a_missing_folder_or_a_file_is_refused_and_named_without_the_command() {
        let lab = lab_dir();
        let base = lab.path().to_path_buf();
        std::fs::write(base.join("notes.txt"), "").unwrap();
        let secret = vec!["printf".to_owned(), "token-alpha".to_owned()];
        for (dir, says) in [("missing", "no such folder"), ("notes.txt", "not a folder")] {
            let request = Request { command: Some(secret.clone()), dir: Some(dir.into()), ..Request::default() };
            let error = request.shell(|| Ok(base.clone())).unwrap_err().to_string();
            assert!(error.starts_with("--dir "), "{error}");
            assert!(error.contains(&base.join(dir).display().to_string()) && error.ends_with(says), "{error}");
            assert!(!error.contains("token-alpha"), "{error}");
            assert!(!base.join("missing").exists());
        }
        let request = Request { command: Some(secret), ..Request::default() };
        let error = request.shell(|| Err(std::io::ErrorKind::NotFound.into())).unwrap_err().to_string();
        assert_eq!(error, "-e: the current folder is unavailable");
    }

    #[test]
    fn dir_refuses_a_folder_without_search_permission() {
        use std::os::unix::fs::PermissionsExt;

        if rustix::process::geteuid().is_root() {
            return;
        }
        let lab = lab_dir();
        let path = lab.path();
        let request = Request { dir: Some(path.to_str().unwrap().into()), ..Request::default() };
        let original = path.metadata().unwrap().permissions();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o400)).unwrap();
        let result = request.shell(|| Ok(path.to_owned()));
        std::fs::set_permissions(path, original).unwrap();

        assert_eq!(result.unwrap_err().to_string(), format!("--dir {}: cannot enter folder", path.display()));
    }

    #[test]
    fn debug_output_never_shows_the_command() {
        let request = Request { command: Some(vec!["token-alpha".into()]), ..Request::default() };
        assert!(!format!("{request:?}").contains("token-alpha"));
        let shell = Shell { command: request.command.clone(), ..Shell::default() };
        assert!(!format!("{shell:?}").contains("token-alpha"));
        assert_eq!(request.option(), "-e");
    }
}
