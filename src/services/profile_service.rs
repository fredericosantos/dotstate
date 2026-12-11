//! Profile service for profile management operations.
//!
//! This module provides a service layer for profile-related operations,
//! abstracting the details of the profile management from the UI layer.

use crate::utils::profile_manifest::{Package, ProfileInfo, ResolvedFile};
use crate::utils::symlink_manager::{OperationStatus, SymlinkManager};
use crate::utils::{sanitize_profile_name, validate_profile_name, ProfileManifest};
use anyhow::{Context, Result};
use std::path::Path;
use tracing::{error, info, warn};

/// Result of a profile switch operation.
#[derive(Debug)]
pub struct ProfileSwitchResult {
    /// Number of tracked symlinks really removed on switch: the old profile's
    /// links and the common links (a switch deactivates ALL tracked symlinks).
    /// Skipped operations are not counted.
    pub removed_count: usize,
    /// Number of symlinks really created for the new profile.
    pub created_count: usize,
    /// Number of symlink operations left untouched because the link was
    /// already in the right state (already gone, not ours, or already
    /// pointing correctly). Not counted as removed or created.
    pub skipped_count: usize,
    /// Packages that need to be checked for the new profile.
    pub packages: Vec<Package>,
}

/// Result of a profile activation operation.
#[derive(Debug)]
pub struct ProfileActivationResult {
    /// Number of symlinks successfully created.
    pub success_count: usize,
    /// Packages that need to be checked for the profile.
    pub packages: Vec<Package>,
}

/// Outcome of a profile rename.
#[derive(Debug)]
pub struct RenameOutcome {
    /// The sanitized new profile name.
    pub name: String,
    /// Set when the renamed profile's symlinks could not be updated. The
    /// rename itself is already persisted (folder and manifest), so this is
    /// a warning, not a failure: the caller must still update its config to
    /// the new name and tell the user to re-activate the profile.
    pub symlink_error: Option<String>,
}

/// Service for profile-related operations.
///
/// This service provides a clean interface for profile operations without
/// direct dependencies on UI state.
pub struct ProfileService;

impl ProfileService {
    /// Load the profile manifest from the repository.
    ///
    /// # Arguments
    ///
    /// * `repo_path` - Path to the repository.
    ///
    /// # Returns
    ///
    /// The profile manifest.
    pub fn load_manifest(repo_path: &Path) -> Result<ProfileManifest> {
        ProfileManifest::load_or_backfill(repo_path)
    }

    /// Save the profile manifest to the repository.
    ///
    /// # Arguments
    ///
    /// * `repo_path` - Path to the repository.
    /// * `manifest` - The manifest to save.
    pub fn save_manifest(repo_path: &Path, manifest: &ProfileManifest) -> Result<()> {
        manifest.save(repo_path)
    }

    /// Get all profiles from the manifest.
    ///
    /// # Arguments
    ///
    /// * `repo_path` - Path to the repository.
    ///
    /// # Returns
    ///
    /// List of profile info.
    pub fn get_profiles(repo_path: &Path) -> Result<Vec<ProfileInfo>> {
        Ok(Self::load_manifest(repo_path)?.profiles)
    }

    /// Get information about a specific profile.
    ///
    /// # Arguments
    ///
    /// * `repo_path` - Path to the repository.
    /// * `profile_name` - Name of the profile to get.
    ///
    /// # Returns
    ///
    /// Profile info if found.
    pub fn get_profile_info(repo_path: &Path, profile_name: &str) -> Result<Option<ProfileInfo>> {
        let manifest = Self::load_manifest(repo_path)?;
        Ok(manifest
            .profiles
            .into_iter()
            .find(|p| p.name == profile_name))
    }

    /// Create a new profile.
    ///
    /// # Arguments
    ///
    /// * `repo_path` - Path to the repository.
    /// * `name` - Name for the new profile.
    /// * `description` - Optional description.
    /// * `inherits` - Optional parent profile to inherit from.
    /// * `copy_from` - Optional name of the profile to copy files from.
    ///
    /// # Returns
    ///
    /// The sanitized name of the created profile.
    ///
    /// # Errors
    ///
    /// Returns an error if the name is invalid or already taken, if the copy
    /// source is not in the manifest, or if the inheritance link is invalid
    /// (missing parent, cycle, too deep). Nothing is created or persisted on
    /// those paths.
    pub fn create_profile(
        repo_path: &Path,
        name: &str,
        description: Option<String>,
        inherits: Option<String>,
        copy_from: Option<String>,
    ) -> Result<String> {
        // Validate and sanitize profile name
        let sanitized_name = sanitize_profile_name(name);
        if sanitized_name.is_empty() {
            return Err(anyhow::anyhow!("Profile name cannot be empty"));
        }

        // Get existing profile names from manifest
        let mut manifest = Self::load_manifest(repo_path)?;
        let existing_names: Vec<String> =
            manifest.profiles.iter().map(|p| p.name.clone()).collect();
        if let Err(e) = validate_profile_name(&sanitized_name, &existing_names) {
            return Err(anyhow::anyhow!("Invalid profile name: {e}"));
        }

        // Resolve the copy source by name before touching disk. Callers used to
        // pass an index, but the screen's list is in tree order while the manifest
        // keeps its own order, so an index could address the wrong profile.
        let copy_source = copy_from
            .as_ref()
            .map(|source_name| {
                manifest
                    .profiles
                    .iter()
                    .find(|p| p.name == *source_name)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("Profile '{source_name}' not found"))
            })
            .transpose()?;

