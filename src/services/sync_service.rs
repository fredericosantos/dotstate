//! Sync service for file synchronization operations.
//!
//! This module provides a service layer for file sync operations,
//! abstracting the details of file copying, symlink creation, and
//! manifest management from the UI layer.

use crate::config::Config;
use crate::file_manager::{copy_dir_all, Dotfile, FileManager};
use crate::utils::{get_home_dir, sync_validation, ProfileManifest, SymlinkManager};
use anyhow::{Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use tracing::{debug, info, warn};

/// Result of a sync validation.
#[derive(Debug)]
pub struct SyncValidationResult {
    /// Whether the operation is safe to perform.
    pub is_safe: bool,
    /// Error message if not safe.
    pub error_message: Option<String>,
}

/// Result of adding a file to sync.
#[derive(Debug)]
pub enum AddFileResult {
    /// File was successfully synced.
    Success,
    /// File was already synced, no action taken.
    AlreadySynced,
    /// Validation failed with the given error message.
    ValidationFailed(String),
}

/// Result of removing a file from sync.
#[derive(Debug)]
pub enum RemoveFileResult {
    /// File was removed; carries what happened to the home path, so the UI
    /// can keep the entry's sync state right when the removal fell back to
    /// another layer instead of untracking it.
    Success(HomeChange),
    /// File was not synced, no action taken.
    NotSynced,
}

/// What a layer change did to the home path, for the active profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HomeChange {
    /// The home path was not touched: the changed layer is not in the active
    /// chain, or a more specific layer still wins.
    Unchanged,
    /// The home path now links to this layer's copy.
    Linked(String),
    /// The file left the active chain; its content is back as a regular file.
    Restored,
}

/// A profile's own copy of a file that would otherwise inherit it after a move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiblingCopy {
    pub profile: String,
    /// Same content as the file being moved.
    pub same_content: bool,
}

fn layer_label(layer: &str) -> String {
    if layer == "common" {
        "common".to_string()
    } else {
        format!("profile '{layer}'")
    }
}

/// Explain why a folder and a file inside it cannot be tracked in different
/// layers, one line per conflicting entry with the command that clears it.
fn overlap_message(action: &str, relative_path: &str, nested: &[(String, String)]) -> String {
    let mut lines = vec![format!("Cannot {action}:")];
    for (layer, entry) in nested {
        let flag = if layer == "common" {
            "--common".to_string()
        } else {
            format!("--profile {layer}")
        };
        if std::path::Path::new(entry).starts_with(relative_path) {
            lines.push(format!(
                "  - {entry} is tracked in {}, inside the folder {relative_path} you want to track.\n    \
                 A tracked folder covers everything inside it, so that file could no longer differ \
                 per device. To track the folder, remove the file first: \
                 dotstate remove {entry} {flag}",
                layer_label(layer)
            ));
        } else {
            lines.push(format!(
                "  - {relative_path} is inside the folder {entry}, which is tracked in {}.\n    \
                 Change the file in that folder's copy, or stop tracking the folder first: \
                 dotstate remove {entry} {flag}",
                layer_label(layer)
            ));
        }
    }
    lines.join("\n")
}

/// Copy a stored file or directory to `target`.
fn copy_content(content: &Path, target: &Path) -> Result<()> {
    if content.is_dir() {
        copy_dir_all(content, target).context("Failed to restore directory from repo")
    } else {
        std::fs::copy(content, target)
            .map(|_| ())
            .context("Failed to restore file from repo")
    }
}

/// Delete a stored file or directory, if present.
fn remove_path(path: &Path) -> Result<()> {
    match path.symlink_metadata() {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path)
            .with_context(|| format!("Failed to remove directory {path:?}")),
        Ok(_) => std::fs::remove_file(path).with_context(|| format!("Failed to remove {path:?}")),
        Err(_) => Ok(()),
    }
}

/// Service for file synchronization operations.
///
/// This service provides a clean interface for file sync operations without
/// direct dependencies on UI state.
pub struct SyncService;

