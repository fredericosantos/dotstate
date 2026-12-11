//! Storage setup service for GitHub repository setup state machine.
//!
//! This service handles the asynchronous GitHub setup process including:
//! - Token validation
//! - Repository existence check
//! - Repository cloning or creation
//! - Repository initialization
//! - Profile discovery
//!
//! The service uses tokio spawn and oneshot channels to run operations
//! asynchronously while the UI remains responsive.

use crate::config::{Config, GitHubConfig};
use crate::git::GitManager;
use crate::github::GitHubClient;
use crate::ui::{GitHubSetupData, GitHubSetupStep};
use crate::utils::ProfileManifest;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use tokio::sync::oneshot;
use tracing::{info, warn};

/// Result of a setup step execution
#[derive(Debug)]
pub enum StepResult {
    /// Step completed successfully, continue to next step
    Continue {
        /// Next step to execute
        next_step: GitHubSetupStep,
        /// Updated setup data
        setup_data: GitHubSetupData,
        /// Status message to display
        status_message: String,
        /// Optional delay before processing next step
        delay_ms: Option<u64>,
    },
    /// Setup completed successfully
    Complete {
        /// Final setup data
        setup_data: GitHubSetupData,
        /// Updated config to save
        github_config: GitHubConfig,
        /// Discovered profiles
        profiles: Vec<String>,
        /// Whether this is a new repository
        is_new_repo: bool,
    },
    /// Step failed with error
    Failed {
        /// Error message to display
        error_message: String,
        /// Whether to clean up local repo
        cleanup_repo: bool,
    },
}

/// Handle for polling step completion
pub struct StepHandle {
    /// Oneshot receiver for the step result
    pub receiver: oneshot::Receiver<Result<StepResult>>,
}

impl StepHandle {
    /// Try to receive the result without blocking
    pub fn try_recv(&mut self) -> Option<Result<StepResult>> {
        match self.receiver.try_recv() {
            Ok(result) => Some(result),
            Err(oneshot::error::TryRecvError::Empty) => None,
            Err(oneshot::error::TryRecvError::Closed) => {
                Some(Err(anyhow::anyhow!("Step channel closed unexpectedly")))
            }
        }
    }
}

/// Service for managing GitHub storage setup
pub struct StorageSetupService;

impl StorageSetupService {
    /// Start processing a setup step asynchronously
    ///
    /// Returns a `StepHandle` that can be polled for the result.
    pub fn start_step(
        runtime: &tokio::runtime::Runtime,
        step: GitHubSetupStep,
        setup_data: GitHubSetupData,
        config: &Config,
    ) -> StepHandle {
        let (sender, receiver) = oneshot::channel();

        // Clone data needed for the async task
        let repo_path = config.repo_path.clone();
        let active_profile = config.active_profile.clone();
        // The setup must honour the same credential-embedding setting as
        // the rest of the app (clone origin, push/pull auth).
        let embed_credentials = config.embed_credentials_in_url;
        let setup_data_clone = setup_data.clone();

        runtime.spawn(async move {
            let result = Self::process_step_async(
                step,
                setup_data_clone,
                repo_path,
                active_profile,
                embed_credentials,
            )
            .await;
            let _ = sender.send(result);
        });

        StepHandle { receiver }
    }

    /// Process a setup step asynchronously
    async fn process_step_async(
        step: GitHubSetupStep,
        setup_data: GitHubSetupData,
        repo_path: PathBuf,
        active_profile: String,
        embed_credentials: bool,
    ) -> Result<StepResult> {
        match step {
            GitHubSetupStep::Connecting => Self::handle_connecting(setup_data).await,
            GitHubSetupStep::ValidatingToken => Self::handle_validating_token(setup_data).await,
            GitHubSetupStep::CheckingRepo => Self::handle_checking_repo(setup_data).await,
            GitHubSetupStep::CloningRepo => {
                Self::handle_cloning_repo(setup_data, &repo_path, embed_credentials).await
            }
            GitHubSetupStep::CreatingRepo => Self::handle_creating_repo(setup_data).await,
            GitHubSetupStep::InitializingRepo => {
                Self::handle_initializing_repo(
                    setup_data,
                    &repo_path,
                    &active_profile,
                    embed_credentials,
                )
                .await
            }
            GitHubSetupStep::DiscoveringProfiles => {
                Self::handle_discovering_profiles(setup_data, &repo_path).await
            }
            GitHubSetupStep::Complete => Self::handle_complete(setup_data, &repo_path).await,
        }
    }