        // Check if profile folder exists but is not in manifest
        let profile_path = repo_path.join(&sanitized_name);
        let folder_exists = profile_path.exists();
        let profile_in_manifest = existing_names.contains(&sanitized_name);

        if folder_exists && !profile_in_manifest {
            warn!(
                "Profile folder '{}' already exists but is not in manifest. Will use existing folder.",
                sanitized_name
            );
            // Copying into a pre-existing untracked folder would overwrite
            // files the user put there (fs::copy replaces without warning).
            // Refuse before touching anything if any copy destination exists.
            if let Some(source_profile) = &copy_source {
                for file in &source_profile.synced_files {
                    if profile_path.join(file).exists() {
                        return Err(anyhow::anyhow!(
                            "Cannot copy into profile '{sanitized_name}': the folder already \
                             exists and '{file}' is already there. Remove or rename the \
                             existing file first."
                        ));
                    }
                }
            }
        } else if folder_exists && profile_in_manifest {
            return Err(anyhow::anyhow!(
                "Profile '{sanitized_name}' already exists in manifest"
            ));
        }

        // Add the profile to the in-memory manifest and validate the inheritance
        // link before touching disk. A dangling parent must not leave the
        // created folder and copied files behind, nor persist a manifest that
        // other operations reject. Like `set_inherits`, this validates the whole
        // manifest, so a manifest that is already invalid blocks the create.
        manifest.add_profile_with_inherits(sanitized_name.clone(), description, inherits);
        manifest.validate_inheritance()?;

        // Create folder if it doesn't exist
        if !folder_exists {
            std::fs::create_dir_all(&profile_path).context("Failed to create profile directory")?;
        }

        // Copy files from source profile if specified
        let synced_files = if let Some(source_profile) = &copy_source {
            let source_profile_path = repo_path.join(&source_profile.name);

            // Copy all files from source profile
            for file in &source_profile.synced_files {
                let source_file = source_profile_path.join(file);
                let dest_file = profile_path.join(file);

                if source_file.exists() {
                    // Create parent directories
                    if let Some(parent) = dest_file.parent() {
                        std::fs::create_dir_all(parent)?;
                    }

                    // Copy file or directory
                    if source_file.is_dir() {
                        crate::file_manager::copy_dir_all(&source_file, &dest_file)?;
                    } else {
                        std::fs::copy(&source_file, &dest_file)?;
                    }
                }
            }

            source_profile.synced_files.clone()
        } else {
            Vec::new()
        };

        // Record the copied files for the profile (added to the manifest above)
        manifest.update_synced_files(&sanitized_name, synced_files)?;
        Self::save_manifest(repo_path, &manifest)?;

