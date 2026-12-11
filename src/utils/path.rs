use std::path::{Path, PathBuf};

/// Get the home directory, with fallback to "/"
///
/// In tests, set `DOTSTATE_TEST_HOME` env var to override.
#[must_use]
pub fn get_home_dir() -> PathBuf {
    if let Ok(test_home) = std::env::var("DOTSTATE_TEST_HOME") {
        return PathBuf::from(test_home);
    }
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

/// Check if a path is a git repository
///
/// This is a simple check for the immediate directory.
/// For more robust detection (including nested repos), use `sync_validation::contains_git_repo`.
#[must_use]
pub fn is_git_repo(path: &Path) -> bool {
    if path.is_dir() {
        path.join(".git").exists()
    } else {
        false
    }
}

/// Check if a path is safe to add as a custom file/folder
/// Returns (`is_safe`, `reason_if_not_safe`)
#[must_use]
pub fn is_safe_to_add(path: &Path, repo_path: &Path) -> (bool, Option<String>) {
    let home_dir = get_home_dir();

    // Check if it's the home folder itself
    if path == home_dir {
        return (false, Some("Cannot add home folder".to_string()));
    }

    // Check if it's the root folder
    if path == Path::new("/") {
        return (false, Some("Cannot add root folder".to_string()));
    }

    // Check if it's the storage repo itself
    if path == repo_path {
        return (
            false,
            Some("Cannot add storage repository folder".to_string()),
        );
    }

    // Check if it's a parent of the storage repo
    if repo_path.strip_prefix(path).is_ok() {
        return (
            false,
            Some("Cannot add a parent folder of the storage repository".to_string()),
        );
    }

    // Check if storage repo is a parent of this path (this is actually OK, but we should warn)
    // Actually, this is fine - we can add files inside the repo

    (true, None)
}

/// The folder link that puts `target` inside the dotfiles repo, if any.
///
/// When a home folder is itself a symlink into the repo (for example
/// `~/.agents/skills/x -> <repo>/common/.agents/skills/x`), every path below it
/// is a stored file. Linking, copying or restoring such a path would act on
/// the stored copy itself. Returns the outermost symlinked ancestor that
/// resolves into the repo, or the nearest existing ancestor if the path is in
/// the repo without a link; `None` when the path is outside the repo.
#[must_use]
pub fn linked_into_repo(target: &Path, repo_path: &Path) -> Option<PathBuf> {
    let repo_real = std::fs::canonicalize(repo_path).ok()?;
    let existing = target.parent()?.ancestors().find(|a| a.exists())?;
    if !std::fs::canonicalize(existing)
        .ok()?
        .starts_with(&repo_real)
    {
        return None;
    }
    existing
        .ancestors()
        .filter(|a| a.symlink_metadata().is_ok_and(|m| m.is_symlink()))
        .filter(|a| std::fs::canonicalize(a).is_ok_and(|r| r.starts_with(&repo_real)))
        .last()
        .unwrap_or(existing)
        .to_path_buf()
        .into()
}

/// Get the config directory path (always ~/.config/dotstate, regardless of OS)
///
/// In tests, set `DOTSTATE_TEST_CONFIG_DIR` env var to override.
#[must_use]
pub fn get_config_dir() -> PathBuf {
    if let Ok(test_config) = std::env::var("DOTSTATE_TEST_CONFIG_DIR") {
        return PathBuf::from(test_config);
    }
    get_home_dir().join(".config").join("dotstate")
}

/// Get the config file path (always ~/.config/dotstate/config.toml, regardless of OS)
#[must_use]
pub fn get_config_path() -> PathBuf {
    get_config_dir().join("config.toml")
}

/// Expand a path string, handling ~ and relative paths
///
/// # Arguments
/// * `path_str` - Path string that may contain ~ or be relative
///
/// # Returns
/// Expanded `PathBuf`
#[must_use]
pub fn expand_path(path_str: &str) -> PathBuf {
    let home_dir = get_home_dir();

    if path_str.starts_with('/') {
        PathBuf::from(path_str)
    } else if let Some(stripped) = path_str.strip_prefix("~/") {
        home_dir.join(stripped)
    } else if path_str == "~" {
        home_dir
    } else {
        // Relative path - join with home directory
        home_dir.join(path_str)
    }
}

/// Format a path for display (shorten if too long, show ~ for home)
///
/// # Arguments
/// * `path` - Path to format
///
/// # Returns
/// Formatted string
#[allow(dead_code)]
#[must_use]
pub fn format_path_for_display(path: &Path) -> String {
    let home_dir = get_home_dir();

    if let Ok(relative) = path.strip_prefix(&home_dir) {
        if relative.as_os_str().is_empty() {
            "~".to_string()
        } else {
            format!("~/{}", relative.to_string_lossy())
        }
    } else {
        path.to_string_lossy().to_string()
    }
}

/// Check if a path is a dotfile (starts with .)
///
/// # Arguments
/// * `path` - Path to check
///
/// # Returns
/// True if the path represents a dotfile
#[allow(dead_code)]
#[must_use]
pub fn is_dotfile(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|s| s.starts_with('.'))
}

/// Get the repository path from the config file
///
/// # Returns
/// `PathBuf` to the repository directory
pub fn get_repository_path() -> anyhow::Result<PathBuf> {
    use crate::config::Config;
    let config_path = get_config_path();
    let config = Config::load_or_create(&config_path)
        .map_err(|e| anyhow::anyhow!("Failed to load config: {e}"))?;
    Ok(config.repo_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The single `expand_path` implementation shared by every caller (file
    /// browser, dotfile selection, storage setup). Relative paths resolve
    /// against the home directory, never against the process CWD.
    ///
    /// Assertions are structural on purpose: another test may override
    /// `DOTSTATE_TEST_HOME` concurrently, so no comparison against one
    /// specific home directory.
    #[test]
    fn test_expand_path() {
        // Absolute paths pass through unchanged.
        assert_eq!(
            expand_path("/absolute/path"),
            PathBuf::from("/absolute/path")
        );

        // `~/...` expands under the home directory.
        let tilde_path = expand_path("~/test");
        assert!(tilde_path.is_absolute(), "~ must expand: {tilde_path:?}");
        assert!(tilde_path.ends_with("test"));

        // A bare `~` is the home directory.
        assert!(expand_path("~").is_absolute());

        // Relative paths join onto home instead of staying relative.
        let relative = expand_path("repos/dotfiles");
        assert!(
            relative.is_absolute(),
            "relative paths must resolve against home: {relative:?}"
        );
        assert!(relative.ends_with("repos/dotfiles"));
    }
}