    /// Handle the Connecting step (transition to `ValidatingToken`)
    async fn handle_connecting(setup_data: GitHubSetupData) -> Result<StepResult> {
        Ok(StepResult::Continue {
            next_step: GitHubSetupStep::ValidatingToken,
            setup_data,
            status_message: "Validating your token...".to_string(),
            delay_ms: Some(800),
        })
    }

    /// Handle the `ValidatingToken` step
    async fn handle_validating_token(mut setup_data: GitHubSetupData) -> Result<StepResult> {
        let client = GitHubClient::new(setup_data.token.clone());

        match client.get_user().await {
            Ok(user) => {
                // A transient API error here must not propagate as a channel
                // error: no local repo exists yet, so fail cleanly without
                // cleanup.
                let repo_exists = match client.repo_exists(&user.login, &setup_data.repo_name).await
                {
                    Ok(exists) => exists,
                    Err(e) => {
                        return Ok(StepResult::Failed {
                            error_message: format!("Failed to check repository: {e}"),
                            cleanup_repo: false,
                        });
                    }
                };

                setup_data.username = Some(user.login);
                setup_data.repo_exists = Some(repo_exists);

                Ok(StepResult::Continue {
                    next_step: GitHubSetupStep::CheckingRepo,
                    setup_data,
                    status_message: "Checking if repository exists...".to_string(),
                    delay_ms: Some(600),
                })
            }
            Err(e) => Ok(StepResult::Failed {
                error_message: format!("Authentication failed: {e}"),
                cleanup_repo: false,
            }),
        }
    }

    /// Handle the `CheckingRepo` step
    async fn handle_checking_repo(setup_data: GitHubSetupData) -> Result<StepResult> {
        // Extract and validate required fields using pattern matching
        let (Some(username), Some(_repo_exists)) =
            (setup_data.username.clone(), setup_data.repo_exists)
        else {
            return Ok(StepResult::Failed {
                error_message: "Internal error: Setup state is invalid. Please try again."
                    .to_string(),
                cleanup_repo: false,
            });
        };

        let repo_name = setup_data.repo_name.clone();

        if setup_data.repo_exists == Some(true) {
            Ok(StepResult::Continue {
                next_step: GitHubSetupStep::CloningRepo,
                setup_data,
                status_message: format!("Cloning repository {username}/{repo_name}..."),
                delay_ms: Some(500),
            })
        } else {
            Ok(StepResult::Continue {
                next_step: GitHubSetupStep::CreatingRepo,
                setup_data,
                status_message: format!("Creating repository {username}/{repo_name}..."),
                delay_ms: Some(600),
            })
        }
    }

    /// Handle the `CloningRepo` step
    async fn handle_cloning_repo(
        mut setup_data: GitHubSetupData,
        repo_path: &Path,
        embed_credentials: bool,
    ) -> Result<StepResult> {
        let username = match setup_data.username.as_ref() {
            Some(u) => u.clone(),
            None => {
                return Ok(StepResult::Failed {
                    error_message: "Internal error: Username not available. Please try again."
                        .to_string(),
                    cleanup_repo: false,
                });
            }
        };

        let remote_url = format!(
            "https://github.com/{}/{}.git",
            username, setup_data.repo_name
        );

        // Clone is a blocking operation, run in spawn_blocking
        let repo_path_clone = repo_path.to_path_buf();
        let token = setup_data.token.clone();
        let clone_result = tokio::task::spawn_blocking(move || {
            GitManager::clone_or_open_with_options(
                &remote_url,
                &repo_path_clone,
                Some(&token),
                embed_credentials,
            )
        })
        .await?;

        match clone_result {
            Ok((_, was_existing, backup)) => {
                let status = if was_existing {
                    "Using existing repository!".to_string()
                } else {
                    "Repository cloned successfully!".to_string()
                };

                // The replaced contents were kept, not deleted: tell the
                // user where they are so they can recover or remove them.
                let status = match backup {
                    Some(backup) => format!(
                        "{status}\n\nThe previous contents of the repository \
                         path were kept at {backup:?} for recovery. Delete \
                         that directory manually once you no longer need it."
                    ),
                    None => status,
                };

                setup_data.is_new_repo = false; // Cloned repos are not new
                                                // Record whether this setup run created the local directory:
                                                // only then may cleanup delete it on a later failure.
                setup_data.created_local_dir = !was_existing;

                Ok(StepResult::Continue {
                    next_step: GitHubSetupStep::DiscoveringProfiles,
                    setup_data,
                    status_message: status,
                    delay_ms: Some(600),
                })
            }
            Err(e) => Ok(StepResult::Failed {
                // clone_or_open is atomic: a failed clone leaves the previous
                // contents untouched and removes its own staging directory,
                // so there is nothing for cleanup to delete.
                error_message: format!("Failed to clone repository: {e}"),
                cleanup_repo: false,
            }),
        }
    }

