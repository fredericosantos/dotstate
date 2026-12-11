//! Version checking module for `DotState`
//!
//! This module handles checking for new versions of `DotState` from the GitHub
//! releases of this fork (fredericosantos/dotstate), and provides update
//! information to users. Upstream (serkanyersen/dotstate) releases are not
//! used: upstream lacks this fork's manifest v3, so "upgrading" to it would
//! break profiles.

use std::time::Duration;
use update_informer::{registry::GitHub, Check};

/// GitHub repository owner
const REPO_OWNER: &str = "fredericosantos";
/// GitHub repository name
const REPO_NAME: &str = "dotstate";

/// Information about an available update
#[derive(Debug, Clone)]
pub struct UpdateInfo {
    /// Current installed version
    pub current_version: String,
    /// Latest available version
    pub latest_version: String,
    /// URL to the release page
    pub release_url: String,
}

impl UpdateInfo {
    /// The command that installs this release from source, the way the fork
    /// is installed on every machine (`cargo install --git`, pinned to the tag).
    #[must_use]
    pub fn install_args(&self) -> Vec<String> {
        [
            "install",
            "--git",
            &format!("https://github.com/{REPO_OWNER}/{REPO_NAME}"),
            "--tag",
            &self.latest_version,
            "--locked",
            "--force",
        ]
        .iter()
        .map(ToString::to_string)
        .collect()
    }

    /// `install_args` as one shell line, for display.
    #[must_use]
    pub fn install_command(&self) -> String {
        format!("cargo {}", self.install_args().join(" "))
    }

    /// Get the GitHub releases URL
    #[must_use]
    pub fn releases_url() -> String {
        format!("https://github.com/{REPO_OWNER}/{REPO_NAME}/releases")
    }
}

/// Check for updates using update-informer
///
/// This function respects the check interval configured by the user.
/// Results are cached by update-informer to prevent excessive API calls.
///
/// # Arguments
/// * `interval_hours` - How often to check for updates (in hours)
///
/// # Returns
/// * `Some(UpdateInfo)` if a newer version is available
/// * `None` if already up to date or check failed/skipped
#[must_use]
pub fn check_for_updates(_interval_hours: u64) -> Option<UpdateInfo> {
    // Always do a fresh check - the TUI only calls this once at startup anyway
    // Using Duration::ZERO bypasses the "first run" caching behavior
    check_for_updates_now()
}

/// Force check for updates, ignoring the cache
///
/// This is useful for the `dotstate upgrade` command where the user
/// explicitly wants to check for updates.
///
/// # Returns
/// * `Some(UpdateInfo)` if a newer version is available
/// * `None` if already up to date or check failed
pub fn check_for_updates_now() -> Option<UpdateInfo> {
    if network_disabled() {
        return None;
    }
    let current_version = env!("CARGO_PKG_VERSION");
    let repo = format!("{REPO_OWNER}/{REPO_NAME}");

    // Use Duration::ZERO to skip cache and force a fresh check every time
    let informer = update_informer::new(GitHub, &repo, current_version).interval(Duration::ZERO);

    match informer.check_version() {
        Ok(Some(new_version)) => {
            let version_str = new_version.to_string();
            // version_str already includes 'v' prefix from GitHub tags
            Some(UpdateInfo {
                current_version: current_version.to_string(),
                latest_version: version_str.clone(),
                release_url: format!(
                    "https://github.com/{REPO_OWNER}/{REPO_NAME}/releases/tag/{version_str}"
                ),
            })
        }
        Ok(None) => None,
        Err(e) => {
            // Log full error details for debugging
            let error_msg = e.to_string();
            tracing::debug!(
                "Update check failed - error: '{}', error kind: {:?}, source: {:?}",
                error_msg,
                e,
                e.source()
            );
            None
        }
    }
}