        info!("Created profile: {}", sanitized_name);
        Ok(sanitized_name)
    }

    /// Get list of common files from manifest
    pub fn get_common_files(repo_path: &Path) -> Result<Vec<String>> {
        let manifest = Self::load_manifest(repo_path)?;
        Ok(manifest.common.synced_files)
    }

    /// Switch to a different profile.
    ///
    /// # Arguments
    ///
    /// * `repo_path` - Path to the repository.
    /// * `old_profile_name` - Name of the current active profile.
    /// * `target_profile_name` - Name of the profile to switch to.
    /// * `backup_enabled` - Whether to enable backups during switch.
    ///
    /// # Returns
    ///
    /// Result of the switch operation.
    pub fn switch_profile(
        repo_path: &Path,
        old_profile_name: &str,
        target_profile_name: &str,
        backup_enabled: bool,
    ) -> Result<ProfileSwitchResult> {
        let manifest = Self::load_manifest(repo_path)?;

        // Verify target exists
        if !manifest
            .profiles
            .iter()
            .any(|p| p.name == target_profile_name)
        {
            return Err(anyhow::anyhow!("Profile '{target_profile_name}' not found"));
        }

        // Don't switch if already active
        if old_profile_name == target_profile_name {
            let packages = manifest.resolve_packages(target_profile_name)?;
            return Ok(ProfileSwitchResult {
                removed_count: 0,
                created_count: 0,
                skipped_count: 0,
                packages,
            });
        }

        // Resolve file list for the target profile
        let resolved_files = manifest.resolve_files(target_profile_name)?;
        let resolved_packages = manifest.resolve_packages(target_profile_name)?;

        // Use SymlinkManager: deactivate old, activate new with resolved files
        let mut symlink_mgr =
            SymlinkManager::new_with_backup(repo_path.to_path_buf(), backup_enabled)?;

        // Refuse up front if the new links cannot all be created: once the old
        // links are removed there is no clean way back.
        let obstacles = symlink_mgr.find_activation_obstacles(&resolved_files);
        if !obstacles.is_empty() {
            let list = crate::utils::symlink_manager::format_obstacles(&obstacles);
            return Err(anyhow::anyhow!(
                "Cannot switch to '{target_profile_name}': {} path(s) would block the new links. \
                 Nothing was changed. Remove or fix these, then retry:\n{list}",
                obstacles.len()
            ));
        }

        // Step 1: Deactivate old profile (removes ALL tracked symlinks)
        let removed = match symlink_mgr.deactivate_profile_with_restore(old_profile_name, false) {
            Ok(ops) => ops,
            Err(e) => {
                error!("Failed to deactivate profile '{}': {}", old_profile_name, e);
                return Err(anyhow::anyhow!("Failed to deactivate old profile: {e}"));
            }
        };

        // Step 2: Activate new profile with resolved files (includes inherited + common)
        let created = match symlink_mgr.activate_resolved(target_profile_name, &resolved_files) {
            Ok(ops) => {
                // Individual links can still fail even when the call itself
                // succeeded (missing source, link guard). Do not count them
                // as created or announce a half-switched home as a success.
                let failures: Vec<String> = ops
                    .iter()
                    .filter_map(|op| match &op.status {
                        OperationStatus::Failed(msg) => {
                            Some(format!("{}: {msg}", op.target.display()))
                        }
                        _ => None,
                    })
                    .collect();
                if failures.is_empty() {
                    ops
                } else {
                    let cause = anyhow::anyhow!(
                        "{} link(s) failed to create: {}",
                        failures.len(),
                        failures.join("; ")
                    );
                    return Err(Self::rollback_failed_switch(
                        &manifest,
                        &mut symlink_mgr,
                        old_profile_name,
                        target_profile_name,
                        cause,
                    ));
                }
            }
            Err(e) => {
                return Err(Self::rollback_failed_switch(
                    &manifest,
                    &mut symlink_mgr,
                    old_profile_name,
                    target_profile_name,
                    e,
                ));
            }
        };

        info!(
            "Switched from '{}' to '{}'",
            old_profile_name, target_profile_name
        );

        // Count only real changes: Skipped operations (link already gone, not
        // ours, or already pointing correctly) changed nothing and must not
        // inflate the removed/created totals.
        let removed_count = removed
            .iter()
            .filter(|op| matches!(op.status, OperationStatus::Success))
            .count();
        let created_count = created
            .iter()
            .filter(|op| matches!(op.status, OperationStatus::Success))
            .count();
        let skipped_count = removed
            .iter()
            .chain(created.iter())
            .filter(|op| matches!(op.status, OperationStatus::Skipped(_)))
            .count();

        info!(
            "Removed {removed_count} symlinks, created {created_count} symlinks ({skipped_count} skipped)"
        );

        Ok(ProfileSwitchResult {
            removed_count,
            created_count,
            skipped_count,
            packages: resolved_packages,
        })
    }

    /// Roll a failed switch back to the old profile and build the error that
    /// reports what went wrong.
    fn rollback_failed_switch(
        manifest: &ProfileManifest,
        symlink_mgr: &mut SymlinkManager,
        old_profile_name: &str,
        target_profile_name: &str,
        cause: anyhow::Error,
    ) -> anyhow::Error {
        error!(
            "Failed to activate profile '{}': {}",
            target_profile_name, cause
        );
        // Attempt rollback: resolve old profile files lazily (only needed on failure)
        warn!("Attempting rollback to profile '{}'", old_profile_name);
        let rollback_result = manifest
            .resolve_files(old_profile_name)
            .and_then(|old_files| symlink_mgr.activate_resolved(old_profile_name, &old_files));

        if let Err(rollback_err) = rollback_result {
            error!(
                "Rollback also failed for profile '{}': {}",
                old_profile_name, rollback_err
            );
            return anyhow::anyhow!(
                "Failed to activate new profile '{target_profile_name}': {cause}. \
                 Rollback to '{old_profile_name}' also failed: {rollback_err}. \
                 Run 'dotstate activate' to restore symlinks."
            );
        }

        warn!(
            "Rollback succeeded — old profile '{}' restored",
            old_profile_name
        );
        anyhow::anyhow!(
            "Failed to activate profile '{target_profile_name}': {cause}. \
             Rolled back to '{old_profile_name}'."
        )
    }

    /// Rename a profile.
    ///
    /// # Arguments
    ///
    /// * `repo_path` - Path to the repository.
    /// * `old_name` - Current name of the profile.
    /// * `new_name` - New name for the profile.
    /// * `backup_enabled` - Whether to enable backups during rename.
    ///
    /// # Returns
    ///
    /// The rename outcome: the sanitized new name, plus a warning if the
    /// renamed profile's symlinks could not be updated. A symlink failure does
    /// not fail the rename: the folder and manifest are already persisted at
    /// that point, and rolling back would destroy the rename. Callers must
    /// update their config to the new name even when the warning is set.
    pub fn rename_profile(
        repo_path: &Path,
        old_name: &str,
        new_name: &str,
        backup_enabled: bool,
    ) -> Result<RenameOutcome> {
        // Validate new name
        let sanitized_name = sanitize_profile_name(new_name);
        if sanitized_name.is_empty() {
            return Err(anyhow::anyhow!("Profile name cannot be empty"));
        }

        // Get existing profile names from manifest
        let mut manifest = Self::load_manifest(repo_path)?;
        let existing_names: Vec<String> = manifest
            .profiles
            .iter()
            .filter(|p| p.name != old_name)
            .map(|p| p.name.clone())
            .collect();
        if let Err(e) = validate_profile_name(&sanitized_name, &existing_names) {
            return Err(anyhow::anyhow!("Invalid profile name: {e}"));
        }

        // Check if profile exists in manifest
        if !manifest.has_profile(old_name) {
            return Err(anyhow::anyhow!("Profile '{old_name}' not found"));
        }

        // Rename profile folder in repo
        let old_path = repo_path.join(old_name);
        let new_path = repo_path.join(&sanitized_name);

        if old_path.exists() {
            std::fs::rename(&old_path, &new_path).context("Failed to rename profile directory")?;
        }

        // Update profile manifest (name + any inherits references)
        manifest.rename_profile(old_name, &sanitized_name)?;
        Self::save_manifest(repo_path, &manifest)?;

        // Update symlinks whenever tracking holds links from this profile's
        // folder: an inactive profile can still own live links (the active
        // profile may inherit files from it). The manager update is a no-op
        // when there are no such entries. The folder and manifest are
        // already renamed and saved at this point, so a failure here cannot
        // be rolled back without destroying the rename — and returning Err
        // would leave the caller's config pointing at the old name, which no
        // longer exists. Report the failure as a warning instead.
        let mut symlink_error = None;
        let result = SymlinkManager::new_with_backup(repo_path.to_path_buf(), backup_enabled)
            .and_then(|mut symlink_mgr| symlink_mgr.rename_profile(old_name, &sanitized_name));
        match result {
            Ok(ops) => {
                // The remove step of a rename always reports Failed: the
                // old source folder is already renamed, so there is nothing
                // to restore from, even when the rename works. Only the
                // creations matter: a Failed op whose source is under the
                // new folder means a link could not be re-created.
                let new_folder = repo_path.join(&sanitized_name);
                let failed: Vec<_> = ops
                    .iter()
                    .filter(|op| {
                        matches!(op.status, OperationStatus::Failed(_))
                            && op.source.starts_with(&new_folder)
                    })
                    .collect();
                if !failed.is_empty() {
                    error!(
                        "Failed to re-create {} symlink(s) after renaming the profile",
                        failed.len()
                    );
                    symlink_error = Some(format!(
                        "{} symlink(s) could not be re-created: {}",
                        failed.len(),
                        failed
                            .iter()
                            .map(|op| op.target.display().to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                let success_count = ops
                    .iter()
                    .filter(|op| op.status == OperationStatus::Success)
                    .count();
                info!("Updated {} symlinks for renamed profile", success_count);
            }
            Err(e) => {
                error!("Failed to update symlinks after rename: {}", e);
                symlink_error = Some(format!("{e:#}"));
            }
        }

        info!(
            "Renamed profile from '{}' to '{}'",
            old_name, sanitized_name
        );
        Ok(RenameOutcome {
            name: sanitized_name,
            symlink_error,
        })
    }

    /// Delete a profile.
    ///
    /// # Arguments
    ///
    /// * `repo_path` - Path to the repository.
    /// * `profile_name` - Name of the profile to delete.
    /// * `active_profile_name` - Name of the currently active profile.
    ///
    /// # Errors
    ///
    /// Returns an error if the profile is active, not in the manifest, or is
    /// inherited by another profile. Nothing is changed on those paths.
    pub fn delete_profile(
        repo_path: &Path,
        profile_name: &str,
        active_profile_name: &str,
    ) -> Result<()> {
        // Cannot delete active profile
        if active_profile_name == profile_name {
            return Err(anyhow::anyhow!(
                "Cannot delete active profile '{profile_name}'. Please switch to another profile first."
            ));
        }

        // Load the manifest once and validate before touching disk: removing the
        // folder first would destroy files even when the delete is then rejected
        // (an untracked folder with the profile's name is a supported state).
        let mut manifest = Self::load_manifest(repo_path)?;
        if !manifest.has_profile(profile_name) {
            return Err(anyhow::anyhow!("Profile '{profile_name}' not found"));
        }

        // Check if other profiles inherit from this one
        let inheriting = manifest.get_inheriting_profiles(profile_name);
        if !inheriting.is_empty() {
            let names = inheriting.join(", ");
            return Err(anyhow::anyhow!(
                "Cannot delete profile '{profile_name}' because it is inherited by: {names}. \
                 Remove the inheritance first."
            ));
        }

        // Manifest first: remove the entry and save before deleting anything. If
        // the folder removal below fails, the profile is gone from the manifest
        // but its folder stays as a harmless orphan; the reverse order would
        // leave the manifest referencing deleted files, or destroy files on a
        // manifest error.
        manifest.remove_profile(profile_name);
        Self::save_manifest(repo_path, &manifest)?;

        // Remove profile folder from repo
        let profile_path = repo_path.join(profile_name);
        if profile_path.exists() {
            std::fs::remove_dir_all(&profile_path).context("Failed to remove profile directory")?;
        }

        info!("Deleted profile: {}", profile_name);
        Ok(())
    }

    /// Activate a profile after setup (creates symlinks).
    ///
    /// Resolves the full inheritance chain and common files, then creates
    /// symlinks for all resolved files. Files from child profiles override
    /// parent profiles, and profile files override common files.
    ///
    /// # Arguments
    ///
    /// * `repo_path` - Path to the repository.
    /// * `profile_name` - Name of the profile to activate.
    /// * `backup_enabled` - Whether to enable backups during activation.
    ///
    /// # Returns
    ///
    /// Result of the activation.
    pub fn activate_profile(
        repo_path: &Path,
        profile_name: &str,
        backup_enabled: bool,
    ) -> Result<ProfileActivationResult> {
        info!("Activating profile '{}' after setup", profile_name);

        let manifest = Self::load_manifest(repo_path)?;

        // Resolve the full file list (inheritance chain + common, with overrides)
        let resolved_files = manifest.resolve_files(profile_name)?;
        let resolved_packages = manifest.resolve_packages(profile_name)?;

        if resolved_files.is_empty() {
            info!(
                "Profile '{}' has no files to sync (including inherited/common)",
                profile_name
            );
            return Ok(ProfileActivationResult {
                success_count: 0,
                packages: resolved_packages,
            });
        }

        // Create SymlinkManager with backup enabled
        let mut symlink_mgr =
            SymlinkManager::new_with_backup(repo_path.to_path_buf(), backup_enabled)?;

        // Activate using resolved files (handles multi-source directories)
        let activation_result = match symlink_mgr.activate_resolved(profile_name, &resolved_files) {
            Ok(operations) => {
                let success_count = operations
                    .iter()
                    .filter(|op| matches!(op.status, OperationStatus::Success))
                    .count();
                info!(
                    "Activated profile '{}' with {} files (including inherited/common)",
                    profile_name, success_count
                );

                Ok(ProfileActivationResult {
                    success_count,
                    packages: resolved_packages,
                })
            }
            Err(e) => {
                error!("Failed to activate profile '{}': {}", profile_name, e);
                Err(anyhow::anyhow!("Failed to activate profile: {e}"))
            }
        }?;

        Ok(activation_result)
    }

    /// Ensure all files in the active profile have their symlinks created.
    ///
    /// This is an efficient reconciliation method that only creates missing symlinks.
    /// Perfect for after pulling changes from remote where new files were added but
    /// their symlinks don't exist locally yet.
    ///
    /// Resolves the full inheritance chain and common files, respecting overrides,
    /// then ensures symlinks exist for all resolved files.
    ///
    /// Unlike `activate_profile`, this does NOT remove any existing symlinks - it only
    /// adds missing ones.
    ///
    /// # Arguments
    ///
    /// * `repo_path` - Path to the repository.
    /// * `profile_name` - Name of the profile to ensure symlinks for.
    /// * `backup_enabled` - Whether to enable backups during symlink creation.
    ///
    /// # Returns
    ///
    /// A tuple of (`created_count`, `skipped_count`, errors)
    pub fn ensure_profile_symlinks(
        repo_path: &Path,
        profile_name: &str,
        backup_enabled: bool,
    ) -> Result<(usize, usize, Vec<String>)> {
        info!("Ensuring symlinks for profile '{}'", profile_name);

        let manifest = Self::load_manifest(repo_path)?;

        // Resolve the full file list (inheritance + common with overrides)
        let resolved_files = manifest.resolve_files(profile_name)?;

        if resolved_files.is_empty() {
            info!(
                "Profile '{}' has no files to sync (including inherited/common)",
                profile_name
            );
            return Ok((0, 0, Vec::new()));
        }

        // Use SymlinkManager to ensure resolved symlinks
        let mut symlink_mgr =
            SymlinkManager::new_with_backup(repo_path.to_path_buf(), backup_enabled)?;

        symlink_mgr.ensure_resolved_symlinks(profile_name, &resolved_files)
    }

    /// Ensure all common files have their symlinks created.
    ///
    /// This is an efficient "reconciliation" method that only creates
    /// symlinks for files that don't already have them. Useful after
    /// pulling from remote when new common files may have been added.
    ///
    /// **Note:** When a profile with inheritance is active, common files that
    /// are overridden by the profile chain are skipped (the profile's version
    /// is authoritative). Use `ensure_profile_symlinks` to handle the full
    /// resolved set.
    ///
    /// # Arguments
    ///
    /// * `repo_path` - Path to the repository.
    /// * `backup_enabled` - Whether to enable backups during symlink creation.
    ///
    /// # Returns
    ///
    /// A tuple of (`created_count`, `skipped_count`, errors)
    pub fn ensure_common_symlinks(
        repo_path: &Path,
        backup_enabled: bool,
    ) -> Result<(usize, usize, Vec<String>)> {
        info!("Ensuring symlinks for common files");

        // Get the list of common files from the manifest
        let manifest = ProfileManifest::load_or_backfill(repo_path)?;
        let common_files = manifest.get_common_files();

        if common_files.is_empty() {
            info!("No common files to sync");
            return Ok((0, 0, Vec::new()));
        }

        let mut symlink_mgr =
            SymlinkManager::new_with_backup(repo_path.to_path_buf(), backup_enabled)?;

        // Skip common files a profile in the active chain overrides: linking
        // them would point the target back at `common`.
        let common_files_vec: Vec<String> = match symlink_mgr.get_active_profile() {
            Some(active) => manifest
                .resolve_files(active)?
                .into_iter()
                .filter(|f| f.source_profile == "common")
                .map(|f| f.relative_path)
                .collect(),
            None => common_files.to_vec(),
        };

        symlink_mgr.ensure_common_symlinks(&common_files_vec)
    }

    /// Resolve the full list of files for a profile, including inherited
    /// and common files with proper override semantics.
    ///
    /// This is useful for UI/CLI that need to display what files would be
    /// active for a given profile.
    pub fn resolve_files(repo_path: &Path, profile_name: &str) -> Result<Vec<ResolvedFile>> {
        let manifest = Self::load_manifest(repo_path)?;
        manifest.resolve_files(profile_name)
    }

    /// Resolve the full list of packages for a profile, including inherited packages.
    pub fn resolve_packages(repo_path: &Path, profile_name: &str) -> Result<Vec<Package>> {
        let manifest = Self::load_manifest(repo_path)?;
        manifest.resolve_packages(profile_name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::symlink_manager::{SymlinkTracking, TrackedSymlink};
    use std::path::PathBuf;
    use tempfile::TempDir;

    #[test]
    fn test_sanitize_empty_name() {
        let result = ProfileService::create_profile(&PathBuf::from("/tmp"), "", None, None, None);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("cannot be empty"));
    }

    #[test]
    fn test_delete_active_profile_fails() {
        let result = ProfileService::delete_profile(&PathBuf::from("/tmp"), "active", "active");
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("Cannot delete active profile"));
    }

    #[test]
    fn test_delete_profile_not_in_manifest_keeps_folder() {
        let temp_dir = TempDir::new().unwrap();
        let repo = temp_dir.path();

        // A manifest without "ghost", plus an untracked folder holding user files.
        let mut manifest = ProfileManifest::default();
        manifest.add_profile("main".to_string(), None);
        manifest.save(repo).unwrap();
        std::fs::create_dir_all(repo.join("ghost")).unwrap();
        std::fs::write(repo.join("ghost").join(".keep"), "user data").unwrap();

        let result = ProfileService::delete_profile(repo, "ghost", "main");
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("not found"));
        assert!(
            repo.join("ghost").join(".keep").exists(),
            "a rejected delete must not destroy the folder"
        );
    }

    #[test]
    fn test_delete_profile_removes_folder_and_manifest_entry() {
        let temp_dir = TempDir::new().unwrap();
        let repo = temp_dir.path();

        let mut manifest = ProfileManifest::default();
        manifest.add_profile("main".to_string(), None);
        manifest.add_profile("work".to_string(), None);
        manifest.save(repo).unwrap();
        std::fs::create_dir_all(repo.join("work")).unwrap();
        std::fs::write(repo.join("work").join(".work-file"), "data").unwrap();

        ProfileService::delete_profile(repo, "work", "main").unwrap();

        assert!(!repo.join("work").exists(), "folder must be removed");
        let manifest = ProfileManifest::load_or_backfill(repo).unwrap();
        assert!(!manifest.has_profile("work"));
        assert!(manifest.has_profile("main"));
    }

    /// A repo whose `src` profile has one recorded synced file on disk.
    fn repo_with_source_profile() -> TempDir {
        let temp_dir = TempDir::new().unwrap();
        let repo = temp_dir.path();
        let mut manifest = ProfileManifest::default();
        manifest.add_profile("src".to_string(), None);
        manifest.save(repo).unwrap();
        std::fs::create_dir_all(repo.join("src").join(".config")).unwrap();
        std::fs::write(repo.join("src").join(".config").join("file"), "content").unwrap();
        let mut manifest = ProfileManifest::load_or_backfill(repo).unwrap();
        manifest
            .update_synced_files("src", vec![".config/file".to_string()])
            .unwrap();
        manifest.save(repo).unwrap();
        temp_dir
    }

    #[test]
    fn test_create_profile_copy_from_copies_source_files_by_name() {
        let dir = repo_with_source_profile();
        let repo = dir.path();

        // The source is addressed by name, not by an index into some other order.
        let created =
            ProfileService::create_profile(repo, "dst", None, None, Some("src".to_string()))
                .unwrap();
        assert_eq!(created, "dst");
        assert_eq!(
            std::fs::read_to_string(repo.join("dst").join(".config").join("file")).unwrap(),
            "content"
        );

        let manifest = ProfileManifest::load_or_backfill(repo).unwrap();
        let dst = manifest.profiles.iter().find(|p| p.name == "dst").unwrap();
        assert_eq!(dst.synced_files, vec![".config/file".to_string()]);
    }

    #[test]
    fn test_create_profile_copy_from_unknown_profile_fails() {
        let dir = repo_with_source_profile();
        let repo = dir.path();

        let result =
            ProfileService::create_profile(repo, "dst", None, None, Some("ghost".to_string()));
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("ghost"));
        assert!(
            !repo.join("dst").exists(),
            "a rejected create must not leave a folder behind"
        );
        let manifest = ProfileManifest::load_or_backfill(repo).unwrap();
        assert!(!manifest.has_profile("dst"));
    }

    #[test]
    fn test_create_profile_unknown_parent_leaves_nothing_behind() {
        let temp_dir = TempDir::new().unwrap();
        let repo = temp_dir.path();
        let mut manifest = ProfileManifest::default();
        manifest.add_profile("main".to_string(), None);
        manifest.save(repo).unwrap();

        let result =
            ProfileService::create_profile(repo, "child", None, Some("ghost".to_string()), None);
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("inherits from 'ghost', which does not exist"));
        assert!(
            !repo.join("child").exists(),
            "a rejected create must not leave a folder behind"
        );
        let manifest = ProfileManifest::load_or_backfill(repo).unwrap();
        assert!(
            !manifest.has_profile("child"),
            "a rejected create must not persist the profile"
        );
    }

    #[test]
    fn test_create_profile_with_valid_parent_succeeds() {
        let temp_dir = TempDir::new().unwrap();
        let repo = temp_dir.path();
        let mut manifest = ProfileManifest::default();
        manifest.add_profile("parent".to_string(), None);
        manifest.save(repo).unwrap();

        let created =
            ProfileService::create_profile(repo, "child", None, Some("parent".to_string()), None)
                .unwrap();
        assert_eq!(created, "child");
        let manifest = ProfileManifest::load_or_backfill(repo).unwrap();
        let child = manifest
            .profiles
            .iter()
            .find(|p| p.name == "child")
            .unwrap();
        assert_eq!(child.inherits.as_deref(), Some("parent"));
    }

    #[test]
    fn test_create_profile_copy_from_never_overwrites_existing_files() {
        let dir = repo_with_source_profile();
        let repo = dir.path();

        // The destination folder pre-exists, untracked, holding user data at
        // the exact path the copy would write.
        std::fs::create_dir_all(repo.join("dst").join(".config")).unwrap();
        std::fs::write(repo.join("dst").join(".config").join("file"), "user data").unwrap();

        let result =
            ProfileService::create_profile(repo, "dst", None, None, Some("src".to_string()));
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("dst"));
        assert_eq!(
            std::fs::read_to_string(repo.join("dst").join(".config").join("file")).unwrap(),
            "user data",
            "the existing file must survive a rejected copy"
        );
        let manifest = ProfileManifest::load_or_backfill(repo).unwrap();
        assert!(!manifest.has_profile("dst"));
    }

    #[test]
    fn test_create_profile_copy_from_preexisting_folder_without_clash_copies() {
        let dir = repo_with_source_profile();
        let repo = dir.path();

        // Pre-existing untracked folder with an unrelated file: the copy
        // destination does not clash, so the create proceeds.
        std::fs::create_dir_all(repo.join("dst")).unwrap();
        std::fs::write(repo.join("dst").join("other.txt"), "keep me").unwrap();

        ProfileService::create_profile(repo, "dst", None, None, Some("src".to_string())).unwrap();

        assert_eq!(
            std::fs::read_to_string(repo.join("dst").join(".config").join("file")).unwrap(),
            "content"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("dst").join("other.txt")).unwrap(),
            "keep me"
        );
    }

    /// Points `DOTSTATE_TEST_HOME` / `DOTSTATE_TEST_CONFIG_DIR` at a temp tree
    /// and restores them on drop. The caller must hold
    /// [`crate::services::test_env_lock`] while it is alive.
    struct TestEnv {
        root: TempDir,
        old_home: Option<String>,
        old_config: Option<String>,
    }

    impl TestEnv {
        fn set() -> Self {
            let root = TempDir::new().unwrap();
            let home = root.path().join("home");
            let config = root.path().join("config");
            let repo = root.path().join("repo");
            std::fs::create_dir_all(&home).unwrap();
            std::fs::create_dir_all(&config).unwrap();
            std::fs::create_dir_all(&repo).unwrap();

            let old_home = std::env::var("DOTSTATE_TEST_HOME").ok();
            let old_config = std::env::var("DOTSTATE_TEST_CONFIG_DIR").ok();
            std::env::set_var("DOTSTATE_TEST_HOME", &home);
            std::env::set_var("DOTSTATE_TEST_CONFIG_DIR", &config);

            Self {
                root,
                old_home,
                old_config,
            }
        }

        fn home(&self) -> PathBuf {
            self.root.path().join("home")
        }

        fn config(&self) -> PathBuf {
            self.root.path().join("config")
        }

        fn repo(&self) -> PathBuf {
            self.root.path().join("repo")
        }

        fn write_tracking(&self, tracking: &SymlinkTracking) {
            std::fs::write(
                self.config().join("symlinks.json"),
                serde_json::to_string(tracking).unwrap(),
            )
            .unwrap();
        }
    }

    impl Drop for TestEnv {
        fn drop(&mut self) {
            match &self.old_home {
                Some(v) => std::env::set_var("DOTSTATE_TEST_HOME", v),
                None => std::env::remove_var("DOTSTATE_TEST_HOME"),
            }
            match &self.old_config {
                Some(v) => std::env::set_var("DOTSTATE_TEST_CONFIG_DIR", v),
                None => std::env::remove_var("DOTSTATE_TEST_CONFIG_DIR"),
            }
        }
    }

    fn tracked_link(repo: &Path, relative: &str, target: PathBuf) -> SymlinkTracking {
        SymlinkTracking {
            version: 1,
            active_profile: "work".to_string(),
            symlinks: vec![TrackedSymlink {
                target,
                source: repo.join("work").join(relative),
                created_at: chrono::Utc::now(),
                backup: None,
            }],
        }
    }

    #[test]
    fn test_rename_active_profile_warns_when_symlink_update_fails() {
        let _lock = crate::services::test_env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let env = TestEnv::set();
        let repo = env.repo();

        let mut manifest = ProfileManifest::default();
        manifest.add_profile("work".to_string(), None);
        manifest.save(&repo).unwrap();
        std::fs::create_dir_all(repo.join("work").join(".config")).unwrap();
        std::fs::write(repo.join("work").join(".config").join("file"), "data").unwrap();

        // The tracked link's target sits under a path whose parent is a regular
        // file, so recreating the symlink after the rename fails (ENOTDIR).
        std::fs::write(env.home().join("blocked"), "not a directory").unwrap();
        env.write_tracking(&tracked_link(
            &repo,
            ".config/file",
            env.home().join("blocked").join("file"),
        ));

        let outcome = ProfileService::rename_profile(&repo, "work", "renamed", false).unwrap();

        // The rename is already persisted, so it must not be reported as a
        // failure — the caller would keep its config on the old name. The
        // symlink failure comes back as a warning instead.
        assert!(
            outcome.symlink_error.is_some(),
            "a failed symlink update must be reported as a warning"
        );
        let manifest = ProfileManifest::load_or_backfill(&repo).unwrap();
        assert!(manifest.has_profile("renamed"));
        assert!(!manifest.has_profile("work"));
    }

    #[test]
    fn test_rename_active_profile_updates_tracked_symlinks() {
        let _lock = crate::services::test_env_lock()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let env = TestEnv::set();
        let repo = env.repo();

        let mut manifest = ProfileManifest::default();
        manifest.add_profile("work".to_string(), None);
        manifest.save(&repo).unwrap();
        std::fs::create_dir_all(repo.join("work").join(".config")).unwrap();
        std::fs::write(repo.join("work").join(".config").join("file"), "data").unwrap();

        let target = env.home().join(".config").join("file");
        env.write_tracking(&tracked_link(&repo, ".config/file", target.clone()));

        let outcome = ProfileService::rename_profile(&repo, "work", "renamed", false).unwrap();
        assert_eq!(outcome.name, "renamed");
        assert!(outcome.symlink_error.is_none());

        // The link points at the renamed folder; tracking and active profile follow.
        assert_eq!(
            std::fs::read_link(&target).unwrap(),
            repo.join("renamed").join(".config").join("file")
        );
        let saved: SymlinkTracking = serde_json::from_str(
            &std::fs::read_to_string(env.config().join("symlinks.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(saved.active_profile, "renamed");
        assert_eq!(
            saved.symlinks[0].source,
            repo.join("renamed").join(".config").join("file")
        );
    }

    // ---- area-3 F5: create_profile validates the inherits target ----
    // Kept alongside the #16 create_profile tests: they passed unchanged
    // against #16's implementation during the merge resolution. The
    // self-parent case is covered by #16's cycle check ("appears twice in
    // chain"), not by a dedicated test here.

    #[test]
    fn test_create_profile_rejects_dangling_parent() {
        let temp_dir = TempDir::new().unwrap();
        let repo = temp_dir.path();

        let result =
            ProfileService::create_profile(repo, "child", None, Some("ghost".to_string()), None);
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("ghost"), "{msg}");
        // Refused before touching the filesystem.
        assert!(!repo.join("child").exists());
        assert!(!ProfileManifest::manifest_path(repo).exists());
    }

    #[test]
    fn test_create_profile_with_valid_parent_works() {
        let temp_dir = TempDir::new().unwrap();
        let repo = temp_dir.path();

        ProfileService::create_profile(repo, "base", None, None, None).unwrap();
        ProfileService::create_profile(repo, "child", None, Some("base".to_string()), None)
            .unwrap();

        let manifest = ProfileManifest::load(repo).unwrap();
        let child = manifest
            .profiles
            .iter()
            .find(|p| p.name == "child")
            .unwrap();
        assert_eq!(child.inherits.as_deref(), Some("base"));
        manifest.validate_inheritance().unwrap();
    }
}