    /// Handle the `CreatingRepo` step
    async fn handle_creating_repo(mut setup_data: GitHubSetupData) -> Result<StepResult> {
        if setup_data.username.is_none() {
            return Ok(StepResult::Failed {
                error_message: "Internal error: Username not available. Please try again."
                    .to_string(),
                cleanup_repo: false,
            });
        }

        let client = GitHubClient::new(setup_data.token.clone());
        let result = client
            .create_repo(
                &setup_data.repo_name,
                "My dotfiles managed by dotstate",
                setup_data.is_private,
            )
            .await;

        match result {
            Ok(_) => {
                setup_data.is_new_repo = true;

                Ok(StepResult::Continue {
                    next_step: GitHubSetupStep::InitializingRepo,
                    setup_data,
                    status_message: "Initializing local repository...".to_string(),
                    delay_ms: Some(500),
                })
            }
            Err(e) => Ok(StepResult::Failed {
                error_message: format!("Failed to create repository: {e}"),
                cleanup_repo: false, // No local repo created yet
            }),
        }
    }

    /// Handle the `InitializingRepo` step
    async fn handle_initializing_repo(
        mut setup_data: GitHubSetupData,
        repo_path: &Path,
        active_profile: &str,
        embed_credentials: bool,
    ) -> Result<StepResult> {
        let username = match setup_data.username.as_ref() {
            Some(u) => u.clone(),
            None => {
                return Ok(StepResult::Failed {
                    error_message: "Internal error: Username not available. Please try again."
                        .to_string(),
                    cleanup_repo: false,
                });
            }
        };

        let token = setup_data.token.clone();
        let repo_name = setup_data.repo_name.clone();
        let repo_path_clone = repo_path.to_path_buf();
        let active_profile_clone = active_profile.to_string();

        // Capture before the blocking call: only a directory that did not
        // exist beforehand was created by this setup run, and only that
        // directory may be deleted if the step fails.
        let dir_created_by_setup = !repo_path.exists();

        // Clone values for use in status message after the blocking call
        let username_for_status = username.clone();
        let repo_name_for_status = repo_name.clone();

        // Run initialization in spawn_blocking since it involves filesystem and git operations
        let init_result = tokio::task::spawn_blocking(move || {
            Self::initialize_repo_blocking(
                &repo_path_clone,
                &username,
                &repo_name,
                &token,
                &active_profile_clone,
                embed_credentials,
            )
        })
        .await?;

        match init_result {
            Ok(_default_profile_name) => {
                setup_data.is_new_repo = true;
                setup_data.created_local_dir = dir_created_by_setup;

                Ok(StepResult::Continue {
                    next_step: GitHubSetupStep::DiscoveringProfiles,
                    setup_data,
                    status_message: format!(
                        "Setup complete!\n\nRepository: {username_for_status}/{repo_name_for_status}\nLocal path: {repo_path:?}\n\nPreparing profile selection..."
                    ),
                    delay_ms: Some(2000),
                })
            }
            Err(e) => Ok(StepResult::Failed {
                error_message: format!("{e}"),
                // Delete only what this step created; a directory that
                // already existed belongs to the user.
                cleanup_repo: dir_created_by_setup,
            }),
        }
    }

    /// Blocking repository initialization
    fn initialize_repo_blocking(
        repo_path: &Path,
        username: &str,
        repo_name: &str,
        token: &str,
        active_profile: &str,
        embed_credentials: bool,
    ) -> Result<String> {
        std::fs::create_dir_all(repo_path).context("Failed to create repository directory")?;

        let mut git_mgr = GitManager::open_or_init(repo_path)?;

        // Add remote
        let remote_url = Self::origin_url(username, repo_name, token, embed_credentials);
        git_mgr.add_remote("origin", &remote_url)?;

        // Create initial commit
        std::fs::write(
            repo_path.join("README.md"),
            format!("# {repo_name}\n\nDotfiles managed by dotstate"),
        )?;

        // Create profile manifest with default profile
        let default_profile_name = if active_profile.is_empty() {
            "Personal".to_string()
        } else {
            active_profile.to_string()
        };

        let manifest = ProfileManifest {
            profiles: vec![crate::utils::profile_manifest::ProfileInfo {
                name: default_profile_name.clone(),
                description: None,
                inherits: None,
                synced_files: Vec::new(),
                packages: Vec::new(),
            }],
            ..Default::default()
        };
        manifest.save(repo_path)?;

        git_mgr.commit_all("Initial commit")?;

        // commit_all creates the first commit on `main`; the fallback only
        // matters in a broken repo where the branch is unreadable.
        let current_branch = git_mgr
            .get_current_branch()
            .unwrap_or_else(|| "main".to_string());

        // Before pushing, integrate any remote commits. A brand-new remote
        // has no branch yet (expected); anything else must not be pushed
        // over.
        Self::sync_remote_before_push(&git_mgr, &current_branch, Some(token))?;

        git_mgr
            .push("origin", &current_branch, Some(token))
            .context(
                "Failed to push to remote. Check your token permissions:\n\
                     - Fine-grained tokens: needs 'Contents' set to 'Read and write'\n\
                     - Classic tokens: needs 'repo' scope",
            )?;

        if let Err(e) = git_mgr.set_upstream_tracking("origin", &current_branch) {
            // Non-fatal - log and continue
            warn!("Failed to set upstream tracking: {}", e);
        }

        Ok(default_profile_name)
    }