/// Check for updates and return a Result to distinguish errors from "no updates"
///
/// # Returns
/// * `Ok(Some(UpdateInfo))` if a newer version is available
/// * `Ok(None)` if already up to date
/// * `Err(String)` if the check failed
pub fn check_for_updates_with_result() -> Result<Option<UpdateInfo>, String> {
    if network_disabled() {
        return Ok(None);
    }
    let current_version = env!("CARGO_PKG_VERSION");
    let repo = format!("{REPO_OWNER}/{REPO_NAME}");

    // Use Duration::ZERO to skip cache and force a fresh check every time
    let informer = update_informer::new(GitHub, &repo, current_version).interval(Duration::ZERO);

    match informer.check_version() {
        Ok(Some(new_version)) => {
            let version_str = new_version.to_string();
            // version_str already includes 'v' prefix from GitHub tags
            Ok(Some(UpdateInfo {
                current_version: current_version.to_string(),
                latest_version: version_str.clone(),
                release_url: format!(
                    "https://github.com/{REPO_OWNER}/{REPO_NAME}/releases/tag/{version_str}"
                ),
            }))
        }
        Ok(None) => Ok(None),
        Err(e) => {
            let error_msg = format!("{e}");
            let mut error_details = error_msg.clone();

            // Include source error if available
            if let Some(source) = e.source() {
                let source_str = source.to_string();
                error_details.push_str(": ");
                error_details.push_str(&source_str);

                // Detect if it's a timeout (could be client or server-side)
                if source_str.contains("timed out") || error_msg.contains("timeout") {
                    tracing::debug!(
                        "Update check timed out (GitHub API may be slow or unavailable)"
                    );
                } else {
                    tracing::debug!("Update check failed: {}", error_details);
                }
            } else {
                tracing::debug!("Update check failed: {}", error_details);
            }

            Err(error_details)
        }
    }
}

/// Get the current version of `DotState`
#[must_use]
pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Tests run with `DOTSTATE_TEST_HOME` set (see `get_home_dir`). They must
/// never reach GitHub: every rebuilt test binary is a new program to an
/// outbound firewall, and the result would depend on the network.
fn network_disabled() -> bool {
    std::env::var_os("DOTSTATE_TEST_HOME").is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_current_version() {
        let version = current_version();
        assert!(!version.is_empty());
        // Should be a valid semver
        assert!(version.contains('.'));
    }

    #[test]
    fn test_current_version_matches_cargo() {
        let version = current_version();
        assert_eq!(version, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn test_install_command_uses_this_fork_and_the_tag() {
        let info = UpdateInfo {
            current_version: "0.5.0-fsx.1".to_string(),
            latest_version: "v0.5.0-fsx.2".to_string(),
            release_url: String::new(),
        };
        assert_eq!(
            info.install_command(),
            "cargo install --git https://github.com/fredericosantos/dotstate --tag v0.5.0-fsx.2 --locked --force"
        );
    }

    #[test]
    fn test_releases_url() {
        let url = UpdateInfo::releases_url();
        assert!(url.contains("github.com"));
        assert!(url.contains("releases"));
        assert!(url.contains(REPO_OWNER));
        assert!(url.contains(REPO_NAME));
    }

    #[test]
    fn test_update_info_creation() {
        let info = UpdateInfo {
            current_version: "1.0.0".to_string(),
            latest_version: "2.0.0".to_string(),
            release_url: "https://github.com/test/repo/releases/tag/v2.0.0".to_string(),
        };

        assert_eq!(info.current_version, "1.0.0");
        assert_eq!(info.latest_version, "2.0.0");
        assert!(info.release_url.contains("v2.0.0"));
    }

    #[test]
    fn test_update_info_clone() {
        let info = UpdateInfo {
            current_version: "1.0.0".to_string(),
            latest_version: "2.0.0".to_string(),
            release_url: "https://example.com".to_string(),
        };

        let cloned = info.clone();
        assert_eq!(info.current_version, cloned.current_version);
        assert_eq!(info.latest_version, cloned.latest_version);
        assert_eq!(info.release_url, cloned.release_url);
    }

    #[test]
    fn test_repo_constants() {
        assert_eq!(REPO_OWNER, "fredericosantos");
        assert_eq!(REPO_NAME, "dotstate");
    }

    #[test]
    fn test_releases_url_format() {
        let url = UpdateInfo::releases_url();
        let expected = format!("https://github.com/{REPO_OWNER}/{REPO_NAME}/releases");
        assert_eq!(url, expected);
    }
}