impl SyncService {
    /// Add a file to the active profile. See [`Self::add_file_to_layer`].
    pub fn add_file_to_sync(
        config: &Config,
        full_path: &Path,
        relative_path: &str,
        backup_enabled: bool,
    ) -> Result<AddFileResult> {
        Self::add_file_to_layer(
            config,
            full_path,
            relative_path,
            &config.active_profile,
            backup_enabled,
        )
    }

    /// Remove a file from the active profile. See [`Self::remove_file_from_layer`].
    pub fn remove_file_from_sync(
        config: &Config,
        relative_path: &str,
        backup_enabled: bool,
    ) -> Result<RemoveFileResult> {
        Ok(
            match Self::remove_file_from_layer(
                config,
                relative_path,
                &config.active_profile,
                backup_enabled,
            )? {
                Some(change) => RemoveFileResult::Success(change),
                None => RemoveFileResult::NotSynced,
            },
        )
    }

    /// Add a file to a layer: `"common"` or any profile, active or not.
    ///
    /// Copies the file into `<repo>/<layer>/` and lists it in the manifest.
    /// The home path then follows layer priority for the active profile: it
    /// links to the new copy only if that copy wins (see [`HomeChange`]).
    pub fn add_file_to_layer(
        config: &Config,
        full_path: &Path,
        relative_path: &str,
        layer: &str,
        backup_enabled: bool,
    ) -> Result<AddFileResult> {
        let repo_path = &config.repo_path;
        let mut manifest = ProfileManifest::load_or_backfill(repo_path)?;
        let previously_synced: HashSet<String> =
            manifest.layer_files(layer)?.iter().cloned().collect();

        if previously_synced.contains(relative_path) {
            debug!("File already synced in '{}': {}", layer, relative_path);
            return Ok(AddFileResult::AlreadySynced);
        }

        // Files of this layer inside a folder being added become part of the
        // folder: the folder entry replaces their own entries.
        let folder_prefix = format!("{relative_path}/");
        let absorbed: Vec<String> = previously_synced
            .iter()
            .filter(|f| f.starts_with(&folder_prefix))
            .cloned()
            .collect();
        let others: HashSet<String> = previously_synced
            .iter()
            .filter(|f| !absorbed.contains(f))
            .cloned()
            .collect();

        let nested: Vec<(String, String)> = manifest
            .nested_entries(relative_path)
            .into_iter()
            .filter(|(l, f)| !(l == layer && absorbed.contains(f)))
            .collect();
        if !nested.is_empty() {
            return Ok(AddFileResult::ValidationFailed(overlap_message(
                &format!("add {relative_path} to {}", layer_label(layer)),
                relative_path,
                &nested,
            )));
        }

        // VALIDATE BEFORE ANY OPERATIONS - prevent data loss
        let validation =
            sync_validation::validate_before_sync(relative_path, full_path, &others, repo_path);
        if !validation.is_safe {
            let error_msg = validation
                .error_message
                .unwrap_or_else(|| "Cannot add this file or directory".to_string());
            warn!("Validation failed for {}: {}", relative_path, error_msg);
            return Ok(AddFileResult::ValidationFailed(error_msg));
        }

        let file_manager = FileManager::new()?;
        let target_path = get_home_dir().join(relative_path);
        let repo_file_path = repo_path.join(layer).join(relative_path);

        // A path under a home folder that links into the repo is already a
        // stored file: copying it "into" the repo would delete it.
        if let Some(link) = crate::utils::linked_into_repo(&target_path, repo_path) {
            return Ok(AddFileResult::ValidationFailed(format!(
                "{} links into the dotfiles repo, so ~/{relative_path} is already a stored file. \
                 Track the folder instead, or replace the link with a real folder first",
                link.display()
            )));
        }

        // A home path that is itself a symlink contributes the file it points to.
        let source_path = if file_manager.is_symlink(full_path) {
            file_manager.resolve_symlink(full_path)?
        } else {
            full_path.to_path_buf()
        };

        let symlink_validation =
            sync_validation::validate_symlink_creation(&source_path, &repo_file_path, &target_path)
                .context("Failed to validate symlink creation")?;
        if !symlink_validation.is_safe {
            let error_msg = symlink_validation
                .error_message
                .unwrap_or_else(|| "Cannot create symlink".to_string());
            warn!(
                "Symlink validation failed for {}: {}",
                relative_path, error_msg
            );
            return Ok(AddFileResult::ValidationFailed(error_msg));
        }

        info!("Adding {} to layer '{}'", relative_path, layer);

        // The home path may already be a link to this exact stored copy (made
        // by hand): then there is nothing to copy, only the entry to record.
        let already_stored = match (
            std::fs::canonicalize(&source_path),
            std::fs::canonicalize(&repo_file_path),
        ) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        };
        if !already_stored {
            // Absorbed files are links into the stored folder that is about to
            // be replaced: put real copies in their place before copying.
            for child in &absorbed {
                let home_child = get_home_dir().join(child);
                let stored_child = repo_path.join(layer).join(child);
                if home_child.symlink_metadata().is_ok_and(|m| m.is_symlink())
                    && stored_child.exists()
                {
                    std::fs::remove_file(&home_child).context("Failed to remove symlink")?;
                    copy_content(&stored_child, &home_child)?;
                }
            }
            if let Some(parent) = repo_file_path.parent() {
                std::fs::create_dir_all(parent).context("Failed to create repo directory")?;
            }
            // Copy to repo FIRST (before the home path is replaced by a link).
            file_manager
                .copy_to_repo(&source_path, &repo_file_path)
                .context("Failed to copy file to repo")?;
        }