    /// Build the origin URL for a newly created repository.
    ///
    /// With `embed_credentials` the token goes into the URL (the setting
    /// `embed_credentials_in_url`); otherwise the URL stays clean and push,
    /// pull and remote checks authenticate with the token directly.
    fn origin_url(username: &str, repo_name: &str, token: &str, embed_credentials: bool) -> String {
        if embed_credentials {
            format!("https://{token}@github.com/{username}/{repo_name}.git")
        } else {
            format!("https://github.com/{username}/{repo_name}.git")
        }
    }

    /// Integrate remote commits before the setup push.
    ///
    /// Uses rebase, like every other sync path. A brand-new repository has
    /// no branch on the remote yet, so the pull fails there — that failure
    /// is expected and the push may proceed to create the branch. Any other
    /// pull failure means the remote holds commits that cannot be
    /// integrated: fail the step instead of pushing over them.
    fn sync_remote_before_push(
        git_mgr: &GitManager,
        branch: &str,
        token: Option<&str>,
    ) -> Result<()> {
        match git_mgr.pull_with_rebase("origin", branch, token) {
            Ok(count) => {
                info!("Integrated {count} remote commit(s) before pushing");
                Ok(())
            }
            Err(e) => {
                // Only a remote without this branch makes a pull failure
                // expected: a brand-new repository.
                if git_mgr.remote_has_branch("origin", branch, token)? {
                    Err(anyhow::anyhow!(
                        "Failed to integrate remote changes before pushing: {e:#}\n\n\
                         The remote branch '{branch}' holds commits that conflict with \
                         or diverge from the local repository. Resolve them, or empty \
                         the remote branch, then run setup again."
                    ))
                } else {
                    info!(
                        "Remote has no '{branch}' branch yet (new repository); \
                         skipping the pull before pushing: {e}"
                    );
                    Ok(())
                }
            }
        }
    }

    /// Handle the `DiscoveringProfiles` step
    async fn handle_discovering_profiles(
        setup_data: GitHubSetupData,
        repo_path: &Path,
    ) -> Result<StepResult> {
        let repo_path_clone = repo_path.to_path_buf();

        // Run profile discovery in spawn_blocking
        let discovery_result =
            tokio::task::spawn_blocking(move || Self::discover_profiles_blocking(&repo_path_clone))
                .await?;

        match discovery_result {
            Ok((profiles, created_default)) => {
                // NOTE: `created_default` (the manifest had no profiles and a
                // default was created) must NOT flip `is_new_repo`: the flag
                // comes from the clone/create step. A reused repo with an
                // empty manifest is still an existing repo, and app.rs picks
                // the post-setup screen on `is_new_repo`.

                let username = setup_data
                    .username
                    .clone()
                    .unwrap_or_else(|| "user".to_string());

                let status_message = if profiles.is_empty() {
                    format!(
                        "Setup complete!\n\nRepository: {}/{}\nLocal path: {:?}\n\nNo profiles found. You can create one from the main menu.\n\nPreparing main menu...",
                        username, setup_data.repo_name, repo_path
                    )
                } else if created_default {
                    // The default profile was created by this setup run;
                    // claiming it was "found" would be wrong.
                    "Setup complete!\n\nCreated default profile in the repository.\n\nPreparing profile selection...".to_string()
                } else {
                    format!(
                        "Setup complete!\n\nFound {} profile(s) in the repository.\n\nPreparing profile selection...",
                        profiles.len()
                    )
                };

                Ok(StepResult::Continue {
                    next_step: GitHubSetupStep::Complete,
                    setup_data,
                    status_message,
                    delay_ms: Some(2000),
                })
            }
            Err(e) => Ok(StepResult::Failed {
                error_message: format!("Failed to discover profiles: {e}"),
                // The repo may have been cloned over an existing one; delete
                // only what this setup run created.
                cleanup_repo: setup_data.created_local_dir,
            }),
        }
    }

