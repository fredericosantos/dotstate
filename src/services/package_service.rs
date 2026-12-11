//! Package service for package management operations.
//!
//! This module provides a service layer for package-related operations,
//! abstracting the details of package management from the UI layer.

use crate::utils::package_installer::PackageInstaller;
use crate::utils::package_manager::PackageManagerImpl;
use crate::utils::profile_manifest::{Package, PackageManager};
use crate::utils::ProfileManifest;
use anyhow::Result;
use std::path::Path;
use std::process::Command;
use tracing::{debug, info, warn};

/// Status of a package installation check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackageCheckStatus {
    /// Package is installed.
    Installed,
    /// Package is not installed.
    NotInstalled,
    /// Error occurred during check.
    Error(String),
    /// Status is unknown (not yet checked).
    Unknown,
}

/// Result of checking a package's installation status.
#[derive(Debug)]
pub struct PackageCheckResult {
    /// The status of the package.
    pub status: PackageCheckStatus,
}

/// Result of validating a package.
#[derive(Debug)]
pub struct PackageValidation {
    /// Whether the package is valid.
    pub is_valid: bool,
    /// Error message if not valid.
    pub error_message: Option<String>,
}

/// Parameters for creating a package.
#[derive(Debug)]
pub struct PackageCreationParams<'a> {
    pub name: &'a str,
    pub description: &'a str,
    pub manager: PackageManager,
    pub is_custom: bool,
    pub package_name: &'a str,
    pub binary_name: &'a str,
    pub install_command: &'a str,
    pub existence_check: &'a str,
    pub manager_check: &'a str,
}

/// Where a package lives, for name-collision checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageScope<'a> {
    /// The shared `[common]` list (visible to every profile).
    Common,
    /// A profile's own package list.
    Profile(&'a str),
}

/// Service for package-related operations.
///
/// This service provides a clean interface for package operations without
/// direct dependencies on UI state.
pub struct PackageService;