        let before = Self::winning_layer(config, &manifest, relative_path)?;
        let files = manifest.layer_files_mut(layer)?;
        files.retain(|f| !absorbed.contains(f));
        files.push(relative_path.to_string());
        files.sort();
        manifest.save(repo_path)?;
        if !absorbed.is_empty() {
            info!(
                "Folder {} replaces {} file entries in '{}'",
                relative_path,
                absorbed.len(),
                layer
            );
            let mut symlink_mgr = SymlinkManager::new(repo_path.clone())?;
            for child in &absorbed {
                symlink_mgr.remove_symlink_from_tracking(layer, child)?;
            }
        }

        // Adding never removes the winning copy, so there is nothing to restore.
        Self::reconcile_home(
            config,
            &manifest,
            relative_path,
            before.as_deref(),
            backup_enabled,
        )?;

        info!("Added {} to layer '{}'", relative_path, layer);
        Ok(AddFileResult::Success)
    }

    /// Remove a file from a layer: `"common"` or any profile, active or not.
    ///
    /// Deletes the stored copy and the manifest entry. If that copy was the
    /// one the home path linked to, the home path falls back to the next
    /// layer's copy, or gets the content back as a regular file when no other
    /// layer in the active chain has it. When the fallback replaces something
    /// at the home path, `backup_enabled` decides whether it is backed up
    /// first, as in [`Self::add_file_to_layer`].
    ///
    /// Returns `None` when the layer does not track the file.
    pub fn remove_file_from_layer(
        config: &Config,
        relative_path: &str,
        layer: &str,
        backup_enabled: bool,
    ) -> Result<Option<HomeChange>> {
        let repo_path = &config.repo_path;
        let mut manifest = ProfileManifest::load_or_backfill(repo_path)?;
        let before = Self::winning_layer(config, &manifest, relative_path)?;

        let files = manifest.layer_files_mut(layer)?;
        if !files.iter().any(|f| f == relative_path) {
            debug!("{} is not tracked in '{}'", relative_path, layer);
            return Ok(None);
        }
        files.retain(|f| f != relative_path);

        info!("Removing {} from layer '{}'", relative_path, layer);
        let repo_file_path = repo_path.join(layer).join(relative_path);
        let leaving = Self::leaves_chain(config, &manifest, relative_path, before.as_deref())?;
        // A restore runs and is checked before anything is saved or deleted:
        // if it fails, the manifest and the stored copy are unchanged.
        if let Some(b) = &leaving {
            Self::restore_home(config, relative_path, &repo_file_path, b)?;
        }
        manifest.save(repo_path)?;
        let change = if leaving.is_some() {
            HomeChange::Restored
        } else {
            Self::reconcile_home(
                config,
                &manifest,
                relative_path,
                before.as_deref(),
                backup_enabled,
            )?
        };
        remove_path(&repo_file_path)?;

        Ok(Some(change))
    }

    /// Move a file between layers (`"common"` or profiles) in one step.
    ///
    /// Renames the stored copy and moves the manifest entry; the content never
    /// passes through `$HOME`. The home path then follows layer priority (see
    /// [`HomeChange`]). After the move, the copies in `dedupe` (profiles that
    /// would inherit `to`, from [`Self::sibling_copies`]) are removed.
    /// `backup_enabled` decides whether something replaced at the home path is
    /// backed up first, as in [`Self::add_file_to_layer`].
    ///
    /// This is the one implementation of "move" for the CLI and the TUI.
    pub fn move_file(
        config: &Config,
        relative_path: &str,
        from: &str,
        to: &str,
        dedupe: &[String],
        backup_enabled: bool,
    ) -> Result<HomeChange> {
        let repo_path = &config.repo_path;
        if from == to {
            anyhow::bail!("'{relative_path}' is already in '{to}'");
        }
        let mut manifest = ProfileManifest::load_or_backfill(repo_path)?;
        if !manifest
            .layer_files(from)?
            .iter()
            .any(|f| f == relative_path)
        {
            anyhow::bail!("'{relative_path}' is not tracked in '{from}'");
        }
        if manifest.layer_files(to)?.iter().any(|f| f == relative_path) {
            anyhow::bail!(
                "'{relative_path}' is already tracked in '{to}'. Remove one of the two copies first"
            );
        }

        let nested = manifest.nested_entries(relative_path);
        if !nested.is_empty() {
            anyhow::bail!(overlap_message(
                &format!("move {relative_path} to {}", layer_label(to)),
                relative_path,
                &nested,
            ));
        }

        info!("Moving {} from '{}' to '{}'", relative_path, from, to);
        let before = Self::winning_layer(config, &manifest, relative_path)?;
        let source = repo_path.join(from).join(relative_path);
        let dest = repo_path.join(to).join(relative_path);

        // Bail before the manifest is touched when the stored copy is gone:
        // moving the entry to a copy that exists nowhere would leave the file
        // untracked and the home link broken, exactly like restore_home
        // refuses. Nothing was changed.
        if source.symlink_metadata().is_err() {
            anyhow::bail!(
                "Cannot move ~/{relative_path}: the stored copy {} is missing. Nothing was changed",
                source.display()
            );
        }

        manifest
            .layer_files_mut(from)?
            .retain(|f| f != relative_path);
        let files = manifest.layer_files_mut(to)?;
        files.push(relative_path.to_string());
        files.sort();

        // Restore first (from the stored copy, before it moves), so a failed
        // restore leaves storage and manifest unchanged.
        let leaving = Self::leaves_chain(config, &manifest, relative_path, before.as_deref())?;
        if let Some(b) = &leaving {
            Self::restore_home(config, relative_path, &source, b)?;
        }

        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).context("Failed to create directory")?;
        }
        // Same repository, so a rename never crosses a filesystem.
        std::fs::rename(&source, &dest)
            .with_context(|| format!("Failed to move {source:?} to {dest:?}"))?;
        manifest.save(repo_path)?;

        let mut change = if leaving.is_some() {
            HomeChange::Restored
        } else {
            Self::reconcile_home(
                config,
                &manifest,
                relative_path,
                before.as_deref(),
                backup_enabled,
            )?
        };

        for profile in dedupe {
            info!("Removing duplicate {} from '{}'", relative_path, profile);
            if let Some(c) =
                Self::remove_file_from_layer(config, relative_path, profile, backup_enabled)?
            {
                if c != HomeChange::Unchanged {
                    change = c;
                }
            }
        }

        Ok(change)
    }

    /// Profiles (other than `from` and `to`) with their own copy of the file
    /// that would otherwise inherit it from `to`: every profile when `to` is
    /// common, else the profiles whose chain contains `to`.
    pub fn sibling_copies(
        repo_path: &Path,
        relative_path: &str,
        from: &str,
        to: &str,
    ) -> Result<Vec<SiblingCopy>> {
        let manifest = ProfileManifest::load_or_backfill(repo_path)?;
        let moved = repo_path.join(from).join(relative_path);
        let mut copies = Vec::new();
        for profile in &manifest.profiles {
            if profile.name == from
                || profile.name == to
                || !profile.synced_files.iter().any(|f| f == relative_path)
            {
                continue;
            }
            let inherits_to = to == "common"
                || manifest
                    .inheritance_chain(&profile.name)?
                    .iter()
                    .any(|p| p == to);
            if !inherits_to {
                continue;
            }
            let other = repo_path.join(&profile.name).join(relative_path);
            let same_content = moved.exists()
                && other.exists()
                && crate::utils::move_to_common_validation::files_have_same_content(
                    &moved, &other,
                )?;
            copies.push(SiblingCopy {
                profile: profile.name.clone(),
                same_content,
            });
        }
        Ok(copies)
    }

    /// The layer to move a file from when none is named: the only layer that
    /// tracks it, else the layer the active profile links it from.
    pub fn move_source(config: &Config, relative_path: &str) -> Result<String> {
        let manifest = ProfileManifest::load_or_backfill(&config.repo_path)?;
        let mut layers: Vec<String> = manifest
            .profiles
            .iter()
            .filter(|p| p.synced_files.iter().any(|f| f == relative_path))
            .map(|p| p.name.clone())
            .collect();
        if manifest.is_common_file(relative_path) {
            layers.insert(0, "common".to_string());
        }
        match layers.len() {
            0 => anyhow::bail!("'{relative_path}' is not tracked in any profile or in common"),
            1 => Ok(layers.remove(0)),
            _ => match Self::winning_layer(config, &manifest, relative_path)? {
                Some(active) if layers.contains(&active) => Ok(active),
                _ => anyhow::bail!(
                    "'{relative_path}' is tracked in {}. Pass --from to pick one",
                    layers.join(", ")
                ),
            },
        }
    }

    /// The layer whose copy the active profile links `relative_path` from.
    fn winning_layer(
        config: &Config,
        manifest: &ProfileManifest,
        relative_path: &str,
    ) -> Result<Option<String>> {
        if !manifest.has_profile(&config.active_profile) {
            return Ok(None);
        }
        Ok(manifest
            .resolve_files(&config.active_profile)?
            .into_iter()
            .find(|f| f.relative_path == relative_path)
            .map(|f| f.source_profile))
    }

    /// Link the home path to the winning layer after a manifest change, if
    /// the winner changed. A file that left the active chain is handled by
    /// [`Self::restore_home`] instead, before the change is saved.
    fn reconcile_home(
        config: &Config,
        manifest: &ProfileManifest,
        relative_path: &str,
        before: Option<&str>,
        backup_enabled: bool,
    ) -> Result<HomeChange> {
        match Self::winning_layer(config, manifest, relative_path)? {
            Some(after) if before != Some(after.as_str()) => {
                let mut symlink_mgr =
                    SymlinkManager::new_with_backup(config.repo_path.clone(), backup_enabled)?;
                let op = symlink_mgr.add_symlink_to_profile(&after, relative_path)?;
                if let crate::utils::symlink_manager::OperationStatus::Failed(e) = op.status {
                    anyhow::bail!("Failed to link {relative_path} to '{after}': {e}");
                }
                Ok(HomeChange::Linked(after))
            }
            _ => Ok(HomeChange::Unchanged),
        }
    }

    /// The layer the home path linked from, if the (unsaved) manifest change
    /// takes the file out of the active chain entirely.
    fn leaves_chain(
        config: &Config,
        manifest_after: &ProfileManifest,
        relative_path: &str,
        before: Option<&str>,
    ) -> Result<Option<String>> {
        Ok(match before {
            Some(b) if Self::winning_layer(config, manifest_after, relative_path)?.is_none() => {
                Some(b.to_string())
            }
            _ => None,
        })
    }

    /// Put a real copy of `content` at the home path and check it, so the
    /// stored copy can be deleted or moved safely. Errors, changing nothing
    /// stored, when the home path is inside the repo (a parent directory links
    /// there), when the stored copy is missing, or when the home copy does not
    /// match it afterwards.
    fn restore_home(
        config: &Config,
        relative_path: &str,
        content: &Path,
        linked_layer: &str,
    ) -> Result<()> {
        let target = get_home_dir().join(relative_path);
        let parent = target
            .parent()
            .context("Home path has no parent directory")?;

        // A missing parent is created below, and it must not be created inside
        // the repo either: the helper checks the nearest existing ancestor.
        if let Some(link) = crate::utils::linked_into_repo(&target, &config.repo_path) {
            anyhow::bail!(
                "Cannot restore ~/{relative_path}: {} links into the dotfiles repo, so the home \
                 path is the stored copy itself. Nothing was changed. Replace that link with a \
                 real directory, or track the directory instead of the file",
                link.display()
            );
        }
        if content.symlink_metadata().is_err() {
            anyhow::bail!(
                "Cannot restore ~/{relative_path}: the stored copy {} is missing. Nothing was changed",
                content.display()
            );
        }

        std::fs::create_dir_all(parent).with_context(|| format!("Failed to create {parent:?}"))?;
        match target.symlink_metadata() {
            Ok(m) if m.is_symlink() => {
                std::fs::remove_file(&target).context("Failed to remove symlink")?;
                copy_content(content, &target)?;
            }
            Ok(_) => {} // a real file is already there: keep it, checked below
            Err(_) => copy_content(content, &target)?,
        }

        // The shared helper compares directories recursively, so a partially
        // copied restore is detected here as well.
        let restored = target.symlink_metadata().is_ok_and(|m| !m.is_symlink())
            && crate::utils::move_to_common_validation::files_have_same_content(content, &target)?;
        if !restored {
            anyhow::bail!(
                "~/{relative_path} does not match the stored copy {}, so the stored copy was \
                 kept and the manifest was not changed",
                content.display()
            );
        }

        SymlinkManager::new(config.repo_path.clone())?
            .remove_symlink_from_tracking(linked_layer, relative_path)?;
        Ok(())
    }

    /// Get the set of synced files for a profile.
    ///
    /// # Arguments
    ///
    /// * `repo_path` - Path to the repository.
    /// * `profile_name` - Name of the profile.
    ///
    /// # Returns
    ///
    /// Set of synced file paths.
    pub fn get_synced_files(repo_path: &Path, profile_name: &str) -> Result<HashSet<String>> {
        let manifest = ProfileManifest::load_or_backfill(repo_path)?;
        Ok(manifest
            .profiles
            .into_iter()
            .find(|p| p.name == profile_name)
            .map(|p| p.synced_files.into_iter().collect())
            .unwrap_or_default())
    }

    /// Scan for dotfiles and return the list.
    ///
    /// # Arguments
    ///
    /// * `config` - Application configuration.
    ///
    /// # Returns
    ///
    /// List of dotfiles found, with sync status marked.
    pub fn scan_dotfiles(config: &Config) -> Result<Vec<Dotfile>> {
        use crate::dotfile_candidates::get_default_dotfile_paths;

        let file_manager = FileManager::new()?;
        let dotfile_names = get_default_dotfile_paths();
        let mut found = file_manager.scan_dotfiles(&dotfile_names);

        debug!(
            "Found {} dotfiles from scan. Paths: {:?}",
            found.len(),
            found
                .iter()
                .map(|d| d.relative_path.to_string_lossy().to_string())
                .collect::<Vec<_>>()
        );

        // Load the manifest to get the files each layer provides
        let manifest = ProfileManifest::load_or_backfill(&config.repo_path)?;

        // Which layer provides each file for the active profile, by resolution
        // priority: the active profile's own copy wins over its ancestors,
        // which win over common. Raw membership in a layer's list is not the
        // source: a file tracked in common AND in a profile of the chain is
        // provided by that profile, not by common.
        let normalise = |p: &str| {
            let p = p.replace('\\', "/");
            p.strip_prefix("./").unwrap_or(&p).to_string()
        };
        let own_name = &config.active_profile;
        let resolved: HashMap<String, String> = match manifest.resolve_files(own_name) {
            Ok(files) => files
                .into_iter()
                .map(|r| (normalise(&r.relative_path), r.source_profile))
                .collect(),
            Err(e) => {
                // Unresolvable manifest (unknown active profile, cycle): fall
                // back to raw membership so the list still shows something.
                warn!("Could not resolve files for '{own_name}': {e}");
                let mut fallback = HashMap::new();
                for f in manifest.get_common_files() {
                    fallback.insert(normalise(f), "common".to_string());
                }
                if let Some(profile) = manifest.profiles.iter().find(|p| &p.name == own_name) {
                    for f in &profile.synced_files {
                        fallback.insert(normalise(f), own_name.clone());
                    }
                }
                fallback
            }
        };

        // Also add custom files from config
        let home_dir = get_home_dir();
        for custom_path in &config.custom_files {
            let full_path = home_dir.join(custom_path);
            let relative_path = PathBuf::from(custom_path);

            // Skip if not a valid path or if it doesn't exist
            if !full_path.exists() && !full_path.is_symlink() {
                continue;
            }

            // Check if already in the list
            if found
                .iter()
                .any(|d| d.relative_path.to_string_lossy() == *custom_path)
            {
                continue;
            }

            found.push(Dotfile {
                original_path: full_path,
                relative_path,
                // The marking pass below sets `synced` from the resolved layers.
                synced: false,
                description: None,
                is_common: false,
                is_custom: true,
                inherited_from: None,
            });
        }

        // IMPORTANT: Also add files the active profile resolves from the
        // manifest that aren't in the list yet. This ensures that files synced
        // on another machine still show up even if they're not in the local
        // config.custom_files, and that files linked from common or from an
        // ancestor show up too.
        for (rel, source) in &resolved {
            // Skip if already in the list
            if found
                .iter()
                .any(|d| normalise(&d.relative_path.to_string_lossy()) == *rel)
            {
                continue;
            }

            // Add even if the file doesn't exist locally (might have been deleted)
            // This allows the user to see and manage it in the UI
            let is_common = source == "common";
            let inherited_from = if is_common || source == own_name {
                None
            } else {
                Some(source.clone())
            };
            found.push(Dotfile {
                original_path: home_dir.join(rel),
                relative_path: PathBuf::from(rel),
                synced: true,
                description: None,
                is_common,
                is_custom: false,
                inherited_from,
            });
        }

        // Mark every entry with the layer that provides it: the winner only.
        // A file tracked in common and in a profile of the chain shows that
        // profile (or the ancestor that wins), never both layers.
        for dotfile in &mut found {
            let rel = normalise(&dotfile.relative_path.to_string_lossy());
            match resolved.get(&rel).map(String::as_str) {
                Some("common") => {
                    debug!("Marking file as common: {rel}");
                    dotfile.is_common = true;
                    dotfile.inherited_from = None;
                    dotfile.synced = true;
                }
                Some(source) if source == own_name.as_str() => {
                    dotfile.is_common = false;
                    dotfile.inherited_from = None;
                    dotfile.synced = true;
                }
                Some(source) => {
                    debug!("Marking file as inherited from '{source}': {rel}");
                    dotfile.is_common = false;
                    dotfile.inherited_from = Some(source.to_string());
                    dotfile.synced = true;
                }
                None => {}
            }
        }

        // Sort by relative path for consistent display
        found.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));

        Ok(found)
    }

    /// Check if a path is a custom file (not in default dotfile candidates).
    ///
    /// # Arguments
    ///
    /// * `relative_path` - Path relative to home directory.
    ///
    /// # Returns
    ///
    /// True if this is a custom file.
    #[must_use]
    pub fn is_custom_file(relative_path: &str) -> bool {
        use crate::dotfile_candidates::get_default_dotfile_paths;
        let default_paths = get_default_dotfile_paths();
        !default_paths.iter().any(|p| p == relative_path)
    }

    // ============================================================================
    // Common File Methods - For files shared across all profiles
    // ============================================================================

    /// Add a file to common. See [`Self::add_file_to_layer`].
    pub fn add_common_file_to_sync(
        config: &Config,
        full_path: &Path,
        relative_path: &str,
        backup_enabled: bool,
    ) -> Result<AddFileResult> {
        Self::add_file_to_layer(config, full_path, relative_path, "common", backup_enabled)
    }

    /// Remove a file from common. See [`Self::remove_file_from_layer`].
    pub fn remove_common_file_from_sync(
        config: &Config,
        relative_path: &str,
        backup_enabled: bool,
    ) -> Result<RemoveFileResult> {
        Ok(
            match Self::remove_file_from_layer(config, relative_path, "common", backup_enabled)? {
                Some(change) => RemoveFileResult::Success(change),
                None => RemoveFileResult::NotSynced,
            },
        )
    }

    /// Move a file from the active profile to common, removing the copies in
    /// `profiles_to_cleanup`. See [`Self::move_file`].
    pub fn move_to_common_with_cleanup(
        config: &Config,
        relative_path: &str,
        profiles_to_cleanup: &[String],
        backup_enabled: bool,
    ) -> Result<()> {
        Self::move_file(
            config,
            relative_path,
            &config.active_profile,
            "common",
            profiles_to_cleanup,
            backup_enabled,
        )
        .map(|_| ())
    }

    /// Move a file from the active profile to common. See [`Self::move_file`].
    pub fn move_to_common(
        config: &Config,
        relative_path: &str,
        backup_enabled: bool,
    ) -> Result<()> {
        Self::move_to_common_with_cleanup(config, relative_path, &[], backup_enabled)
    }

    /// Move a file from common to the active profile. See [`Self::move_file`].
    pub fn move_from_common(
        config: &Config,
        relative_path: &str,
        backup_enabled: bool,
    ) -> Result<()> {
        Self::move_file(
            config,
            relative_path,
            "common",
            &config.active_profile,
            &[],
            backup_enabled,
        )
        .map(|_| ())
    }

    /// Get the set of common files.
    ///
    /// # Arguments
    ///
    /// * `repo_path` - Path to the repository.
    ///
    /// # Returns
    ///
    /// Set of common file paths.
    pub fn get_common_files(repo_path: &Path) -> Result<HashSet<String>> {
        let manifest = ProfileManifest::load_or_backfill(repo_path)?;
        Ok(manifest.get_common_files().iter().cloned().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_custom_file() {
        // Common dotfiles should not be custom
        assert!(!SyncService::is_custom_file(".bashrc"));
        assert!(!SyncService::is_custom_file(".zshrc"));

        // Random files should be custom
        assert!(SyncService::is_custom_file("my_custom_config"));
        assert!(SyncService::is_custom_file(".my_app/config.toml"));
    }
    #[test]
    fn test_scan_dotfiles_path_normalization() {
        // Mock logic used in scan_dotfiles

        let local_path = "subdir/file";
        let local_path_win = "subdir\\file";
        let local_path_prefix = "./subdir/file";

        let manifest_path = "subdir/file";
        let manifest_path_win = "subdir\\file";
        let manifest_path_prefix = "./subdir/file";

        // Helper to simulate the cleanup logic
        let normalize = |p: &str| -> String {
            let p = p.replace('\\', "/");
            p.strip_prefix("./").unwrap_or(&p).to_string()
        };

        // Verify cross-platform matching
        assert_eq!(normalize(local_path), normalize(manifest_path));
        assert_eq!(normalize(local_path), normalize(manifest_path_win));
        assert_eq!(normalize(local_path), normalize(manifest_path_prefix));

        assert_eq!(normalize(local_path_win), normalize(manifest_path));
        assert_eq!(normalize(local_path_prefix), normalize(manifest_path));

        // Explicit cases
        assert_eq!(normalize("foo\\bar"), "foo/bar");
        assert_eq!(normalize("./foo/bar"), "foo/bar");
        assert_eq!(normalize(".\\foo\\bar"), "foo/bar");
    }
}