    /// Blocking profile discovery
    fn discover_profiles_blocking(repo_path: &Path) -> Result<(Vec<String>, bool)> {
        let mut manifest = ProfileManifest::load_or_backfill(repo_path)?;
        let mut created_default = false;

        // Backfill synced_files if empty
        for profile_info in &mut manifest.profiles {
            if profile_info.synced_files.is_empty() {
                let profile_dir = repo_path.join(&profile_info.name);
                if profile_dir.exists() && profile_dir.is_dir() {
                    profile_info.synced_files =
                        Self::list_files_in_profile_dir(&profile_dir).unwrap_or_default();
                }
            }
        }

        // Save backfilled manifest
        if let Err(e) = manifest.save(repo_path) {
            warn!("Failed to save manifest: {}", e);
        }

        // If no profiles found, create a default
        if manifest.profiles.is_empty() {
            info!("No profiles found in repository, creating default 'Personal' profile");
            let default_profile = crate::utils::profile_manifest::ProfileInfo {
                name: "Personal".to_string(),
                description: None,
                inherits: None,
                synced_files: Vec::new(),
                packages: Vec::new(),
            };
            manifest.profiles.push(default_profile);

            // Create the profile directory
            let profile_dir = repo_path.join("Personal");
            if let Err(e) = std::fs::create_dir_all(&profile_dir) {
                warn!("Failed to create profile directory: {}", e);
            }

            // Save the manifest
            if let Err(e) = manifest.save(repo_path) {
                warn!("Failed to save manifest with default profile: {}", e);
            }

            created_default = true;
        }

        let profiles: Vec<String> = manifest.profiles.iter().map(|p| p.name.clone()).collect();
        Ok((profiles, created_default))
    }

    /// List files in a profile directory
    fn list_files_in_profile_dir(profile_dir: &Path) -> Result<Vec<String>> {
        let mut entries = Vec::new();
        if profile_dir.is_dir() {
            for entry in std::fs::read_dir(profile_dir)? {
                let entry = entry?;
                let path = entry.path();
                // List both files and directories at the top level only
                if path.is_file() || path.is_symlink() || path.is_dir() {
                    // Get relative path from profile directory
                    if let Ok(relative) = path.strip_prefix(profile_dir) {
                        // Convert to string, handling the path properly
                        if let Some(relative_str) = relative.to_str() {
                            // Remove leading ./ if present
                            let clean_path =
                                relative_str.strip_prefix("./").unwrap_or(relative_str);
                            entries.push(clean_path.to_string());
                        }
                    }
                }
            }
        }
        Ok(entries)
    }

    /// Handle the Complete step
    async fn handle_complete(setup_data: GitHubSetupData, repo_path: &Path) -> Result<StepResult> {
        let repo_path_clone = repo_path.to_path_buf();

        // Load final profile list
        let profiles_result = tokio::task::spawn_blocking(move || {
            match ProfileManifest::load_or_backfill(&repo_path_clone) {
                Ok(manifest) => manifest
                    .profiles
                    .iter()
                    .map(|p| p.name.clone())
                    .collect::<Vec<_>>(),
                Err(_) => Vec::new(),
            }
        })
        .await?;

        let username = setup_data
            .username
            .clone()
            .unwrap_or_else(|| "user".to_string());
        let github_config = GitHubConfig {
            owner: username,
            repo: setup_data.repo_name.clone(),
            token: Some(setup_data.token.clone()),
        };

        Ok(StepResult::Complete {
            setup_data: setup_data.clone(),
            github_config,
            profiles: profiles_result,
            is_new_repo: setup_data.is_new_repo,
        })
    }

    /// Decide whether a failed setup should delete the local repo directory.
    ///
    /// The directory may only be deleted when this setup run created it
    /// (`created_local_dir`): a directory that existed before setup, or a
    /// repo the clone step reused over an existing one, may hold the user's
    /// work. Failed steps carry their own decision in
    /// [`StepResult::Failed`]; this helper covers the channel-error path in
    /// app.rs, where no step result arrived.
    pub fn should_cleanup_repo(
        setup_data: Option<&GitHubSetupData>,
        failed_step: GitHubSetupStep,
    ) -> bool {
        // Complete runs after the repository is fully set up and pushed:
        // there is nothing half-created to clean up.
        if matches!(failed_step, GitHubSetupStep::Complete) {
            return false;
        }
        setup_data.is_some_and(|d| d.created_local_dir)
    }