impl PackageService {
    /// The single name-uniqueness rule for packages. Every add/update path goes through this.
    ///
    /// A package NAME must be unique across the effective set seen from `scope`:
    /// * `Common` target: no other common package, and no package in ANY profile's own list
    ///   (common is visible to every profile, so a clash with any of them is a clash in that profile).
    /// * `Profile(p)` target: no common package, no other package in `p`'s own list, and no package
    ///   inherited from an ancestor, with ONE exception described below.
    ///
    /// Inheritance exception (deliberate): `ProfileManifest::resolve_packages` merges the chain on
    /// the key `(name, manager)` with child-wins semantics, and the README documents inheritance as
    /// "override only what's different". So a profile may redefine an ancestor's package when name
    /// AND manager both match; that is the override feature, not a collision. Same name with a
    /// different manager would survive the merge as two entries with one name (e.g. `git` via brew
    /// and `git` via apt), so that is rejected as "inherited from 'Y'". Common-vs-profile and
    /// same-scope clashes are never overrides and are always rejected.
    ///
    /// `skip_index` is the index (within the target scope's own list) of the package being edited,
    /// so editing in place does not clash with itself.
    ///
    /// Descendant check: for a `Profile(p)` target, any profile that inherits from `p` (directly or
    /// transitively) and defines the same name with a DIFFERENT manager is rejected, because the
    /// child's resolved list would then contain both entries. Same name + same manager in a
    /// descendant is an intentional override and stays allowed.
    ///
    /// Unchanged edits: when `skip_index` points at a stored package whose name AND manager equal
    /// the new ones, the rule is skipped. Such an edit (e.g. description only) cannot introduce a
    /// clash, and enforcing the rule there would make manifests that already contain a clash
    /// (written before the rule existed, or hand-edited) impossible to edit at all. A rename or a
    /// manager change is always checked in full.
    pub fn check_name_available(
        manifest: &ProfileManifest,
        scope: PackageScope<'_>,
        name: &str,
        manager: &PackageManager,
        skip_index: Option<usize>,
    ) -> Result<()> {
        if let Some(index) = skip_index {
            let stored = match scope {
                PackageScope::Common => manifest.common.packages.get(index),
                PackageScope::Profile(profile_name) => manifest
                    .profiles
                    .iter()
                    .find(|p| p.name == profile_name)
                    .and_then(|p| p.packages.get(index)),
            };
            if stored.is_some_and(|s| s.name == name && s.manager == *manager) {
                return Ok(());
            }
        }

        let clash = |what: &str| {
            Err(anyhow::anyhow!(
                "Package '{name}' is already defined {what}; package names must be unique across common and profile packages"
            ))
        };
        let taken = |packages: &[Package]| {
            packages
                .iter()
                .enumerate()
                .any(|(i, p)| p.name == name && Some(i) != skip_index)
        };

        match scope {
            PackageScope::Common => {
                if taken(&manifest.common.packages) {
                    return clash("in common");
                }
                if let Some(profile) = manifest
                    .profiles
                    .iter()
                    .find(|p| p.packages.iter().any(|pkg| pkg.name == name))
                {
                    return clash(&format!("in profile '{}'", profile.name));
                }
            }
            PackageScope::Profile(profile_name) => {
                if manifest.common.packages.iter().any(|p| p.name == name) {
                    return clash("in common");
                }
                let chain = manifest.inheritance_chain(profile_name)?;
                // chain[0] is the target profile itself; the rest are ancestors, nearest first.
                for (depth, scope_name) in chain.iter().enumerate() {
                    let Some(profile) = manifest.profiles.iter().find(|p| &p.name == scope_name)
                    else {
                        continue;
                    };
                    if depth == 0 {
                        if taken(&profile.packages) {
                            return clash(&format!("in profile '{profile_name}'"));
                        }
                    } else if profile
                        .packages
                        .iter()
                        .any(|p| p.name == name && p.manager != *manager)
                    {
                        return clash(&format!(
                            "and inherited from '{scope_name}' with a different package manager \
                             (override it with the same manager, or pick another name)"
                        ));
                    }
                }
                for descendant in Self::descendants(manifest, profile_name) {
                    let Some(profile) = manifest.profiles.iter().find(|p| p.name == descendant)
                    else {
                        continue;
                    };
                    if profile
                        .packages
                        .iter()
                        .any(|p| p.name == name && p.manager != *manager)
                    {
                        return clash(&format!(
                            "in descendant profile '{descendant}' with a different manager \
                             (override it with the same manager, or pick another name)"
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// All profiles that inherit from `profile_name`, directly or transitively (breadth-first,
    /// nearest first). Cycle-safe: each profile is visited at most once.
    fn descendants(manifest: &ProfileManifest, profile_name: &str) -> Vec<String> {
        let mut seen: Vec<String> = vec![profile_name.to_string()];
        let mut queue = vec![profile_name.to_string()];
        let mut out = Vec::new();
        while !queue.is_empty() {
            let mut next = Vec::new();
            for parent in &queue {
                for child in manifest.get_inheriting_profiles(parent) {
                    if !seen.contains(&child) {
                        seen.push(child.clone());
                        out.push(child.clone());
                        next.push(child);
                    }
                }
            }
            queue = next;
        }
        out
    }

    /// Convenience wrapper around [`Self::check_name_available`] that loads the manifest.
    pub fn ensure_name_available(
        repo_path: &Path,
        scope: PackageScope<'_>,
        name: &str,
        manager: &PackageManager,
        skip_index: Option<usize>,
    ) -> Result<()> {
        let manifest = ProfileManifest::load_or_backfill(repo_path)?;
        Self::check_name_available(&manifest, scope, name, manager, skip_index)
    }

    /// Get available package managers on this system.
    ///
    /// # Returns
    ///
    /// List of available package managers.
    #[must_use]
    pub fn get_available_managers() -> Vec<PackageManager> {
        PackageManagerImpl::get_available_managers()
    }

    /// Check if a specific package manager is installed.
    ///
    /// # Arguments
    ///
    /// * `manager` - The package manager to check.
    ///
    /// # Returns
    ///
    /// True if the manager is installed.
    #[must_use]
    pub fn is_manager_installed(manager: &PackageManager) -> bool {
        PackageManagerImpl::is_manager_installed(manager)
    }

    /// Check if a package is installed.
    ///
    /// # Arguments
    ///
    /// * `package` - The package to check.
    ///
    /// # Returns
    ///
    /// The result of the check: the package's installation status.
    pub fn check_package(package: &Package) -> PackageCheckResult {
        match PackageInstaller::check_exists(package) {
            Ok((true, _, _)) => PackageCheckResult {
                status: PackageCheckStatus::Installed,
            },
            Ok((false, _, _)) => {
                // Package not found - check if manager is installed
                if PackageManagerImpl::is_manager_installed(&package.manager) {
                    debug!(
                        "Package {} not found (manager {:?} is available)",
                        package.name, package.manager
                    );
                    PackageCheckResult {
                        status: PackageCheckStatus::NotInstalled,
                    }
                } else {
                    warn!(
                        "Package {} not found and manager {:?} is not installed",
                        package.name, package.manager
                    );
                    PackageCheckResult {
                        status: PackageCheckStatus::Error(format!(
                            "Package not found and package manager '{:?}' is not installed",
                            package.manager
                        )),
                    }
                }
            }
            Err(e) => {
                warn!("Error checking package {}: {}", package.name, e);
                PackageCheckResult {
                    status: PackageCheckStatus::Error(format!("Error checking package: {e}")),
                }
            }
        }
    }

    /// Validate package fields.
    ///
    /// # Arguments
    ///
    /// * `name` - Package display name.
    /// * `binary_name` - Binary name to check for existence.
    /// * `is_custom` - Whether this is a custom package.
    /// * `package_name` - Package name for managed packages.
    /// * `install_command` - Install command for custom packages.
    /// * `manager` - The package manager.
    ///
    /// # Returns
    ///
    /// Validation result.
    pub fn validate_package(
        name: &str,
        binary_name: &str,
        is_custom: bool,
        package_name: &str,
        install_command: &str,
        manager: Option<&PackageManager>,
    ) -> PackageValidation {
        // Validate required fields
        if name.trim().is_empty() {
            warn!("Package validation failed: name is empty");
            return PackageValidation {
                is_valid: false,
                error_message: Some("Name is required".to_string()),
            };
        }

        if binary_name.trim().is_empty() {
            warn!("Package validation failed: binary_name is empty");
            return PackageValidation {
                is_valid: false,
                error_message: Some("Binary name is required".to_string()),
            };
        }

        if manager.is_none() {
            return PackageValidation {
                is_valid: false,
                error_message: Some("Package manager not selected".to_string()),
            };
        }

        // Validate based on package type
        if is_custom {
            // Custom packages require install_command
            if install_command.trim().is_empty() {
                warn!("Package validation failed: install_command is empty for custom package");
                return PackageValidation {
                    is_valid: false,
                    error_message: Some(
                        "Install command is required for custom packages".to_string(),
                    ),
                };
            }
        } else {
            // Managed packages require package_name
            if package_name.trim().is_empty() {
                warn!("Package validation failed: package_name is empty for managed package");
                return PackageValidation {
                    is_valid: false,
                    error_message: Some(
                        "Package name is required for managed packages".to_string(),
                    ),
                };
            }
        }

        PackageValidation {
            is_valid: true,
            error_message: None,
        }
    }

    /// Create a package from validated fields.
    ///
    /// Note: Call `validate_package` first to ensure fields are valid.
    ///
    /// # Arguments
    ///
    /// * Various package fields - see parameters.
    ///
    /// # Returns
    ///
    /// The created package.
    #[must_use]
    pub fn create_package(params: PackageCreationParams) -> Package {
        Package {
            name: params.name.trim().to_string(),
            description: if params.description.trim().is_empty() {
                None
            } else {
                Some(params.description.trim().to_string())
            },
            manager: params.manager,
            package_name: if params.is_custom {
                None
            } else {
                Some(params.package_name.trim().to_string())
            },
            binary_name: params.binary_name.trim().to_string(),
            install_command: if params.is_custom {
                Some(params.install_command.trim().to_string())
            } else {
                None
            },
            existence_check: if params.is_custom && !params.existence_check.trim().is_empty() {
                Some(params.existence_check.trim().to_string())
            } else {
                None
            },
            manager_check: if params.manager_check.trim().is_empty() {
                None
            } else {
                Some(params.manager_check.trim().to_string())
            },
        }
    }

    /// Add a package to a profile in the manifest.
    ///
    /// # Arguments
    ///
    /// * `repo_path` - Path to the repository.
    /// * `profile_name` - Name of the profile.
    /// * `package` - The package to add.
    ///
    /// # Returns
    ///
    /// The updated list of packages.
    pub fn add_package(
        repo_path: &Path,
        profile_name: &str,
        package: Package,
    ) -> Result<Vec<Package>> {
        info!(
            "Adding new package: {} (profile: {})",
            package.name, profile_name
        );

        let mut manifest = ProfileManifest::load_or_backfill(repo_path)?;

        if !manifest.has_profile(profile_name) {
            return Err(anyhow::anyhow!("Profile '{profile_name}' not found"));
        }
        Self::check_name_available(
            &manifest,
            PackageScope::Profile(profile_name),
            &package.name,
            &package.manager,
            None,
        )?;

        if let Some(profile) = manifest
            .profiles
            .iter_mut()
            .find(|p| p.name == profile_name)
        {
            profile.packages.push(package);
            let packages = profile.packages.clone();
            manifest.save(repo_path)?;
            Ok(packages)
        } else {
            Err(anyhow::anyhow!("Profile '{profile_name}' not found"))
        }
    }

    /// Update a package in a profile.
    ///
    /// # Arguments
    ///
    /// * `repo_path` - Path to the repository.
    /// * `profile_name` - Name of the profile.
    /// * `index` - Index of the package to update.
    /// * `package` - The updated package.
    ///
    /// # Returns
    ///
    /// The updated list of packages.
    pub fn update_package(
        repo_path: &Path,
        profile_name: &str,
        index: usize,
        package: Package,
    ) -> Result<Vec<Package>> {
        let mut manifest = ProfileManifest::load_or_backfill(repo_path)?;

        // Missing-profile / out-of-bounds keep their own errors below; only a valid target is checked.
        if manifest
            .profiles
            .iter()
            .find(|p| p.name == profile_name)
            .is_some_and(|p| index < p.packages.len())
        {
            Self::check_name_available(
                &manifest,
                PackageScope::Profile(profile_name),
                &package.name,
                &package.manager,
                Some(index),
            )?;
        }

        if let Some(profile) = manifest
            .profiles
            .iter_mut()
            .find(|p| p.name == profile_name)
        {
            if index < profile.packages.len() {
                let old_name = profile.packages[index].name.clone();
                info!(
                    "Updating package: {} -> {} (profile: {})",
                    old_name, package.name, profile_name
                );
                profile.packages[index] = package;
                let packages = profile.packages.clone();
                manifest.save(repo_path)?;
                Ok(packages)
            } else {
                Err(anyhow::anyhow!(
                    "Package index {} out of bounds ({} packages)",
                    index,
                    profile.packages.len()
                ))
            }
        } else {
            Err(anyhow::anyhow!("Profile '{profile_name}' not found"))
        }
    }

    /// Delete a package from a profile.
    ///
    /// # Arguments
    ///
    /// * `repo_path` - Path to the repository.
    /// * `profile_name` - Name of the profile.
    /// * `index` - Index of the package to delete.
    ///
    /// # Returns
    ///
    /// The updated list of packages.
    pub fn delete_package(
        repo_path: &Path,
        profile_name: &str,
        index: usize,
    ) -> Result<Vec<Package>> {
        let mut manifest = ProfileManifest::load_or_backfill(repo_path)?;

        if let Some(profile) = manifest
            .profiles
            .iter_mut()
            .find(|p| p.name == profile_name)
        {
            if index < profile.packages.len() {
                let package_name = profile.packages[index].name.clone();
                info!(
                    "Deleting package: {} (index: {}, profile: {})",
                    package_name, index, profile_name
                );
                profile.packages.remove(index);
                let packages = profile.packages.clone();
                manifest.save(repo_path)?;
                Ok(packages)
            } else {
                Err(anyhow::anyhow!(
                    "Package index {} out of bounds ({} packages)",
                    index,
                    profile.packages.len()
                ))
            }
        } else {
            Err(anyhow::anyhow!("Profile '{profile_name}' not found"))
        }
    }

    /// Get packages for a profile.
    ///
    /// # Arguments
    ///
    /// * `repo_path` - Path to the repository.
    /// * `profile_name` - Name of the profile.
    ///
    /// # Returns
    ///
    /// List of packages for the profile.
    pub fn get_packages(repo_path: &Path, profile_name: &str) -> Result<Vec<Package>> {
        let manifest = ProfileManifest::load_or_backfill(repo_path)?;

        Ok(manifest
            .profiles
            .into_iter()
            .find(|p| p.name == profile_name)
            .map(|p| p.packages)
            .unwrap_or_default())
    }

    /// Get the packages in effect for a profile: its own plus those inherited from its
    /// ancestors (child wins on name + manager). Common packages are already
    /// merged in as the lowest layer — do not append [`Self::get_common_packages`]
    /// to the result, or common packages are double-counted.
    ///
    /// Use this for read and install paths. Editing paths (`add`, `remove`) keep using
    /// [`Self::get_packages`] because they only ever change the profile's own list.
    pub fn get_resolved_packages(repo_path: &Path, profile_name: &str) -> Result<Vec<Package>> {
        let manifest = ProfileManifest::load_or_backfill(repo_path)?;
        manifest.resolve_packages(profile_name)
    }

    /// The packages a profile gets from its ancestors: the resolved list minus the
    /// profile's own packages and the common packages, matched on name + manager
    /// (the key [`ProfileManifest::resolve_packages`] merges on).
    ///
    /// Common packages are NOT included: callers that show them in a separate
    /// section (the TUI) must not double-count them. A package the profile owns
    /// itself — including an override of an ancestor's package — is not inherited.
    ///
    /// A profile that is not in the manifest has no ancestors, so it inherits
    /// nothing: the result is empty, not an error.
    pub fn get_inherited_packages(repo_path: &Path, profile_name: &str) -> Result<Vec<Package>> {
        let manifest = ProfileManifest::load_or_backfill(repo_path)?;
        if !manifest.has_profile(profile_name) {
            return Ok(Vec::new());
        }
        let resolved = manifest.resolve_packages(profile_name)?;

        let own = manifest
            .profiles
            .iter()
            .find(|p| p.name == profile_name)
            .map(|p| &p.packages)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let same = |a: &Package, list: &[Package]| {
            list.iter()
                .any(|p| p.name == a.name && p.manager == a.manager)
        };

        Ok(resolved
            .into_iter()
            .filter(|p| !same(p, own) && !same(p, &manifest.common.packages))
            .collect())
    }

    /// Get common packages shared across all profiles.
    pub fn get_common_packages(repo_path: &Path) -> Result<Vec<Package>> {
        let manifest = ProfileManifest::load_or_backfill(repo_path)?;
        Ok(manifest.common.packages)
    }

    /// Add a package to the common section.
    ///
    /// Returns the updated list of common packages.
    pub fn add_common_package(repo_path: &Path, package: Package) -> Result<Vec<Package>> {
        info!("Adding common package: {}", package.name);
        let mut manifest = ProfileManifest::load_or_backfill(repo_path)?;
        Self::check_name_available(
            &manifest,
            PackageScope::Common,
            &package.name,
            &package.manager,
            None,
        )?;
        let name = package.name.clone();
        if !manifest.add_common_package(package) {
            return Err(anyhow::anyhow!(
                "Package '{name}' is already defined in common"
            ));
        }
        let packages = manifest.common.packages.clone();
        manifest.save(repo_path)?;
        Ok(packages)
    }

    /// Update a common package by index.
    ///
    /// Returns the updated list of common packages.
    pub fn update_common_package(
        repo_path: &Path,
        index: usize,
        package: Package,
    ) -> Result<Vec<Package>> {
        let mut manifest = ProfileManifest::load_or_backfill(repo_path)?;
        if index < manifest.common.packages.len() {
            Self::check_name_available(
                &manifest,
                PackageScope::Common,
                &package.name,
                &package.manager,
                Some(index),
            )?;
            let old_name = manifest.common.packages[index].name.clone();
            info!("Updating common package: {} -> {}", old_name, package.name);
            manifest.common.packages[index] = package;
            // `ProfileManifest::load` sorts by name; keep the returned list (and the screen's
            // copy of it) in the same order so later index-based calls address the same package.
            manifest.common.packages.sort_by(|a, b| a.name.cmp(&b.name));
            let packages = manifest.common.packages.clone();
            manifest.save(repo_path)?;
            Ok(packages)
        } else {
            Err(anyhow::anyhow!(
                "Common package index {} out of bounds ({} packages)",
                index,
                manifest.common.packages.len()
            ))
        }
    }

    /// Delete a common package by index.
    ///
    /// Returns the updated list of common packages.
    pub fn delete_common_package(repo_path: &Path, index: usize) -> Result<Vec<Package>> {
        let mut manifest = ProfileManifest::load_or_backfill(repo_path)?;
        if index < manifest.common.packages.len() {
            let name = manifest.common.packages[index].name.clone();
            info!("Deleting common package: {} (index: {})", name, index);
            manifest.common.packages.remove(index);
            let packages = manifest.common.packages.clone();
            manifest.save(repo_path)?;
            Ok(packages)
        } else {
            Err(anyhow::anyhow!(
                "Common package index {} out of bounds ({} packages)",
                index,
                manifest.common.packages.len()
            ))
        }
    }

    /// Move a package from a profile to the common section.
    ///
    /// The move is checked against the single name-uniqueness rule (see
    /// [`Self::check_name_available`]) before anything is written: the check runs
    /// on the state the move would produce, so the package cannot clash with its
    /// own entry in either list.
    ///
    /// Returns `(common_packages, profile_packages)` after the move.
    pub fn move_package_to_common(
        repo_path: &Path,
        profile: &str,
        index: usize,
    ) -> Result<(Vec<Package>, Vec<Package>)> {
        let mut manifest = ProfileManifest::load_or_backfill(repo_path)?;

        // Resolve the package first; the error messages match the manifest method
        // below so existing callers see the same failures.
        let package = manifest
            .profiles
            .iter()
            .find(|p| p.name == profile)
            .ok_or_else(|| anyhow::anyhow!("Profile '{profile}' not found in manifest"))?
            .packages
            .get(index)
            .cloned()
            .ok_or_else(|| {
                anyhow::anyhow!("Package index {index} out of bounds in profile '{profile}'")
            })?;

        // Probe state: the manifest as it will look after the move (package out
        // of the profile's list). Checking the real manifest before the move
        // would clash with the package's own source entry; checking after the
        // move would clash with its own destination entry.
        let mut probe = manifest.clone();
        if let Some(p) = probe.profiles.iter_mut().find(|p| p.name == profile) {
            p.packages.remove(index);
        }
        Self::check_name_available(
            &probe,
            PackageScope::Common,
            &package.name,
            &package.manager,
            None,
        )?;

        manifest.move_package_to_common(profile, index)?;
        manifest.save(repo_path)?;
        let common = manifest.common.packages.clone();
        let profile_pkgs = manifest
            .profiles
            .iter()
            .find(|p| p.name == profile)
            .map(|p| p.packages.clone())
            .unwrap_or_default();
        Ok((common, profile_pkgs))
    }

    /// Move a package from the common section to a profile.
    ///
    /// The move is checked against the single name-uniqueness rule (see
    /// [`Self::check_name_available`]) before anything is written: the check runs
    /// on the state the move would produce, so the package cannot clash with its
    /// own entry in either list.
    ///
    /// Returns `(common_packages, profile_packages)` after the move.
    pub fn move_package_from_common(
        repo_path: &Path,
        profile: &str,
        index: usize,
    ) -> Result<(Vec<Package>, Vec<Package>)> {
        let mut manifest = ProfileManifest::load_or_backfill(repo_path)?;

        // Same checks, same order and messages as the manifest method below.
        if index >= manifest.common.packages.len() {
            return Err(anyhow::anyhow!(
                "Common package index {index} out of bounds"
            ));
        }
        if !manifest.has_profile(profile) {
            return Err(anyhow::anyhow!("Profile '{profile}' not found in manifest"));
        }
        let package = manifest.common.packages[index].clone();

        // Probe state: the manifest as it will look after the move (package out
        // of common), so the rule can run without the package clashing with its
        // own source entry.
        let mut probe = manifest.clone();
        probe.common.packages.remove(index);
        Self::check_name_available(
            &probe,
            PackageScope::Profile(profile),
            &package.name,
            &package.manager,
            None,
        )?;

        manifest.move_package_from_common_by_index(profile, index)?;
        manifest.save(repo_path)?;
        let common = manifest.common.packages.clone();
        let profile_pkgs = manifest
            .profiles
            .iter()
            .find(|p| p.name == profile)
            .map(|p| p.packages.clone())
            .unwrap_or_default();
        Ok((common, profile_pkgs))
    }

    /// Get the install command builder for a package.
    ///
    /// # Arguments
    ///
    /// * `package` - The package to get the install command for.
    ///
    /// # Returns
    ///
    /// A Command ready to execute.
    #[must_use]
    pub fn get_install_command(package: &Package) -> Command {
        PackageManagerImpl::get_install_command_builder(package)
    }

    /// Start installing a package (async operation).
    ///
    /// Note: This starts an installation process. Use `PackageInstaller::start_install`
    /// for the full async installation flow.
    ///
    /// # Arguments
    ///
    /// * `package` - The package to install.
    ///
    /// # Returns
    ///
    /// Result with installation handle.
    pub fn start_install(
        package: &Package,
    ) -> Result<crate::utils::package_installer::InstallationHandle> {
        PackageInstaller::start_install(package)
    }
}

#[cfg(test)]
mod tests {
    use super::PackageCreationParams;
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_validate_package_empty_name() {
        let result = PackageService::validate_package(
            "",
            "binary",
            false,
            "package",
            "",
            Some(&PackageManager::Brew),
        );
        assert!(!result.is_valid);
        assert!(result.error_message.unwrap().contains("Name"));
    }

    #[test]
    fn test_validate_package_empty_binary() {
        let result = PackageService::validate_package(
            "name",
            "",
            false,
            "package",
            "",
            Some(&PackageManager::Brew),
        );
        assert!(!result.is_valid);
        assert!(result.error_message.unwrap().contains("Binary"));
    }

    #[test]
    fn test_validate_custom_package_no_install_command() {
        let result = PackageService::validate_package(
            "name",
            "binary",
            true,
            "",
            "",
            Some(&PackageManager::Custom),
        );
        assert!(!result.is_valid);
        assert!(result.error_message.unwrap().contains("Install command"));
    }

    #[test]
    fn test_validate_managed_package_no_package_name() {
        let result = PackageService::validate_package(
            "name",
            "binary",
            false,
            "",
            "",
            Some(&PackageManager::Brew),
        );
        assert!(!result.is_valid);
        assert!(result.error_message.unwrap().contains("Package name"));
    }

    #[test]
    fn test_validate_valid_managed_package() {
        let result = PackageService::validate_package(
            "Git",
            "git",
            false,
            "git",
            "",
            Some(&PackageManager::Brew),
        );
        assert!(result.is_valid);
        assert!(result.error_message.is_none());
    }

    #[test]
    fn test_create_package() {
        let package = PackageService::create_package(PackageCreationParams {
            name: "Git",
            description: "Version control",
            manager: PackageManager::Brew,
            is_custom: false,
            package_name: "git",
            binary_name: "git",
            install_command: "",
            existence_check: "",
            manager_check: "",
        });
        assert_eq!(package.name, "Git");
        assert_eq!(package.description, Some("Version control".to_string()));
        assert_eq!(package.binary_name, "git");
        assert_eq!(package.package_name, Some("git".to_string()));
        assert!(package.install_command.is_none());
    }

    fn make_test_package(name: &str) -> Package {
        Package {
            name: name.to_string(),
            description: None,
            manager: PackageManager::Brew,
            package_name: Some(name.to_string()),
            binary_name: name.to_string(),
            install_command: None,
            existence_check: None,
            manager_check: None,
        }
    }

    #[test]
    fn test_add_common_package_to_manifest() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        let packages =
            PackageService::add_common_package(repo_path, make_test_package("git")).unwrap();
        assert_eq!(packages.len(), 1);
        assert_eq!(packages[0].name, "git");

        // Verify persisted to disk
        let reloaded = PackageService::get_common_packages(repo_path).unwrap();
        assert_eq!(reloaded.len(), 1);
    }

    #[test]
    fn test_delete_common_package() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        PackageService::add_common_package(repo_path, make_test_package("git")).unwrap();
        let packages = PackageService::delete_common_package(repo_path, 0).unwrap();
        assert!(packages.is_empty());
    }

    #[test]
    fn test_update_common_package() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        PackageService::add_common_package(repo_path, make_test_package("git")).unwrap();
        let mut updated = make_test_package("git");
        updated.description = Some("Version control".to_string());
        let packages = PackageService::update_common_package(repo_path, 0, updated).unwrap();
        assert_eq!(packages[0].description, Some("Version control".to_string()));
    }

    #[test]
    fn test_duplicate_common_package_not_added() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        PackageService::add_common_package(repo_path, make_test_package("git")).unwrap();
        let result = PackageService::add_common_package(repo_path, make_test_package("git"));
        assert!(
            result.is_err(),
            "Duplicate name must be reported, not dropped"
        );
        assert_eq!(
            PackageService::get_common_packages(repo_path)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn test_update_common_package_keeps_list_sorted_for_index_addressing() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        for name in ["aa", "bb", "cc"] {
            PackageService::add_common_package(repo_path, make_test_package(name)).unwrap();
        }
        // Rename the first entry so that it sorts last.
        let packages =
            PackageService::update_common_package(repo_path, 0, make_test_package("zz")).unwrap();
        let names: Vec<_> = packages.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["bb", "cc", "zz"]);

        // Index 2 as seen by the caller must be the same package the service reloads.
        let remaining = PackageService::delete_common_package(repo_path, 2).unwrap();
        let names: Vec<_> = remaining.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["bb", "cc"]);
    }

    // ---- name collision rule ----

    fn make_pkg_with(name: &str, manager: PackageManager) -> Package {
        let mut p = make_test_package(name);
        p.manager = manager;
        p
    }

    /// base <- work <- laptop, plus an unrelated `other` profile.
    fn repo_with_chain() -> TempDir {
        let temp_dir = TempDir::new().unwrap();
        let mut manifest = ProfileManifest::default();
        manifest.add_profile("base".to_string(), None);
        manifest.add_profile_with_inherits("work".to_string(), None, Some("base".to_string()));
        manifest.add_profile_with_inherits("laptop".to_string(), None, Some("work".to_string()));
        manifest.add_profile("other".to_string(), None);
        manifest.save(temp_dir.path()).unwrap();
        temp_dir
    }

    fn err_text<T>(r: Result<T>) -> String {
        format!("{}", r.err().expect("expected an error"))
    }

    #[test]
    fn test_add_profile_package_rejected_when_in_common() {
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_common_package(repo, make_pkg_with("git", PackageManager::Brew))
            .unwrap();
        // Different manager, same name: the exact scenario from the bug report.
        let msg = err_text(PackageService::add_package(
            repo,
            "work",
            make_pkg_with("git", PackageManager::Apt),
        ));
        assert!(msg.contains("already defined in common"), "{msg}");
        assert!(PackageService::get_packages(repo, "work")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn test_add_common_package_rejected_when_in_any_profile() {
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_package(repo, "other", make_test_package("git")).unwrap();
        let msg = err_text(PackageService::add_common_package(
            repo,
            make_pkg_with("git", PackageManager::Apt),
        ));
        assert!(msg.contains("in profile 'other'"), "{msg}");
        assert!(PackageService::get_common_packages(repo)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn test_add_profile_package_rejected_same_scope() {
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_package(repo, "work", make_test_package("git")).unwrap();
        let msg = err_text(PackageService::add_package(
            repo,
            "work",
            make_pkg_with("git", PackageManager::Apt),
        ));
        assert!(msg.contains("in profile 'work'"), "{msg}");
    }

    #[test]
    fn test_add_rejected_when_inherited_with_different_manager() {
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_package(repo, "base", make_pkg_with("git", PackageManager::Brew))
            .unwrap();
        // Direct child and grandchild both see base's package.
        for profile in ["work", "laptop"] {
            let msg = err_text(PackageService::add_package(
                repo,
                profile,
                make_pkg_with("git", PackageManager::Apt),
            ));
            assert!(msg.contains("inherited from 'base'"), "{msg}");
        }
    }

    #[test]
    fn test_add_allowed_as_override_of_inherited_same_manager() {
        // Child-wins override on (name, manager) is the documented inheritance feature.
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_package(repo, "base", make_pkg_with("git", PackageManager::Brew))
            .unwrap();
        let mut over = make_pkg_with("git", PackageManager::Brew);
        over.description = Some("child override".to_string());
        PackageService::add_package(repo, "laptop", over).unwrap();
        let manifest = ProfileManifest::load_or_backfill(repo).unwrap();
        let resolved = manifest.resolve_packages("laptop").unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].description.as_deref(), Some("child override"));
    }

    #[test]
    fn test_get_resolved_packages_includes_inherited_but_get_packages_does_not() {
        // `laptop` inherits `work`, which inherits `base`; `laptop` has no packages of its own.
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_package(repo, "base", make_test_package("git")).unwrap();
        PackageService::add_package(repo, "work", make_test_package("curl")).unwrap();

        assert!(PackageService::get_packages(repo, "laptop")
            .unwrap()
            .is_empty());

        let names: Vec<String> = PackageService::get_resolved_packages(repo, "laptop")
            .unwrap()
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(names, vec!["curl".to_string(), "git".to_string()]);
    }

    #[test]
    fn test_get_resolved_packages_includes_common() {
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_common_package(repo, make_test_package("rclone")).unwrap();
        PackageService::add_package(repo, "work", make_test_package("curl")).unwrap();

        let names = |profile: &str| -> Vec<String> {
            PackageService::get_resolved_packages(repo, profile)
                .unwrap()
                .into_iter()
                .map(|p| p.name)
                .collect()
        };
        assert_eq!(
            names("laptop"),
            vec!["curl".to_string(), "rclone".to_string()]
        );
        assert_eq!(names("other"), vec!["rclone".to_string()]);
    }

    #[test]
    fn test_add_allowed_across_unrelated_profiles_and_new_names() {
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_package(repo, "work", make_test_package("git")).unwrap();
        // Sibling branch does not see work's packages.
        PackageService::add_package(repo, "other", make_pkg_with("git", PackageManager::Apt))
            .unwrap();
        PackageService::add_common_package(repo, make_test_package("curl")).unwrap();
    }

    #[test]
    fn test_update_profile_package_in_place_does_not_clash_with_itself() {
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_package(repo, "work", make_test_package("git")).unwrap();
        let mut edited = make_test_package("git");
        edited.description = Some("edited".to_string());
        let pkgs = PackageService::update_package(repo, "work", 0, edited).unwrap();
        assert_eq!(pkgs[0].description.as_deref(), Some("edited"));
    }

    #[test]
    fn test_update_profile_package_rename_rejected() {
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_common_package(repo, make_test_package("curl")).unwrap();
        PackageService::add_package(repo, "base", make_test_package("jq")).unwrap();
        PackageService::add_package(repo, "work", make_test_package("git")).unwrap();
        PackageService::add_package(repo, "work", make_test_package("zsh")).unwrap();

        // onto common
        let msg = err_text(PackageService::update_package(
            repo,
            "work",
            0,
            make_test_package("curl"),
        ));
        assert!(msg.contains("already defined in common"), "{msg}");
        // onto a sibling in the same profile
        let msg = err_text(PackageService::update_package(
            repo,
            "work",
            0,
            make_test_package("zsh"),
        ));
        assert!(msg.contains("in profile 'work'"), "{msg}");
        // onto an inherited package with a different manager
        let msg = err_text(PackageService::update_package(
            repo,
            "work",
            0,
            make_pkg_with("jq", PackageManager::Apt),
        ));
        assert!(msg.contains("inherited from 'base'"), "{msg}");
        // nothing was written
        let names: Vec<_> = PackageService::get_packages(repo, "work")
            .unwrap()
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(names, ["git", "zsh"]);
    }

    #[test]
    fn test_update_profile_package_rename_onto_inherited_same_manager_allowed() {
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_package(repo, "base", make_test_package("jq")).unwrap();
        PackageService::add_package(repo, "work", make_test_package("git")).unwrap();
        let pkgs =
            PackageService::update_package(repo, "work", 0, make_test_package("jq")).unwrap();
        assert_eq!(pkgs[0].name, "jq");
    }

    #[test]
    fn test_update_common_package_rename_rejected() {
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_common_package(repo, make_test_package("aa")).unwrap();
        PackageService::add_common_package(repo, make_test_package("bb")).unwrap();
        PackageService::add_package(repo, "work", make_test_package("git")).unwrap();

        // onto another common package
        let msg = err_text(PackageService::update_common_package(
            repo,
            0,
            make_test_package("bb"),
        ));
        assert!(msg.contains("already defined in common"), "{msg}");
        // onto a profile package
        let msg = err_text(PackageService::update_common_package(
            repo,
            0,
            make_test_package("git"),
        ));
        assert!(msg.contains("in profile 'work'"), "{msg}");
        // in-place edit of the same name is fine
        let mut same = make_test_package("aa");
        same.description = Some("d".to_string());
        PackageService::update_common_package(repo, 0, same).unwrap();
    }

    #[test]
    fn test_update_out_of_bounds_and_missing_profile_keep_their_errors() {
        let dir = repo_with_chain();
        let repo = dir.path();
        let msg = err_text(PackageService::update_package(
            repo,
            "work",
            3,
            make_test_package("git"),
        ));
        assert!(msg.contains("out of bounds"), "{msg}");
        let msg = err_text(PackageService::add_package(
            repo,
            "ghost",
            make_test_package("git"),
        ));
        assert!(msg.contains("Profile 'ghost' not found"), "{msg}");
    }

    // ---- pre-existing clashes stay editable ----

    /// Hand-build a manifest that already violates the rule (as if written before it existed).
    fn repo_with_preexisting_clashes() -> TempDir {
        let dir = repo_with_chain();
        let mut manifest = ProfileManifest::load_or_backfill(dir.path()).unwrap();
        manifest
            .common
            .packages
            .push(make_pkg_with("git", PackageManager::Brew));
        for (profile, pkg) in [
            ("work", make_pkg_with("git", PackageManager::Apt)),
            ("base", make_pkg_with("jq", PackageManager::Brew)),
            ("laptop", make_pkg_with("jq", PackageManager::Apt)),
        ] {
            manifest
                .profiles
                .iter_mut()
                .find(|p| p.name == profile)
                .unwrap()
                .packages
                .push(pkg);
        }
        manifest.save(dir.path()).unwrap();
        dir
    }

    #[test]
    fn test_description_only_edit_of_preexisting_clash_succeeds() {
        let dir = repo_with_preexisting_clashes();
        let repo = dir.path();

        // Profile package clashing with common.
        let mut edited = make_pkg_with("git", PackageManager::Apt);
        edited.description = Some("edited".to_string());
        let pkgs = PackageService::update_package(repo, "work", 0, edited).unwrap();
        assert_eq!(pkgs[0].description.as_deref(), Some("edited"));

        // Profile package clashing with an ancestor (different manager).
        let mut edited = make_pkg_with("jq", PackageManager::Apt);
        edited.description = Some("edited".to_string());
        PackageService::update_package(repo, "laptop", 0, edited).unwrap();

        // Common package clashing with profile packages.
        let mut edited = make_pkg_with("git", PackageManager::Brew);
        edited.description = Some("edited".to_string());
        let pkgs = PackageService::update_common_package(repo, 0, edited).unwrap();
        assert_eq!(pkgs[0].description.as_deref(), Some("edited"));
    }

    #[test]
    fn test_rename_or_manager_change_of_preexisting_clash_still_checked() {
        let dir = repo_with_preexisting_clashes();
        let repo = dir.path();

        // Renaming a package in `work` (index 0 = git/apt) into a common name fails...
        PackageService::add_common_package(repo, make_test_package("curl")).unwrap();
        let msg = err_text(PackageService::update_package(
            repo,
            "work",
            0,
            make_pkg_with("curl", PackageManager::Apt),
        ));
        assert!(msg.contains("already defined in common"), "{msg}");

        // ...and so does renaming into an inherited name with a different manager.
        let msg = err_text(PackageService::update_package(
            repo,
            "work",
            0,
            make_pkg_with("jq", PackageManager::Apt),
        ));
        assert!(msg.contains("inherited from 'base'"), "{msg}");

        // A manager-only change of a clashing package is not an "unchanged" edit.
        let msg = err_text(PackageService::update_package(
            repo,
            "work",
            0,
            make_pkg_with("git", PackageManager::Cargo),
        ));
        assert!(msg.contains("already defined in common"), "{msg}");

        // Common: renaming into a profile package's name fails.
        let msg = err_text(PackageService::update_common_package(
            repo,
            0,
            make_pkg_with("jq", PackageManager::Brew),
        ));
        assert!(msg.contains("in profile 'base'"), "{msg}");
    }

    // ---- descendant check ----

    #[test]
    fn test_add_to_parent_rejected_when_descendant_has_different_manager() {
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_package(repo, "work", make_pkg_with("git", PackageManager::Apt))
            .unwrap();
        let msg = err_text(PackageService::add_package(
            repo,
            "base",
            make_pkg_with("git", PackageManager::Brew),
        ));
        assert!(
            msg.contains("already defined in descendant profile 'work' with a different manager"),
            "{msg}"
        );
        assert!(PackageService::get_packages(repo, "base")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn test_add_to_ancestors_rejected_when_grandchild_has_different_manager() {
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_package(repo, "laptop", make_pkg_with("git", PackageManager::Apt))
            .unwrap();
        // Grandparent: the grandchild is a transitive descendant.
        let msg = err_text(PackageService::add_package(
            repo,
            "base",
            make_pkg_with("git", PackageManager::Brew),
        ));
        assert!(
            msg.contains("already defined in descendant profile 'laptop' with a different manager"),
            "{msg}"
        );
        // Parent: the grandchild is a direct descendant.
        let msg = err_text(PackageService::add_package(
            repo,
            "work",
            make_pkg_with("git", PackageManager::Brew),
        ));
        assert!(msg.contains("descendant profile 'laptop'"), "{msg}");
    }

    #[test]
    fn test_add_to_parent_allowed_when_descendant_overrides_with_same_manager() {
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_package(repo, "laptop", make_pkg_with("git", PackageManager::Brew))
            .unwrap();
        PackageService::add_package(repo, "base", make_pkg_with("git", PackageManager::Brew))
            .unwrap();
        let manifest = ProfileManifest::load_or_backfill(repo).unwrap();
        assert_eq!(manifest.resolve_packages("laptop").unwrap().len(), 1);
    }

    #[test]
    fn test_descendant_check_ignores_unrelated_profiles() {
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_package(repo, "other", make_pkg_with("git", PackageManager::Apt))
            .unwrap();
        PackageService::add_package(repo, "base", make_pkg_with("git", PackageManager::Brew))
            .unwrap();
    }

    #[test]
    fn test_update_parent_package_manager_change_rejected_by_descendant() {
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_package(repo, "base", make_pkg_with("git", PackageManager::Brew))
            .unwrap();
        PackageService::add_package(repo, "laptop", make_pkg_with("git", PackageManager::Brew))
            .unwrap();
        // Changing the parent's manager would leave the grandchild's override as a second entry.
        let msg = err_text(PackageService::update_package(
            repo,
            "base",
            0,
            make_pkg_with("git", PackageManager::Apt),
        ));
        assert!(msg.contains("descendant profile 'laptop'"), "{msg}");
        // A description-only edit is unaffected.
        let mut edited = make_pkg_with("git", PackageManager::Brew);
        edited.description = Some("d".to_string());
        PackageService::update_package(repo, "base", 0, edited).unwrap();
    }

    #[test]
    fn test_descendants_helper_is_transitive_and_cycle_safe() {
        let dir = repo_with_chain();
        let mut manifest = ProfileManifest::load_or_backfill(dir.path()).unwrap();
        assert_eq!(
            PackageService::descendants(&manifest, "base"),
            ["work", "laptop"]
        );
        assert!(
            PackageService::descendants(&manifest, "laptop").is_empty(),
            "laptop has no descendants"
        );
        // A hand-edited cycle must terminate.
        manifest
            .profiles
            .iter_mut()
            .find(|p| p.name == "base")
            .unwrap()
            .inherits = Some("laptop".to_string());
        assert_eq!(
            PackageService::descendants(&manifest, "base"),
            ["work", "laptop"]
        );
    }

    #[test]
    fn test_get_inherited_packages_excludes_own_and_common() {
        let dir = repo_with_chain();
        let repo = dir.path();
        // base: git/brew, work: curl/brew, common: rclone/brew,
        // laptop: git/brew (an override of base's git with the same manager).
        PackageService::add_package(repo, "base", make_test_package("git")).unwrap();
        PackageService::add_package(repo, "work", make_test_package("curl")).unwrap();
        PackageService::add_common_package(repo, make_test_package("rclone")).unwrap();
        PackageService::add_package(repo, "laptop", make_test_package("git")).unwrap();

        let names = |profile: &str| -> Vec<String> {
            PackageService::get_inherited_packages(repo, profile)
                .unwrap()
                .into_iter()
                .map(|p| p.name)
                .collect()
        };
        // laptop's own git covers the inherited one; curl comes from work;
        // rclone is common and must not be double-counted.
        assert_eq!(names("laptop"), vec!["curl".to_string()]);
        // work inherits only base's git.
        assert_eq!(names("work"), vec!["git".to_string()]);
        // other has no ancestors.
        assert!(
            names("other").is_empty(),
            "other has no ancestors, got {:?}",
            names("other")
        );
        // A profile not in the manifest has no ancestors: empty, not an error.
        assert!(PackageService::get_inherited_packages(repo, "ghost")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn test_get_inherited_packages_keeps_same_name_different_manager() {
        // Pre-existing clash (hand-built): base has git/brew, laptop has git/apt.
        // The resolved list keeps both entries; only base's is inherited.
        let dir = repo_with_chain();
        let repo = dir.path();
        let mut manifest = ProfileManifest::load_or_backfill(repo).unwrap();
        manifest
            .profiles
            .iter_mut()
            .find(|p| p.name == "base")
            .unwrap()
            .packages
            .push(make_pkg_with("git", PackageManager::Brew));
        manifest
            .profiles
            .iter_mut()
            .find(|p| p.name == "laptop")
            .unwrap()
            .packages
            .push(make_pkg_with("git", PackageManager::Apt));
        manifest.save(repo).unwrap();

        let inherited = PackageService::get_inherited_packages(repo, "laptop").unwrap();
        assert_eq!(inherited.len(), 1);
        assert_eq!(inherited[0].name, "git");
        assert_eq!(inherited[0].manager, PackageManager::Brew);
    }

    // ---- moves go through the name rule ----

    #[test]
    fn test_move_to_common_rejected_when_another_profile_has_the_name() {
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_package(repo, "work", make_test_package("git")).unwrap();
        // Unrelated profiles may both define `git` — but moving one into common
        // would create the clash `add_common_package` rejects.
        PackageService::add_package(repo, "other", make_pkg_with("git", PackageManager::Apt))
            .unwrap();

        let msg = err_text(PackageService::move_package_to_common(repo, "work", 0));
        assert!(msg.contains("already defined in profile 'other'"), "{msg}");

        // Nothing changed on disk.
        assert!(PackageService::get_common_packages(repo)
            .unwrap()
            .is_empty());
        let names: Vec<_> = PackageService::get_packages(repo, "work")
            .unwrap()
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(names, ["git"]);
    }

    #[test]
    fn test_move_to_common_succeeds_without_a_clash() {
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_package(repo, "work", make_test_package("git")).unwrap();

        let (common, profile) = PackageService::move_package_to_common(repo, "work", 0).unwrap();
        assert_eq!(common.len(), 1);
        assert_eq!(common[0].name, "git");
        assert!(profile.is_empty());

        // The moved package now guards every profile's own list.
        let msg = err_text(PackageService::add_package(
            repo,
            "other",
            make_test_package("git"),
        ));
        assert!(msg.contains("already defined in common"), "{msg}");
    }

    #[test]
    fn test_move_from_common_rejected_when_inherited_with_different_manager() {
        // Pre-existing clash state (hand-built, as if written before the rule):
        // common has git/brew and base (work's ancestor) has git/apt. Moving
        // common's git into work would leave work's resolved list with both.
        let dir = repo_with_chain();
        let repo = dir.path();
        let mut manifest = ProfileManifest::load_or_backfill(repo).unwrap();
        manifest
            .common
            .packages
            .push(make_pkg_with("git", PackageManager::Brew));
        manifest
            .profiles
            .iter_mut()
            .find(|p| p.name == "base")
            .unwrap()
            .packages
            .push(make_pkg_with("git", PackageManager::Apt));
        manifest.save(repo).unwrap();

        let msg = err_text(PackageService::move_package_from_common(repo, "work", 0));
        assert!(msg.contains("inherited from 'base'"), "{msg}");

        // Nothing changed on disk.
        assert_eq!(PackageService::get_common_packages(repo).unwrap().len(), 1);
        assert!(PackageService::get_packages(repo, "work")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn test_move_from_common_succeeds_without_a_clash() {
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_common_package(repo, make_test_package("curl")).unwrap();

        let (common, profile) = PackageService::move_package_from_common(repo, "work", 0).unwrap();
        assert!(common.is_empty());
        assert_eq!(profile.len(), 1);
        assert_eq!(profile[0].name, "curl");
    }

    #[test]
    fn test_move_errors_keep_their_existing_messages() {
        let dir = repo_with_chain();
        let repo = dir.path();
        let msg = err_text(PackageService::move_package_to_common(repo, "ghost", 0));
        assert!(
            msg.contains("Profile 'ghost' not found in manifest"),
            "{msg}"
        );
        let msg = err_text(PackageService::move_package_to_common(repo, "work", 3));
        assert!(
            msg.contains("Package index 3 out of bounds in profile 'work'"),
            "{msg}"
        );

        // The from-common move checks the index first, then the profile.
        PackageService::add_common_package(repo, make_test_package("curl")).unwrap();
        let msg = err_text(PackageService::move_package_from_common(repo, "work", 3));
        assert!(
            msg.contains("Common package index 3 out of bounds"),
            "{msg}"
        );
        let msg = err_text(PackageService::move_package_from_common(repo, "ghost", 0));
        assert!(
            msg.contains("Profile 'ghost' not found in manifest"),
            "{msg}"
        );
    }

    // ---- area-3 F3: the move wrappers enforce the name-uniqueness rule ----
    // Kept alongside the #16 move tests: they passed unchanged against #16's
    // implementation during the merge resolution.

    fn package_index_in(repo: &Path, profile: &str, name: &str) -> usize {
        let manifest = ProfileManifest::load_or_backfill(repo).unwrap();
        manifest
            .profiles
            .iter()
            .find(|p| p.name == profile)
            .unwrap()
            .packages
            .iter()
            .position(|p| p.name == name)
            .unwrap()
    }

    #[test]
    fn test_move_to_common_rejected_when_other_profile_defines_the_name() {
        let dir = repo_with_chain();
        let repo = dir.path();
        // `other` and `work` both define git; common is empty. Moving work's
        // git to common would make it visible to `other` as a second entry.
        PackageService::add_package(repo, "other", make_test_package("git")).unwrap();
        PackageService::add_package(repo, "work", make_test_package("git")).unwrap();
        let index = package_index_in(repo, "work", "git");

        let msg = err_text(PackageService::move_package_to_common(repo, "work", index));
        assert!(msg.contains("already defined"), "{msg}");
        // Nothing moved: both sides keep their entry.
        assert_eq!(PackageService::get_packages(repo, "work").unwrap().len(), 1);
        assert!(PackageService::get_packages(repo, "other")
            .unwrap()
            .iter()
            .any(|p| p.name == "git"));
        assert!(PackageService::get_common_packages(repo)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn test_move_to_common_allowed_when_only_source_profile_defines_the_name() {
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_package(repo, "work", make_test_package("git")).unwrap();
        let index = package_index_in(repo, "work", "git");

        // The source profile's own copy moves away, so it cannot clash with itself.
        PackageService::move_package_to_common(repo, "work", index).unwrap();

        assert_eq!(PackageService::get_common_packages(repo).unwrap().len(), 1);
        assert!(PackageService::get_packages(repo, "work")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn test_move_from_common_rejected_when_inherited_name_clashes_with_different_manager() {
        let dir = repo_with_chain();
        let repo = dir.path();
        // Hand-built state the add paths would refuse: base defines git/brew
        // while common holds git/apt.
        let mut manifest = ProfileManifest::load_or_backfill(repo).unwrap();
        manifest
            .profiles
            .iter_mut()
            .find(|p| p.name == "base")
            .unwrap()
            .packages
            .push(make_pkg_with("git", PackageManager::Brew));
        manifest
            .common
            .packages
            .push(make_pkg_with("git", PackageManager::Apt));
        manifest.save(repo).unwrap();

        // Moving git/apt from common into `work` would leave work resolving
        // both entries (same name, different manager).
        let msg = err_text(PackageService::move_package_from_common(repo, "work", 0));
        assert!(msg.contains("inherited from 'base'"), "{msg}");
        // Nothing moved.
        assert_eq!(PackageService::get_common_packages(repo).unwrap().len(), 1);
        assert!(PackageService::get_packages(repo, "work")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn test_move_from_common_allowed_when_name_is_unique() {
        let dir = repo_with_chain();
        let repo = dir.path();
        PackageService::add_common_package(repo, make_test_package("git")).unwrap();

        PackageService::move_package_from_common(repo, "work", 0).unwrap();

        assert!(PackageService::get_common_packages(repo)
            .unwrap()
            .is_empty());
        assert_eq!(PackageService::get_packages(repo, "work").unwrap().len(), 1);
    }
}