    /// Clean up a failed setup attempt
    ///
    /// This should be called when setup fails to ensure a clean state for retry.
    ///
    /// `cleanup_repo` is the effective decision of the failing step (or of
    /// [`should_cleanup_repo`]): it is `true` only when this setup run
    /// created the repo directory. Never test `.git` here — every repo has
    /// one, including repos that existed before setup.
    pub fn cleanup_failed_setup(config: &mut Config, config_path: &Path, cleanup_repo: bool) {
        info!("Cleaning up failed setup state");

        // Clean up repo directory if requested and it exists
        if cleanup_repo && config.repo_path.exists() {
            info!(
                "Removing repo directory created by the failed setup at {:?}",
                config.repo_path
            );
            if let Err(e) = std::fs::remove_dir_all(&config.repo_path) {
                warn!("Failed to clean up repo directory: {}", e);
            }
        }

        // Reset config to unconfigured state
        config.reset_to_unconfigured();

        // Save the reset config
        if let Err(e) = config.save(config_path) {
            warn!("Failed to save reset config: {}", e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_step_result_variants() {
        // Test that StepResult variants can be constructed
        let continue_result = StepResult::Continue {
            next_step: GitHubSetupStep::ValidatingToken,
            setup_data: GitHubSetupData {
                token: "test".to_string(),
                repo_name: "test-repo".to_string(),
                username: None,
                repo_exists: None,
                is_private: true,
                delay_until: None,
                is_new_repo: false,
                created_local_dir: false,
            },
            status_message: "Testing...".to_string(),
            delay_ms: Some(500),
        };

        match continue_result {
            StepResult::Continue { next_step, .. } => {
                assert_eq!(next_step, GitHubSetupStep::ValidatingToken);
            }
            _ => panic!("Expected Continue variant"),
        }
    }

    #[test]
    fn test_failed_result() {
        let failed_result = StepResult::Failed {
            error_message: "Test error".to_string(),
            cleanup_repo: true,
        };

        match failed_result {
            StepResult::Failed {
                error_message,
                cleanup_repo,
            } => {
                assert_eq!(error_message, "Test error");
                assert!(cleanup_repo);
            }
            _ => panic!("Expected Failed variant"),
        }
    }

    fn setup_data(created_local_dir: bool) -> GitHubSetupData {
        GitHubSetupData {
            token: "test".to_string(),
            repo_name: "test-repo".to_string(),
            username: None,
            repo_exists: None,
            is_private: true,
            delay_until: None,
            is_new_repo: false,
            created_local_dir,
        }
    }

    /// `cleanup_repo` is the effective decision made by the failing step (or
    /// by the recorded `created_local_dir` state): `false` must never delete,
    /// `true` must delete even a plain directory the setup half-created
    /// before `git init` ran (the old `.git` check could not delete those).
    #[test]
    fn test_cleanup_failed_setup_deletes_only_when_told_to() {
        let tmp = tempfile::TempDir::new().unwrap();
        let repo_path = tmp.path().join("storage");
        std::fs::create_dir_all(&repo_path).unwrap();
        std::fs::write(repo_path.join("half-created.txt"), "x").unwrap();
        let config_path = tmp.path().join("config.toml");

        // cleanup_repo = false: the directory must survive; it may hold the
        // user's work.
        let mut config = Config {
            repo_path: repo_path.clone(),
            ..Default::default()
        };
        StorageSetupService::cleanup_failed_setup(&mut config, &config_path, false);
        assert!(
            repo_path.exists(),
            "cleanup_repo=false must not delete the directory"
        );
        assert!(repo_path.join("half-created.txt").exists());

        // cleanup_repo = true: the setup created this directory, so removing
        // it restores a clean state for retry.
        let mut config = Config {
            repo_path: repo_path.clone(),
            ..Default::default()
        };
        StorageSetupService::cleanup_failed_setup(&mut config, &config_path, true);
        assert!(
            !repo_path.exists(),
            "cleanup_repo=true must remove the directory"
        );
    }

    /// The real data-loss scenario: setup reuses an existing repo, a later
    /// step fails, and cleanup must not delete the reused repo, its commit
    /// or its uncommitted work. This test fails when the discovery failure
    /// arm reports `cleanup_repo: true` for a repo setup did not create.
    #[tokio::test]
    async fn test_reused_repo_survives_failed_setup_cleanup() {
        let tmp = tempfile::TempDir::new().unwrap();
        let repo_path = tmp.path().join("storage");

        // A repo with one commit and one untracked file. Its origin is the
        // GitHub URL setup builds, so `clone_or_open` reuses it without
        // touching the network.
        std::fs::create_dir_all(&repo_path).unwrap();
        let mut mgr = GitManager::open_or_init(&repo_path).unwrap();
        std::fs::write(repo_path.join("tracked.txt"), "committed\n").unwrap();
        mgr.commit_all("initial commit").unwrap();
        std::fs::write(repo_path.join("untracked.txt"), "uncommitted work\n").unwrap();
        mgr.add_remote("origin", "https://github.com/user/test-repo.git")
            .unwrap();

        let mut data = setup_data(false);
        data.username = Some("user".to_string());

        // Cloning step: the repo is reused, so setup did not create the dir.
        let clone_result = StorageSetupService::handle_cloning_repo(data, &repo_path, false)
            .await
            .expect("the cloning step should succeed");
        let data = match clone_result {
            StepResult::Continue { setup_data, .. } => {
                assert!(
                    !setup_data.created_local_dir,
                    "a reused repo was not created by this setup run"
                );
                setup_data
            }
            other => panic!("expected Continue, got {other:?}"),
        };

        // Make discovery fail: an invalid manifest.
        std::fs::write(
            repo_path.join(".dotstate-profiles.toml"),
            "this is not valid toml [[[\n",
        )
        .unwrap();

        let discover_result = StorageSetupService::handle_discovering_profiles(data, &repo_path)
            .await
            .expect("the step must return a result");
        let cleanup_repo = match discover_result {
            StepResult::Failed { cleanup_repo, .. } => cleanup_repo,
            other => panic!("expected Failed, got {other:?}"),
        };
        assert!(
            !cleanup_repo,
            "cleanup must not delete a repo that setup reused"
        );

        // Cleanup with the failing step's flag: the repo, its commit and the
        // untracked file must all survive.
        let config_path = tmp.path().join("config.toml");
        let mut config = Config {
            repo_path: repo_path.clone(),
            ..Default::default()
        };
        StorageSetupService::cleanup_failed_setup(&mut config, &config_path, cleanup_repo);

        assert!(repo_path.join(".git").exists(), "the repo must survive");
        assert!(
            repo_path.join("untracked.txt").exists(),
            "the untracked file must survive"
        );
        // git_cmd fails the test if the commit is gone.
        let head = git_cmd(&repo_path, &["rev-parse", "HEAD"]);
        assert!(!head.is_empty(), "the commit must survive");
    }

    /// When discovery creates the default profile itself, the status
    /// message must report it as created, not "Found".
    #[test]
    fn test_discovering_profiles_reports_created_default() {
        let tmp = tempfile::TempDir::new().unwrap();
        // A manifest with no profiles triggers default creation.
        ProfileManifest::default().save(tmp.path()).unwrap();

        let mut data = setup_data(false);
        data.username = Some("user".to_string());

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let result = runtime
            .block_on(StorageSetupService::handle_discovering_profiles(
                data,
                tmp.path(),
            ))
            .expect("discovery should succeed");

        match result {
            StepResult::Continue { status_message, .. } => {
                assert!(
                    status_message.contains("Created default profile"),
                    "the message must report the created profile as created: {status_message}"
                );
                assert!(
                    !status_message.contains("Found"),
                    "the message must not claim the profile was found: {status_message}"
                );
                assert!(
                    tmp.path().join("Personal").is_dir(),
                    "the default profile directory must be created"
                );
            }
            other => panic!("expected Continue, got {other:?}"),
        }
    }

    /// Profile discovery must not flip `is_new_repo`: the flag comes from
    /// the clone/create step. A reused repo with an empty manifest gets the
    /// default profile created, but it is still not a new repository —
    /// otherwise app.rs sends it down the brand-new-repo flow.
    #[test]
    fn test_discovering_profiles_keeps_is_new_repo_false() {
        let tmp = tempfile::TempDir::new().unwrap();
        // A manifest with no profiles.
        ProfileManifest::default().save(tmp.path()).unwrap();

        let mut data = setup_data(false);
        data.is_new_repo = false; // e.g. a repo the clone step reused
        data.username = Some("user".to_string());

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let result = runtime
            .block_on(StorageSetupService::handle_discovering_profiles(
                data,
                tmp.path(),
            ))
            .expect("discovery should succeed");

        match result {
            StepResult::Continue { setup_data, .. } => assert!(
                !setup_data.is_new_repo,
                "profile discovery must not flip is_new_repo for a reused repo"
            ),
            other => panic!("expected Continue, got {other:?}"),
        }
    }

    /// The channel-error path in app.rs has no step result, so it decides
    /// from the recorded setup state: only a directory this setup run
    /// created may be deleted, and never after `Complete`.
    #[test]
    fn test_should_cleanup_repo_helper() {
        assert!(StorageSetupService::should_cleanup_repo(
            Some(&setup_data(true)),
            GitHubSetupStep::DiscoveringProfiles
        ));
        // A repo that existed before setup, or that the clone step reused,
        // must survive.
        assert!(!StorageSetupService::should_cleanup_repo(
            Some(&setup_data(false)),
            GitHubSetupStep::DiscoveringProfiles
        ));
        assert!(!StorageSetupService::should_cleanup_repo(
            None,
            GitHubSetupStep::InitializingRepo
        ));
        // Complete runs after the repository is fully set up and pushed.
        assert!(!StorageSetupService::should_cleanup_repo(
            Some(&setup_data(true)),
            GitHubSetupStep::Complete
        ));
    }

    /// Run a git command in `dir`; fail the test if it errors.
    fn git_cmd(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git should run");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// The origin URL of a newly created repository must follow the
    /// `embed_credentials_in_url` setting: with embedding the token goes
    /// into the URL; without it the URL stays clean and push/pull
    /// authenticate with the token directly.
    #[test]
    fn test_origin_url_respects_embed_flag() {
        let embedded = StorageSetupService::origin_url("user", "repo", "ghp_secret", true);
        assert_eq!(embedded, "https://ghp_secret@github.com/user/repo.git");

        let clean = StorageSetupService::origin_url("user", "repo", "ghp_secret", false);
        assert_eq!(clean, "https://github.com/user/repo.git");
        assert!(
            !clean.contains("ghp_secret"),
            "the clean URL must not contain the token"
        );
    }

    /// Creates an empty bare remote and returns its path.
    fn empty_bare_remote(base: &Path, name: &str) -> std::path::PathBuf {
        let remote = base.join(name);
        std::fs::create_dir_all(&remote).unwrap();
        git_cmd(&remote, &["init", "--bare", "-b", "main"]);
        remote
    }

    /// A brand-new repository: the remote has no branch yet, so the pull
    /// fails — that failure is expected and the step must proceed so the
    /// push can create the branch.
    #[test]
    fn test_sync_remote_before_push_empty_remote_proceeds() {
        let tmp = tempfile::TempDir::new().unwrap();
        let remote = empty_bare_remote(tmp.path(), "remote.git");

        let path = tmp.path().join("storage");
        let mgr = GitManager::open_or_init(&path).unwrap();
        std::fs::write(path.join("README.md"), "# init\n").unwrap();
        mgr.commit_all("Initial commit").unwrap();
        mgr.repo()
            .remote("origin", remote.to_str().unwrap())
            .unwrap();

        StorageSetupService::sync_remote_before_push(&mgr, "main", None)
            .expect("an empty remote must not fail the step");
    }

    /// A remote branch that cannot be integrated (unrelated histories here)
    /// must fail the step instead of being logged as "normal" and pushed
    /// over, and it must leave no rebase or merge state behind.
    #[test]
    fn test_sync_remote_before_push_incompatible_remote_fails() {
        let tmp = tempfile::TempDir::new().unwrap();
        let remote = empty_bare_remote(tmp.path(), "remote.git");

        // Seed the remote with an unrelated commit.
        let seed = tmp.path().join("seed");
        git_cmd(tmp.path(), &["clone", remote.to_str().unwrap(), "seed"]);
        git_cmd(&seed, &["config", "user.name", "Test"]);
        git_cmd(&seed, &["config", "user.email", "test@example.com"]);
        git_cmd(&seed, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        std::fs::write(seed.join("remote.txt"), "remote\n").unwrap();
        git_cmd(&seed, &["add", "."]);
        git_cmd(&seed, &["commit", "-m", "remote commit"]);
        git_cmd(&seed, &["push", "-u", "origin", "main"]);

        // Local repo with its own unrelated history.
        let path = tmp.path().join("storage");
        let mgr = GitManager::open_or_init(&path).unwrap();
        std::fs::write(path.join("README.md"), "# local\n").unwrap();
        mgr.commit_all("Initial commit").unwrap();
        mgr.repo()
            .remote("origin", remote.to_str().unwrap())
            .unwrap();

        let result = StorageSetupService::sync_remote_before_push(&mgr, "main", None);
        assert!(
            result.is_err(),
            "a remote that cannot be integrated must fail the step"
        );

        // No rebase or merge state may remain in the repo.
        assert!(
            mgr.repo().find_reference("MERGE_HEAD").is_err(),
            "no merge state may remain"
        );
        assert!(
            !path.join(".git/rebase-merge").exists() && !path.join(".git/rebase-apply").exists(),
            "no rebase state may remain"
        );
    }
}
