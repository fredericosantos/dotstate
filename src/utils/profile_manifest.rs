use anyhow::{Context, Result};
use crate::utils::profile_validation::validate_profile_name;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Current version of the manifest file format.
/// Increment this when making breaking changes to the schema.
///
/// A build refuses to load or overwrite a manifest whose version is newer than
/// this value (see `ensure_supported_version`), because serde would silently
/// drop any fields it does not know about on the next save.
///
/// History: v1 adds the version field, v2 adds profile inheritance, v3 adds
/// `[common] packages`.
const CURRENT_VERSION: u32 = 3;

/// Maximum inheritance chain depth to prevent runaway resolution.
const MAX_INHERITANCE_DEPTH: usize = 32;

/// A resolved file entry indicating where a file comes from after
/// walking the inheritance chain and merging with common files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedFile {
    /// Relative path from home directory (e.g. ".zshrc")
    pub relative_path: String,
    /// Which profile or "common" this file is sourced from.
    /// This determines the repo subdirectory: `<repo>/<source_profile>/<relative_path>`
    pub source_profile: String,
}

impl ResolvedFile {
    /// Convert a plain file list into resolved entries, all from the same profile.
    pub fn from_files(profile_name: &str, files: &[String]) -> Vec<Self> {
        files
            .iter()
            .map(|f| Self {
                relative_path: f.clone(),
                source_profile: profile_name.to_string(),
            })
            .collect()
    }
}

/// Package manager types
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum PackageManager {
    Brew,   // Homebrew (macOS/Linux)
    Apt,    // Advanced Package Tool (Debian/Ubuntu)
    Yum,    // Yellowdog Updater Modified (RHEL/CentOS)
    Dnf,    // Dandified Yum (Fedora)
    Pacman, // Arch Linux
    Snap,   // Snap packages
    Cargo,  // Rust packages
    Npm,    // Node.js packages
    Pip,    // Python packages (pip)
    Pip3,   // Python packages (pip3)
    Gem,    // Ruby gems
    Custom, // Custom install command
}

/// Package definition
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Package {
    /// Display name for the package
    pub name: String,
    /// Optional description (cached metadata, not required)
    #[serde(default)]
    pub description: Option<String>,
    /// Package manager type
    pub manager: PackageManager,
    /// Package name in the manager (e.g., "eza" for brew)
    /// None for custom packages
    #[serde(default)]
    pub package_name: Option<String>,
    /// Binary name to check for existence (cached, can be derived but stored for performance)
    /// For packages with multiple binaries, this is the primary one
    pub binary_name: String,
    /// Install command (only for custom packages, derived for managed packages)
    #[serde(default)]
    pub install_command: Option<String>,
    /// Command to check if package exists (optional for custom packages, derived for managed packages)
    /// If None or empty for custom packages, the system will perform a standard existence check
    /// derived from the binary name (checking if binary exists in PATH)
    #[serde(default)]
    pub existence_check: Option<String>,
    /// Optional manager-native check command (fallback when `binary_name` check fails)
    /// e.g., "brew list eza" or "dpkg -s git"
    #[serde(default)]
    pub manager_check: Option<String>,
}

/// Common section for files and packages shared across all profiles
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CommonSection {
    /// Files synced to all profiles (relative paths from home directory)
    #[serde(default)]
    pub synced_files: Vec<String>,
    /// Packages shared across all profiles
    #[serde(default)]
    pub packages: Vec<Package>,
}

/// Reserved profile names that cannot be used
pub const RESERVED_PROFILE_NAMES: &[&str] = &["common"];

/// Minimal view of the manifest used to read only the schema version.
#[derive(Deserialize)]
struct VersionProbe {
    #[serde(default)]
    version: u32,
}

/// Profile manifest stored in the repository root
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileManifest {
    /// Schema version for migration support. Missing = v0.
    #[serde(default)]
    pub version: u32,
    /// Common files shared across all profiles
    #[serde(default)]
    pub common: CommonSection,
    /// List of profile names
    #[serde(default)]
    pub profiles: Vec<ProfileInfo>,
}

impl Default for ProfileManifest {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            common: CommonSection::default(),
            profiles: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileInfo {
    /// Profile name (must match folder name)
    pub name: String,
    /// Optional description
    #[serde(default)]
    pub description: Option<String>,
    /// Optional parent profile name for single inheritance.
    /// When set, activating this profile also includes files (and packages)
    /// from the parent chain. The child's files take priority over the parent's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inherits: Option<String>,
    /// Files synced for this profile (relative paths from home directory)
    #[serde(default)]
    pub synced_files: Vec<String>,
    /// Packages/dependencies for this profile
    #[serde(default)]
    pub packages: Vec<Package>,
}

impl ProfileManifest {
    /// Get the path to the manifest file in the repo
    #[must_use]
    pub fn manifest_path(repo_path: &Path) -> PathBuf {
        repo_path.join(".dotstate-profiles.toml")
    }

    /// Load the manifest from the repository.
    /// Old manifest versions are migrated in memory; the file on disk is left
    /// untouched until the next `save()`.
    pub fn load(repo_path: &Path) -> Result<Self> {
        let manifest_path = Self::manifest_path(repo_path);

        if manifest_path.exists() {
            let content = std::fs::read_to_string(&manifest_path)
                .with_context(|| format!("Failed to read profile manifest: {manifest_path:?}"))?;
            let mut manifest: ProfileManifest =
                toml::from_str(&content).with_context(|| "Failed to parse profile manifest")?;

            // Refuse manifests written by a newer build: loading them would drop
            // unknown fields on the next save.
            Self::ensure_supported_version(manifest.version, &manifest_path)?;

            // Migrate in memory only. Loading must never write: `list`, `doctor` and
            // other read-only commands go through here, and the manifest is a tracked
            // file, so a silent rewrite shows up as an uncommitted change that
            // `dotstate sync` would then commit. The next `save()` persists the
            // current version.
            if manifest.version < CURRENT_VERSION {
                tracing::info!(
                    "Migrating manifest from v{} to v{} (in memory)",
                    manifest.version,
                    CURRENT_VERSION
                );
                manifest = Self::migrate(manifest)?;
            }

            // Sort synced_files alphabetically to ensure consistent ordering
            manifest.common.synced_files.sort();
            manifest.common.packages.sort_by(|a, b| a.name.cmp(&b.name));
            for profile in &mut manifest.profiles {
                profile.synced_files.sort();
            }

            Ok(manifest)
        } else {
            // Return empty manifest if file doesn't exist
            Ok(Self::default())
        }
    }

    /// Backfill manifest from existing profile folders in the repo
    /// This is useful for repos created before the manifest system was added
    pub fn backfill_from_repo(repo_path: &Path) -> Result<Self> {
        let mut manifest = Self::default();

        // Scan repo directory for profile folders
        // Profile folders are directories at the repo root that aren't .git or other system files
        if let Ok(entries) = std::fs::read_dir(repo_path) {
            for entry in entries.flatten() {
                let path = entry.path();

                // Skip if not a directory
                if !path.is_dir() {
                    continue;
                }

                let name = match path.file_name().and_then(|n| n.to_str()) {
                    Some(n) => n,
                    None => continue,
                };

                // Skip system directories
                if name.starts_with('.') || name == "target" || name == "node_modules" {
                    continue;
                }

                // Check if this looks like a profile/common folder (has files in it)
                if let Ok(dir_entries) = std::fs::read_dir(&path) {
                    let has_files = dir_entries.into_iter().next().is_some();
                    if has_files {
                        if name == "common" {
                            // This is the common folder - backfill common files
                            if let Ok(common_files) = Self::scan_folder_files(&path) {
                                manifest.common.synced_files = common_files;
                            }
                        } else {
                            // This looks like a profile folder. Admit it only if the
                            // create path would accept the name too, so backfilled
                            // manifests never hold names `validate_profile_name`
                            // rejects (reserved words, spaces, >50 chars, ...).
                            let existing: Vec<String> =
                                manifest.profiles.iter().map(|p| p.name.clone()).collect();
                            match validate_profile_name(name, &existing) {
                                Ok(()) => manifest.add_profile(name.to_string(), None),
                                Err(e) => {
                                    tracing::warn!(
                                        "Skipping folder '{name}' during manifest backfill: {e}"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }

        Ok(manifest)
    }

    /// Scan a folder for files (used during backfill)
    fn scan_folder_files(folder_path: &Path) -> Result<Vec<String>> {
        let mut files = Vec::new();
        Self::scan_folder_files_recursive(folder_path, folder_path, &mut files)?;
        files.sort();
        Ok(files)
    }

    /// Recursively scan folder for files
    fn scan_folder_files_recursive(
        base_path: &Path,
        current_path: &Path,
        files: &mut Vec<String>,
    ) -> Result<()> {
        if let Ok(entries) = std::fs::read_dir(current_path) {
            for entry in entries.flatten() {
                let path = entry.path();
                let relative = path
                    .strip_prefix(base_path)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .to_string();

                if path.is_dir() {
                    // Recurse into subdirectories
                    Self::scan_folder_files_recursive(base_path, &path, files)?;
                } else {
                    files.push(relative);
                }
            }
        }
        Ok(())
    }

    /// Update packages for a profile
    #[allow(dead_code)] // Reserved for future use
    pub fn update_packages(&mut self, profile_name: &str, packages: Vec<Package>) -> Result<()> {
        if let Some(profile) = self.profiles.iter_mut().find(|p| p.name == profile_name) {
            profile.packages = packages;
            Ok(())
        } else {
            Err(anyhow::anyhow!(
                "Profile '{profile_name}' not found in manifest"
            ))
        }
    }

    /// Load manifest, backfilling from repo if it doesn't exist
    pub fn load_or_backfill(repo_path: &Path) -> Result<Self> {
        let manifest_path = Self::manifest_path(repo_path);

        if manifest_path.exists() {
            Self::load(repo_path)
        } else {
            // Manifest doesn't exist, try to backfill from existing folders
            let manifest = Self::backfill_from_repo(repo_path)?;

            // Save the backfilled manifest so it's available next time
            if !manifest.profiles.is_empty() {
                manifest.save(repo_path)?;
            }

            Ok(manifest)
        }
    }

    /// Save the manifest to the repository.
    /// Uses atomic write (temp file + rename) to prevent corruption on crash.
    ///
    /// # Errors
    /// Refuses to save (leaving the file untouched) if this manifest, or the
    /// manifest already on disk, has a version newer than this build supports.
    pub fn save(&self, repo_path: &Path) -> Result<()> {
        let manifest_path = Self::manifest_path(repo_path);

        Self::ensure_supported_version(self.version, &manifest_path)?;
        // Also guard the on-disk file: a freshly built in-memory manifest
        // (e.g. `Default`) must not clobber a newer manifest.
        if let Ok(existing) = std::fs::read_to_string(&manifest_path) {
            if let Ok(probe) = toml::from_str::<VersionProbe>(&existing) {
                Self::ensure_supported_version(probe.version, &manifest_path)?;
            }
        }

        let temp_path = manifest_path.with_extension("toml.tmp");

        let content =
            toml::to_string_pretty(self).with_context(|| "Failed to serialize profile manifest")?;

        // Write to temp file first
        std::fs::write(&temp_path, &content)
            .with_context(|| format!("Failed to write temp manifest: {temp_path:?}"))?;

        // Atomic rename (on POSIX systems)
        std::fs::rename(&temp_path, &manifest_path)
            .with_context(|| format!("Failed to rename temp manifest to {manifest_path:?}"))?;

        Ok(())
    }

    /// Add a profile to the manifest
    pub fn add_profile(&mut self, name: String, description: Option<String>) {
        self.add_profile_with_inherits(name, description, None);
    }

    /// Add a profile to the manifest with optional inheritance
    pub fn add_profile_with_inherits(
        &mut self,
        name: String,
        description: Option<String>,
        inherits: Option<String>,
    ) {
        // Check if profile already exists
        if !self.profiles.iter().any(|p| p.name == name) {
            self.profiles.push(ProfileInfo {
                name,
                description,
                inherits,
                synced_files: Vec::new(),
                packages: Vec::new(),
            });
        }
    }

    /// Update synced files for a profile
    pub fn update_synced_files(
        &mut self,
        profile_name: &str,
        synced_files: Vec<String>,
    ) -> Result<()> {
        if let Some(profile) = self.profiles.iter_mut().find(|p| p.name == profile_name) {
            // Sort alphabetically to ensure consistent ordering and prevent unnecessary diffs
            let mut sorted_files = synced_files;
            sorted_files.sort();
            profile.synced_files = sorted_files;
            Ok(())
        } else {
            Err(anyhow::anyhow!(
                "Profile '{profile_name}' not found in manifest"
            ))
        }
    }

    // get_synced_files method removed - access synced_files directly from ProfileInfo

    /// Remove a profile from the manifest.
    ///
    /// Children of the removed profile are re-pointed at the removed profile's
    /// own parent (or become roots when it had none), so `inherits` never
    /// dangles — the same consistency `rename_profile` maintains. In a
    /// manifest without cycles this keeps inheritance resolution valid.
    pub fn remove_profile(&mut self, name: &str) -> bool {
        let initial_len = self.profiles.len();
        let removed_parent = self
            .profiles
            .iter()
            .find(|p| p.name == name)
            .and_then(|p| p.inherits.clone());
        self.profiles.retain(|p| p.name != name);
        if self.profiles.len() < initial_len {
            // Update any inherits references pointing at the removed profile.
            for profile in &mut self.profiles {
                if profile.inherits.as_deref() == Some(name) {
                    profile.inherits = removed_parent.clone();
                }
            }
        }
        self.profiles.len() < initial_len
    }

    /// Update a profile's name (for rename)
    pub fn rename_profile(&mut self, old_name: &str, new_name: &str) -> Result<()> {
        let mut found = false;
        for profile in &mut self.profiles {
            if profile.name == old_name {
                profile.name = new_name.to_string();
                found = true;
            }
            // Update any inherits references pointing to the old name
            if profile.inherits.as_deref() == Some(old_name) {
                profile.inherits = Some(new_name.to_string());
            }
        }
        if found {
            Ok(())
        } else {
            Err(anyhow::anyhow!(
                "Profile '{old_name}' not found in manifest"
            ))
        }
    }

    /// Get all profile names
    #[allow(dead_code)] // Kept for potential future use in CLI or programmatic access
    #[must_use]
    pub fn profile_names(&self) -> Vec<String> {
        self.profiles.iter().map(|p| p.name.clone()).collect()
    }

    /// Check if a profile exists in the manifest
    #[must_use]
    pub fn has_profile(&self, name: &str) -> bool {
        self.profiles.iter().any(|p| p.name == name)
    }

    /// Check if a name is reserved and cannot be used as a profile name
    #[must_use]
    pub fn is_reserved_name(name: &str) -> bool {
        RESERVED_PROFILE_NAMES.contains(&name.to_lowercase().as_str())
    }

    /// Add a file to the common section
    pub fn add_common_file(&mut self, relative_path: &str) {
        let path = relative_path.to_string();
        if !self.common.synced_files.contains(&path) {
            self.common.synced_files.push(path);
            self.common.synced_files.sort();
        }
    }

    /// Remove a file from the common section
    pub fn remove_common_file(&mut self, relative_path: &str) -> bool {
        let initial_len = self.common.synced_files.len();
        self.common.synced_files.retain(|f| f != relative_path);
        self.common.synced_files.len() < initial_len
    }

    /// Get all common files
    #[must_use]
    pub fn get_common_files(&self) -> &[String] {
        &self.common.synced_files
    }

    /// Check if a file is in the common section
    #[must_use]
    pub fn is_common_file(&self, relative_path: &str) -> bool {
        self.common
            .synced_files
            .contains(&relative_path.to_string())
    }

    // ==================== Migration Methods ====================

    /// Fail if `version` is newer than this build understands.
    fn ensure_supported_version(version: u32, manifest_path: &Path) -> Result<()> {
        if version > CURRENT_VERSION {
            anyhow::bail!(
                "Profile manifest {manifest_path:?} has version {version}, but this build of \
                 DotState only supports up to version {CURRENT_VERSION}. It was written by a \
                 newer DotState; saving would silently drop data. Upgrade DotState to continue."
            );
        }
        Ok(())
    }

    /// Run all necessary migrations to bring manifest to current version.
    fn migrate(mut manifest: Self) -> Result<Self> {
        if manifest.version == 0 {
            manifest = Self::migrate_v0_to_v1(manifest)?;
        }
        if manifest.version == 1 {
            manifest = Self::migrate_v1_to_v2(manifest)?;
        }
        if manifest.version == 2 {
            manifest = Self::migrate_v2_to_v3(manifest)?;
        }
        Ok(manifest)
    }

    /// Migrate from v0 (no version field) to v1.
    /// This is a no-op migration that just sets the version field.
    fn migrate_v0_to_v1(mut manifest: Self) -> Result<Self> {
        tracing::debug!("Migrating manifest v0 -> v1");
        manifest.version = 1;
        Ok(manifest)
    }

    /// Migrate from v1 to v2 (adds `inherits` field to profiles).
    /// This is a no-op migration since `inherits` defaults to `None` via serde.
    fn migrate_v1_to_v2(mut manifest: Self) -> Result<Self> {
        tracing::debug!("Migrating manifest v1 -> v2 (adds profile inheritance support)");
        manifest.version = 2;
        Ok(manifest)
    }

    /// Migrate from v2 to v3 (adds `[common] packages`).
    /// No-op data-wise (`packages` defaults to empty via serde). The bump exists so
    /// that builds which understand v3 can tell the file apart from a v2 one.
    fn migrate_v2_to_v3(mut manifest: Self) -> Result<Self> {
        tracing::debug!("Migrating manifest v2 -> v3 (adds common packages)");
        manifest.version = 3;
        Ok(manifest)
    }

    // ==================== Inheritance Methods ====================

    /// Build the inheritance chain for a profile, from child to root ancestor.
    ///
    /// Returns a list of profile names starting with `profile_name` and ending
    /// with the root ancestor (the profile that has no `inherits`).
    ///
    /// # Errors
    /// - If a profile in the chain is not found in the manifest.
    /// - If a cycle is detected.
    /// - If the chain exceeds `MAX_INHERITANCE_DEPTH`.
    pub fn inheritance_chain(&self, profile_name: &str) -> Result<Vec<String>> {
        let mut chain = Vec::new();
        let mut visited = HashSet::new();
        let mut current = profile_name.to_string();

        loop {
            if visited.contains(&current) {
                return Err(anyhow::anyhow!(
                    "Inheritance cycle detected: '{}' appears twice in chain: [{}]",
                    current,
                    chain.join(" -> ")
                ));
            }
            if chain.len() >= MAX_INHERITANCE_DEPTH {
                return Err(anyhow::anyhow!(
                    "Inheritance chain too deep (max {MAX_INHERITANCE_DEPTH}): [{}]",
                    chain.join(" -> ")
                ));
            }

            visited.insert(current.clone());
            chain.push(current.clone());

            let profile = self
                .profiles
                .iter()
                .find(|p| p.name == current)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "Profile '{}' not found in manifest (referenced in inheritance chain: [{}])",
                        current,
                        chain.join(" -> ")
                    )
                })?;

            match &profile.inherits {
                Some(parent) => {
                    current = parent.clone();
                }
                None => break,
            }
        }

        Ok(chain)
    }

    /// Resolve the full list of files for a profile, walking the inheritance
    /// chain and merging with common files.
    ///
    /// Resolution priority (highest to lowest):
    /// 1. Active profile's own `synced_files`
    /// 2. Parent profile's `synced_files`
    /// 3. Grandparent, etc.
    /// 4. Common files (lowest priority, overridden by any profile in chain)
    ///
    /// Each file appears at most once; the highest-priority source wins.
    pub fn resolve_files(&self, profile_name: &str) -> Result<Vec<ResolvedFile>> {
        let chain = self.inheritance_chain(profile_name)?;

        // Build a map: relative_path -> source_profile
        // Walk from root ancestor to child so that child overrides parent
        let mut file_map: HashMap<String, String> = HashMap::new();

        // First pass: walk from root ancestor to child (reverse of chain)
        for profile_name in chain.iter().rev() {
            if let Some(profile) = self.profiles.iter().find(|p| &p.name == profile_name) {
                for file in &profile.synced_files {
                    file_map.insert(file.clone(), profile_name.clone());
                }
            }
        }

        // Second pass: add common files only where no profile in chain provides them
        for file in &self.common.synced_files {
            file_map
                .entry(file.clone())
                .or_insert_with(|| "common".to_string());
        }

        // Convert to sorted Vec<ResolvedFile>
        let mut resolved: Vec<ResolvedFile> = file_map
            .into_iter()
            .map(|(relative_path, source_profile)| ResolvedFile {
                relative_path,
                source_profile,
            })
            .collect();
        resolved.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));

        Ok(resolved)
    }

    /// Resolve the full list of packages for a profile, walking the inheritance
    /// chain and merging.
    ///
    /// Child packages override parent packages with the same `name + manager` key.
    /// `[common]` packages are included as the lowest layer.
    pub fn resolve_packages(&self, profile_name: &str) -> Result<Vec<Package>> {
        let chain = self.inheritance_chain(profile_name)?;

        // Walk from root ancestor to child so child overrides parent
        // Key: (package_name, manager) -> Package
        let mut pkg_map: HashMap<(String, PackageManager), Package> = HashMap::new();

        // Common packages are the lowest layer, like common files: any profile in the chain overrides them.
        for pkg in &self.common.packages {
            pkg_map.insert((pkg.name.clone(), pkg.manager.clone()), pkg.clone());
        }

        for profile_name in chain.iter().rev() {
            if let Some(profile) = self.profiles.iter().find(|p| &p.name == profile_name) {
                for pkg in &profile.packages {
                    let key = (pkg.name.clone(), pkg.manager.clone());
                    pkg_map.insert(key, pkg.clone());
                }
            }
        }

        let mut packages: Vec<Package> = pkg_map.into_values().collect();
        packages.sort_by(|a, b| a.name.cmp(&b.name));

        Ok(packages)
    }

    /// Validate the inheritance configuration of the entire manifest.
    ///
    /// Checks:
    /// - All `inherits` targets exist in the manifest.
    /// - No cycles exist.
    /// - No chain exceeds `MAX_INHERITANCE_DEPTH`.
    pub fn validate_inheritance(&self) -> Result<()> {
        for profile in &self.profiles {
            if let Some(parent_name) = &profile.inherits {
                // Check parent exists
                if !self.profiles.iter().any(|p| p.name == *parent_name) {
                    return Err(anyhow::anyhow!(
                        "Profile '{}' inherits from '{}', which does not exist",
                        profile.name,
                        parent_name
                    ));
                }

                // Validate the full chain (checks for cycles and depth)
                self.inheritance_chain(&profile.name)?;
            }
        }
        Ok(())
    }

    /// Get profiles that directly inherit from the given profile.
    #[must_use]
    pub fn get_inheriting_profiles(&self, profile_name: &str) -> Vec<String> {
        self.profiles
            .iter()
            .filter(|p| p.inherits.as_deref() == Some(profile_name))
            .map(|p| p.name.clone())
            .collect()
    }

    /// Set the `inherits` field for a profile.
    pub fn set_inherits(&mut self, profile_name: &str, inherits: Option<String>) -> Result<()> {
        if let Some(profile) = self.profiles.iter_mut().find(|p| p.name == profile_name) {
            let old_inherits = profile.inherits.clone();
            profile.inherits = inherits;
            // Validate the whole manifest to catch cycles
            if let Err(e) = self.validate_inheritance() {
                // Revert
                if let Some(p) = self.profiles.iter_mut().find(|p| p.name == profile_name) {
                    p.inherits = old_inherits;
                }
                return Err(e);
            }
            Ok(())
        } else {
            Err(anyhow::anyhow!(
                "Profile '{profile_name}' not found in manifest"
            ))
        }
    }

    /// The file list of a layer: `"common"` or a profile name.
    pub fn layer_files(&self, layer: &str) -> Result<&Vec<String>> {
        if layer == "common" {
            return Ok(&self.common.synced_files);
        }
        self.profiles
            .iter()
            .find(|p| p.name == layer)
            .map(|p| &p.synced_files)
            .ok_or_else(|| anyhow::anyhow!("Profile '{layer}' not found in manifest"))
    }

    /// Entries in any layer that are a folder containing `relative_path`, or
    /// a path inside it, as `(layer, entry)`. A link inside a linked folder
    /// would be a stored file itself, so these cannot coexist with it.
    #[must_use]
    pub fn nested_entries(&self, relative_path: &str) -> Vec<(String, String)> {
        let path = std::path::Path::new(relative_path);
        let layers = std::iter::once(("common", &self.common.synced_files)).chain(
            self.profiles
                .iter()
                .map(|p| (p.name.as_str(), &p.synced_files)),
        );
        let mut nested = Vec::new();
        for (layer, files) in layers {
            for f in files {
                let entry = std::path::Path::new(f);
                if entry != path && (entry.starts_with(path) || path.starts_with(entry)) {
                    nested.push((layer.to_string(), f.clone()));
                }
            }
        }
        nested
    }

    /// Mutable file list of a layer: `"common"` or a profile name.
    pub fn layer_files_mut(&mut self, layer: &str) -> Result<&mut Vec<String>> {
        if layer == "common" {
            return Ok(&mut self.common.synced_files);
        }
        self.profiles
            .iter_mut()
            .find(|p| p.name == layer)
            .map(|p| &mut p.synced_files)
            .ok_or_else(|| anyhow::anyhow!("Profile '{layer}' not found in manifest"))
    }

    // ==================== Common Package Methods ====================

    /// Add a package to the common section (shared across all profiles).
    /// Deduplicates by name; keeps list sorted alphabetically.
    /// Returns false (and leaves the list unchanged) if the name is already taken.
    pub fn add_common_package(&mut self, package: Package) -> bool {
        if self.common.packages.iter().any(|p| p.name == package.name) {
            return false;
        }
        self.common.packages.push(package);
        self.common.packages.sort_by(|a, b| a.name.cmp(&b.name));
        true
    }

    /// Remove a package from the common section by name.
    /// Returns true if the package was found and removed.
    pub fn remove_common_package(&mut self, name: &str) -> bool {
        let initial_len = self.common.packages.len();
        self.common.packages.retain(|p| p.name != name);
        self.common.packages.len() < initial_len
    }

    /// Get all common packages.
    #[must_use]
    pub fn get_common_packages(&self) -> &[Package] {
        &self.common.packages
    }

    /// Check if a package with the given name exists in the common section.
    #[must_use]
    pub fn is_common_package(&self, name: &str) -> bool {
        self.common.packages.iter().any(|p| p.name == name)
    }

    /// Move a package from a profile to the common section.
    pub fn move_package_to_common(&mut self, profile_name: &str, index: usize) -> Result<()> {
        let common_names: Vec<&str> = self
            .common
            .packages
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        let profile = self
            .profiles
            .iter_mut()
            .find(|p| p.name == profile_name)
            .ok_or_else(|| anyhow::anyhow!("Profile '{profile_name}' not found in manifest"))?;
        let name = profile
            .packages
            .get(index)
            .map(|p| p.name.as_str())
            .ok_or_else(|| {
                anyhow::anyhow!("Package index {index} out of bounds in profile '{profile_name}'")
            })?;
        // Refuse before removing anything: a silent dedupe on the destination would lose the package.
        if common_names.contains(&name) {
            return Err(anyhow::anyhow!(
                "A common package named '{name}' already exists"
            ));
        }

        let package = profile.packages.remove(index);
        self.add_common_package(package);
        Ok(())
    }

    /// Move a package from the common section (by index) to a profile.
    pub fn move_package_from_common_by_index(
        &mut self,
        profile_name: &str,
        index: usize,
    ) -> Result<()> {
        if index >= self.common.packages.len() {
            return Err(anyhow::anyhow!(
                "Common package index {index} out of bounds"
            ));
        }

        let name = &self.common.packages[index].name;
        let profile = self
            .profiles
            .iter_mut()
            .find(|p| p.name == profile_name)
            .ok_or_else(|| anyhow::anyhow!("Profile '{profile_name}' not found in manifest"))?;
        // Refuse before removing anything: a silent dedupe on the destination would lose the package.
        if profile.packages.iter().any(|p| &p.name == name) {
            return Err(anyhow::anyhow!(
                "Profile '{profile_name}' already has a package named '{name}'"
            ));
        }

        profile.packages.push(self.common.packages.remove(index));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_profile_manifest() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        // Create new manifest
        let mut manifest = ProfileManifest::default();

        // Add profiles
        manifest.add_profile("Personal".to_string(), Some("Personal Mac".to_string()));
        manifest.add_profile("Work".to_string(), None);

        // Add packages to a profile
        let packages = vec![Package {
            name: "eza".to_string(),
            description: Some("Modern replacement for ls".to_string()),
            manager: PackageManager::Brew,
            package_name: Some("eza".to_string()),
            binary_name: "eza".to_string(),
            install_command: None,
            existence_check: None,
            manager_check: None,
        }];
        manifest.update_packages("Personal", packages).unwrap();

        // Save
        manifest.save(repo_path).unwrap();

        // Load
        let mut loaded = ProfileManifest::load(repo_path).unwrap();
        assert_eq!(loaded.profiles.len(), 2);
        assert!(loaded.has_profile("Personal"));
        assert!(loaded.has_profile("Work"));

        // Rename
        loaded.rename_profile("Personal", "Personal-Mac").unwrap();
        assert!(!loaded.has_profile("Personal"));
        assert!(loaded.has_profile("Personal-Mac"));

        // Remove
        loaded.remove_profile("Work");
        assert!(!loaded.has_profile("Work"));
    }

    #[test]
    fn test_reserved_names() {
        assert!(ProfileManifest::is_reserved_name("common"));
        assert!(ProfileManifest::is_reserved_name("Common"));
        assert!(ProfileManifest::is_reserved_name("COMMON"));
        assert!(!ProfileManifest::is_reserved_name("work"));
        assert!(!ProfileManifest::is_reserved_name("personal"));
    }

    #[test]
    fn test_backfill_skips_names_validation_rejects() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        // One valid profile folder plus folders whose names
        // `validate_profile_name` rejects: reserved names and a space.
        for name in ["valid_profile", "backup", "build", "my folder"] {
            let dir = repo_path.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(".file"), "content").unwrap();
        }
        // The common folder must still be backfilled as common files.
        let common = repo_path.join("common");
        std::fs::create_dir_all(&common).unwrap();
        std::fs::write(common.join(".gitconfig"), "content").unwrap();

        let manifest = ProfileManifest::backfill_from_repo(repo_path).unwrap();
        let mut names: Vec<&str> = manifest.profiles.iter().map(|p| p.name.as_str()).collect();
        names.sort();
        assert_eq!(
            names,
            vec!["valid_profile"],
            "backfill must only admit names the create path would accept"
        );
        assert!(manifest.is_common_file(".gitconfig"));
    }

    #[test]
    fn test_common_files() {
        let mut manifest = ProfileManifest::default();

        // Add common files
        manifest.add_common_file(".gitconfig");
        manifest.add_common_file(".tmux.conf");
        assert_eq!(manifest.get_common_files().len(), 2);
        assert!(manifest.is_common_file(".gitconfig"));
        assert!(manifest.is_common_file(".tmux.conf"));

        // Adding duplicate should not increase count
        manifest.add_common_file(".gitconfig");
        assert_eq!(manifest.get_common_files().len(), 2);

        // Remove common file
        assert!(manifest.remove_common_file(".tmux.conf"));
        assert_eq!(manifest.get_common_files().len(), 1);
        assert!(!manifest.is_common_file(".tmux.conf"));

        // Remove non-existent should return false
        assert!(!manifest.remove_common_file(".nonexistent"));
    }

    #[test]
    fn test_manifest_migration_v0_to_v1() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        // Write a v0 manifest (no version field)
        let v0_manifest = r#"
[common]
synced_files = [".gitconfig"]

[[profiles]]
name = "work"
synced_files = [".zshrc"]
"#;
        std::fs::write(ProfileManifest::manifest_path(repo_path), v0_manifest).unwrap();

        // Load should auto-migrate to current version (v0 -> v1 -> v2 -> v3)
        let loaded = ProfileManifest::load(repo_path).unwrap();
        assert_eq!(loaded.version, CURRENT_VERSION);
        assert!(loaded.is_common_file(".gitconfig"));
        assert!(loaded.has_profile("work"));

        // Loading never writes: the file on disk is untouched and no backup is created
        let manifest_path = ProfileManifest::manifest_path(repo_path);
        assert_eq!(
            std::fs::read_to_string(&manifest_path).unwrap(),
            v0_manifest
        );
        assert!(!manifest_path.with_extension("toml.backup-v0").exists());

        // The next save persists the current version
        loaded.save(repo_path).unwrap();
        let content = std::fs::read_to_string(&manifest_path).unwrap();
        assert!(content.contains(&format!("version = {CURRENT_VERSION}")));
    }

    #[test]
    fn test_manifest_already_at_current_version() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        // Write a manifest at the current version
        let current_manifest = format!(
            r#"
version = {CURRENT_VERSION}

[common]
synced_files = []

[[profiles]]
name = "test"
synced_files = []
"#
        );
        std::fs::write(ProfileManifest::manifest_path(repo_path), current_manifest).unwrap();

        // Load should not create backup (no migration needed)
        let loaded = ProfileManifest::load(repo_path).unwrap();
        assert_eq!(loaded.version, CURRENT_VERSION);

        // No backup should exist
        let backup_path =
            ProfileManifest::manifest_path(repo_path).with_extension("toml.backup-v0");
        assert!(!backup_path.exists());
    }

    #[test]
    fn test_new_manifest_has_current_version() {
        let manifest = ProfileManifest::default();
        assert_eq!(manifest.version, CURRENT_VERSION);
    }

    #[test]
    fn test_manifest_migration_v1_to_v2() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        // Write a v1 manifest (no inherits field)
        let v1_manifest = r#"
version = 1

[common]
synced_files = [".gitconfig"]

[[profiles]]
name = "work"
synced_files = [".zshrc"]
"#;
        std::fs::write(ProfileManifest::manifest_path(repo_path), v1_manifest).unwrap();

        // Load should auto-migrate through v2 to the current version (v3)
        let loaded = ProfileManifest::load(repo_path).unwrap();
        assert_eq!(loaded.version, CURRENT_VERSION);
        assert!(loaded.is_common_file(".gitconfig"));
        assert!(loaded.has_profile("work"));
        // inherits should default to None
        let work = loaded.profiles.iter().find(|p| p.name == "work").unwrap();
        assert!(work.inherits.is_none());
    }

    #[test]
    fn test_inherits_field_serialization() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        let mut manifest = ProfileManifest::default();
        manifest.add_profile("base".to_string(), None);
        manifest.add_profile_with_inherits(
            "child".to_string(),
            Some("Child profile".to_string()),
            Some("base".to_string()),
        );
        manifest.save(repo_path).unwrap();

        // Reload and verify
        let loaded = ProfileManifest::load(repo_path).unwrap();
        let base = loaded.profiles.iter().find(|p| p.name == "base").unwrap();
        assert!(base.inherits.is_none());

        let child = loaded.profiles.iter().find(|p| p.name == "child").unwrap();
        assert_eq!(child.inherits, Some("base".to_string()));
    }

    #[test]
    fn test_inheritance_chain_simple() {
        let mut manifest = ProfileManifest::default();
        manifest.add_profile("grandparent".to_string(), None);
        manifest.add_profile_with_inherits(
            "parent".to_string(),
            None,
            Some("grandparent".to_string()),
        );
        manifest.add_profile_with_inherits("child".to_string(), None, Some("parent".to_string()));

        let chain = manifest.inheritance_chain("child").unwrap();
        assert_eq!(chain, vec!["child", "parent", "grandparent"]);
    }

    #[test]
    fn test_inheritance_chain_no_parent() {
        let mut manifest = ProfileManifest::default();
        manifest.add_profile("standalone".to_string(), None);

        let chain = manifest.inheritance_chain("standalone").unwrap();
        assert_eq!(chain, vec!["standalone"]);
    }

    #[test]
    fn test_inheritance_cycle_detection() {
        let mut manifest = ProfileManifest::default();
        manifest.profiles.push(ProfileInfo {
            name: "a".to_string(),
            description: None,
            inherits: Some("b".to_string()),
            synced_files: Vec::new(),
            packages: Vec::new(),
        });
        manifest.profiles.push(ProfileInfo {
            name: "b".to_string(),
            description: None,
            inherits: Some("a".to_string()),
            synced_files: Vec::new(),
            packages: Vec::new(),
        });

        let result = manifest.inheritance_chain("a");
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("cycle"));
    }

    #[test]
    fn test_inheritance_missing_parent() {
        let mut manifest = ProfileManifest::default();
        manifest.profiles.push(ProfileInfo {
            name: "orphan".to_string(),
            description: None,
            inherits: Some("nonexistent".to_string()),
            synced_files: Vec::new(),
            packages: Vec::new(),
        });

        let result = manifest.inheritance_chain("orphan");
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("not found"));
    }

    #[test]
    fn test_resolve_files_with_inheritance() {
        let mut manifest = ProfileManifest::default();
        manifest.common.synced_files = vec![".gitconfig".to_string(), ".tmux.conf".to_string()];

        manifest.profiles.push(ProfileInfo {
            name: "p1".to_string(),
            description: None,
            inherits: None,
            synced_files: vec![".zshrc".to_string(), ".vimrc".to_string()],
            packages: Vec::new(),
        });
        manifest.profiles.push(ProfileInfo {
            name: "p2".to_string(),
            description: None,
            inherits: Some("p1".to_string()),
            synced_files: vec![".vimrc".to_string(), ".config/nvim".to_string()],
            packages: Vec::new(),
        });

        let resolved = manifest.resolve_files("p2").unwrap();

        // Expected:
        // .config/nvim -> p2 (own)
        // .gitconfig -> common (not overridden)
        // .tmux.conf -> common (not overridden)
        // .vimrc -> p2 (child wins over p1)
        // .zshrc -> p1 (inherited)
        assert_eq!(resolved.len(), 5);

        let find = |path: &str| resolved.iter().find(|r| r.relative_path == path).unwrap();
        assert_eq!(find(".config/nvim").source_profile, "p2");
        assert_eq!(find(".gitconfig").source_profile, "common");
        assert_eq!(find(".tmux.conf").source_profile, "common");
        assert_eq!(find(".vimrc").source_profile, "p2"); // child wins
        assert_eq!(find(".zshrc").source_profile, "p1"); // inherited
    }

    #[test]
    fn test_resolve_files_profile_overrides_common() {
        let mut manifest = ProfileManifest::default();
        manifest.common.synced_files = vec![".gitconfig".to_string()];

        manifest.profiles.push(ProfileInfo {
            name: "p1".to_string(),
            description: None,
            inherits: None,
            synced_files: vec![".gitconfig".to_string()], // same as common
            packages: Vec::new(),
        });

        let resolved = manifest.resolve_files("p1").unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].source_profile, "p1"); // profile wins over common
    }

    #[test]
    fn test_resolve_files_no_inheritance() {
        let mut manifest = ProfileManifest::default();
        manifest.common.synced_files = vec![".gitconfig".to_string()];

        manifest.profiles.push(ProfileInfo {
            name: "standalone".to_string(),
            description: None,
            inherits: None,
            synced_files: vec![".zshrc".to_string()],
            packages: Vec::new(),
        });

        let resolved = manifest.resolve_files("standalone").unwrap();
        assert_eq!(resolved.len(), 2);

        let find = |path: &str| resolved.iter().find(|r| r.relative_path == path).unwrap();
        assert_eq!(find(".gitconfig").source_profile, "common");
        assert_eq!(find(".zshrc").source_profile, "standalone");
    }

    #[test]
    fn test_resolve_packages_with_inheritance() {
        let mut manifest = ProfileManifest::default();

        let eza_pkg = Package {
            name: "eza".to_string(),
            description: Some("ls replacement".to_string()),
            manager: PackageManager::Brew,
            package_name: Some("eza".to_string()),
            binary_name: "eza".to_string(),
            install_command: None,
            existence_check: None,
            manager_check: None,
        };
        let bat_pkg = Package {
            name: "bat".to_string(),
            description: Some("cat replacement".to_string()),
            manager: PackageManager::Brew,
            package_name: Some("bat".to_string()),
            binary_name: "bat".to_string(),
            install_command: None,
            existence_check: None,
            manager_check: None,
        };
        let fzf_pkg = Package {
            name: "fzf".to_string(),
            description: Some("fuzzy finder".to_string()),
            manager: PackageManager::Brew,
            package_name: Some("fzf".to_string()),
            binary_name: "fzf".to_string(),
            install_command: None,
            existence_check: None,
            manager_check: None,
        };

        manifest.profiles.push(ProfileInfo {
            name: "p1".to_string(),
            description: None,
            inherits: None,
            synced_files: Vec::new(),
            packages: vec![eza_pkg.clone(), bat_pkg],
        });
        manifest.profiles.push(ProfileInfo {
            name: "p2".to_string(),
            description: None,
            inherits: Some("p1".to_string()),
            synced_files: Vec::new(),
            packages: vec![fzf_pkg],
        });

        let packages = manifest.resolve_packages("p2").unwrap();
        assert_eq!(packages.len(), 3);

        let names: Vec<&str> = packages.iter().map(|p| p.name.as_str()).collect();
        assert!(names.contains(&"eza"));
        assert!(names.contains(&"bat"));
        assert!(names.contains(&"fzf"));
    }

    #[test]
    fn test_validate_inheritance_valid() {
        let mut manifest = ProfileManifest::default();
        manifest.add_profile("base".to_string(), None);
        manifest.add_profile_with_inherits("child".to_string(), None, Some("base".to_string()));

        assert!(manifest.validate_inheritance().is_ok());
    }

    #[test]
    fn test_validate_inheritance_missing_parent() {
        let mut manifest = ProfileManifest::default();
        manifest.profiles.push(ProfileInfo {
            name: "orphan".to_string(),
            description: None,
            inherits: Some("ghost".to_string()),
            synced_files: Vec::new(),
            packages: Vec::new(),
        });

        assert!(manifest.validate_inheritance().is_err());
    }

    #[test]
    fn test_validate_inheritance_cycle() {
        let mut manifest = ProfileManifest::default();
        manifest.profiles.push(ProfileInfo {
            name: "a".to_string(),
            description: None,
            inherits: Some("b".to_string()),
            synced_files: Vec::new(),
            packages: Vec::new(),
        });
        manifest.profiles.push(ProfileInfo {
            name: "b".to_string(),
            description: None,
            inherits: Some("a".to_string()),
            synced_files: Vec::new(),
            packages: Vec::new(),
        });

        assert!(manifest.validate_inheritance().is_err());
    }

    #[test]
    fn test_set_inherits() {
        let mut manifest = ProfileManifest::default();
        manifest.add_profile("base".to_string(), None);
        manifest.add_profile("child".to_string(), None);

        // Set inheritance
        manifest
            .set_inherits("child", Some("base".to_string()))
            .unwrap();
        assert_eq!(
            manifest
                .profiles
                .iter()
                .find(|p| p.name == "child")
                .unwrap()
                .inherits,
            Some("base".to_string())
        );

        // Clear inheritance
        manifest.set_inherits("child", None).unwrap();
        assert!(manifest
            .profiles
            .iter()
            .find(|p| p.name == "child")
            .unwrap()
            .inherits
            .is_none());
    }

    #[test]
    fn test_set_inherits_cycle_prevention() {
        let mut manifest = ProfileManifest::default();
        manifest.add_profile_with_inherits("a".to_string(), None, Some("b".to_string()));
        manifest.add_profile("b".to_string(), None);

        // Try to create a cycle: b -> a (a already -> b)
        let result = manifest.set_inherits("b", Some("a".to_string()));
        assert!(result.is_err());
        // b should remain without inherits (reverted)
        assert!(manifest
            .profiles
            .iter()
            .find(|p| p.name == "b")
            .unwrap()
            .inherits
            .is_none());
    }

    #[test]
    fn test_get_inheriting_profiles() {
        let mut manifest = ProfileManifest::default();
        manifest.add_profile("base".to_string(), None);
        manifest.add_profile_with_inherits("child1".to_string(), None, Some("base".to_string()));
        manifest.add_profile_with_inherits("child2".to_string(), None, Some("base".to_string()));
        manifest.add_profile("standalone".to_string(), None);

        let children = manifest.get_inheriting_profiles("base");
        assert_eq!(children.len(), 2);
        assert!(children.contains(&"child1".to_string()));
        assert!(children.contains(&"child2".to_string()));

        assert!(manifest.get_inheriting_profiles("standalone").is_empty());
    }

    #[test]
    fn test_remove_profile_reparents_children_to_grandparent() {
        let mut manifest = ProfileManifest::default();
        manifest.add_profile("root".to_string(), None);
        manifest.add_profile_with_inherits("mid".to_string(), None, Some("root".to_string()));
        manifest.add_profile_with_inherits("leaf".to_string(), None, Some("mid".to_string()));

        assert!(manifest.remove_profile("mid"));

        // The graph stays consistent: leaf inherits from mid's parent, so
        // inheritance resolution keeps working.
        let leaf = manifest.profiles.iter().find(|p| p.name == "leaf").unwrap();
        assert_eq!(leaf.inherits.as_deref(), Some("root"));
        let chain = manifest.inheritance_chain("leaf").unwrap();
        assert_eq!(chain, vec!["leaf", "root"]);
        manifest.validate_inheritance().unwrap();
    }

    #[test]
    fn test_remove_root_profile_makes_children_roots() {
        let mut manifest = ProfileManifest::default();
        manifest.add_profile("root".to_string(), None);
        manifest.add_profile_with_inherits("child".to_string(), None, Some("root".to_string()));

        assert!(manifest.remove_profile("root"));

        // The removed profile had no parent, so the child becomes a root
        // instead of pointing at a profile that no longer exists.
        let child = manifest.profiles.iter().find(|p| p.name == "child").unwrap();
        assert_eq!(child.inherits, None);
        manifest.inheritance_chain("child").unwrap();
        manifest.validate_inheritance().unwrap();
    }

    #[test]
    fn test_three_level_inheritance() {
        let mut manifest = ProfileManifest::default();
        manifest.common.synced_files = vec![".gitconfig".to_string()];

        manifest.profiles.push(ProfileInfo {
            name: "grandparent".to_string(),
            description: None,
            inherits: None,
            synced_files: vec![".zshrc".to_string(), ".bashrc".to_string()],
            packages: Vec::new(),
        });
        manifest.profiles.push(ProfileInfo {
            name: "parent".to_string(),
            description: None,
            inherits: Some("grandparent".to_string()),
            synced_files: vec![".zshrc".to_string(), ".vimrc".to_string()], // overrides grandparent .zshrc
            packages: Vec::new(),
        });
        manifest.profiles.push(ProfileInfo {
            name: "child".to_string(),
            description: None,
            inherits: Some("parent".to_string()),
            synced_files: vec![".config/nvim".to_string()], // adds new file only
            packages: Vec::new(),
        });

        let resolved = manifest.resolve_files("child").unwrap();
        assert_eq!(resolved.len(), 5);

        let find = |path: &str| resolved.iter().find(|r| r.relative_path == path).unwrap();
        assert_eq!(find(".bashrc").source_profile, "grandparent"); // inherited through
        assert_eq!(find(".config/nvim").source_profile, "child"); // own
        assert_eq!(find(".gitconfig").source_profile, "common"); // common
        assert_eq!(find(".vimrc").source_profile, "parent"); // from parent
        assert_eq!(find(".zshrc").source_profile, "parent"); // parent overrode grandparent
    }

    fn make_package(name: &str) -> Package {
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
    fn test_common_packages() {
        let mut manifest = ProfileManifest::default();

        manifest.add_common_package(make_package("git"));
        manifest.add_common_package(make_package("ripgrep"));
        assert_eq!(manifest.get_common_packages().len(), 2);
        assert!(manifest.is_common_package("git"));
        assert!(manifest.is_common_package("ripgrep"));

        // Adding duplicate should not increase count
        assert!(!manifest.add_common_package(make_package("git")));
        assert_eq!(manifest.get_common_packages().len(), 2);

        // Remove
        assert!(manifest.remove_common_package("ripgrep"));
        assert_eq!(manifest.get_common_packages().len(), 1);
        assert!(!manifest.is_common_package("ripgrep"));

        // Remove non-existent returns false
        assert!(!manifest.remove_common_package("nonexistent"));
    }

    #[test]
    fn test_common_packages_sorted() {
        let mut manifest = ProfileManifest::default();
        manifest.add_common_package(make_package("zsh"));
        manifest.add_common_package(make_package("awk"));
        manifest.add_common_package(make_package("git"));
        let names: Vec<&str> = manifest
            .get_common_packages()
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, vec!["awk", "git", "zsh"]);
    }

    #[test]
    fn test_move_package_to_common() {
        let mut manifest = ProfileManifest::default();
        manifest.add_profile("work".to_string(), None);
        if let Some(p) = manifest.profiles.iter_mut().find(|p| p.name == "work") {
            p.packages.push(make_package("git"));
        }

        manifest.move_package_to_common("work", 0).unwrap();

        assert!(manifest.is_common_package("git"));
        let profile = manifest.profiles.iter().find(|p| p.name == "work").unwrap();
        assert!(profile.packages.is_empty());
    }

    #[test]
    fn test_move_package_from_common_by_index() {
        let mut manifest = ProfileManifest::default();
        manifest.add_profile("work".to_string(), None);
        manifest.add_common_package(make_package("git"));

        manifest
            .move_package_from_common_by_index("work", 0)
            .unwrap();

        assert!(!manifest.is_common_package("git"));
        let profile = manifest.profiles.iter().find(|p| p.name == "work").unwrap();
        assert_eq!(profile.packages.len(), 1);
        assert_eq!(profile.packages[0].name, "git");
    }

    #[test]
    fn test_move_package_to_common_name_collision_keeps_package() {
        let mut manifest = ProfileManifest::default();
        manifest.add_profile("work".to_string(), None);
        manifest.add_common_package(make_package("git"));
        if let Some(p) = manifest.profiles.iter_mut().find(|p| p.name == "work") {
            p.packages.push(make_package("git"));
        }

        assert!(manifest.move_package_to_common("work", 0).is_err());

        let profile = manifest.profiles.iter().find(|p| p.name == "work").unwrap();
        assert_eq!(
            profile.packages.len(),
            1,
            "package must stay in the profile"
        );
        assert_eq!(manifest.get_common_packages().len(), 1);
    }

    #[test]
    fn test_move_package_from_common_name_collision_keeps_package() {
        let mut manifest = ProfileManifest::default();
        manifest.add_profile("work".to_string(), None);
        manifest.add_common_package(make_package("git"));
        if let Some(p) = manifest.profiles.iter_mut().find(|p| p.name == "work") {
            p.packages.push(make_package("git"));
        }

        assert!(manifest
            .move_package_from_common_by_index("work", 0)
            .is_err());

        assert!(
            manifest.is_common_package("git"),
            "package must stay in common"
        );
        let profile = manifest.profiles.iter().find(|p| p.name == "work").unwrap();
        assert_eq!(profile.packages.len(), 1);
    }

    #[test]
    fn test_common_packages_toml_roundtrip() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        let mut manifest = ProfileManifest::default();
        manifest.add_common_package(make_package("git"));
        manifest.add_common_package(make_package("ripgrep"));
        manifest.save(repo_path).unwrap();

        let loaded = ProfileManifest::load(repo_path).unwrap();
        assert_eq!(loaded.get_common_packages().len(), 2);
        assert!(loaded.is_common_package("git"));
        assert!(loaded.is_common_package("ripgrep"));
    }

    #[test]
    fn test_common_packages_backward_compat() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        // Old manifest without packages in [common]
        let old_manifest = r#"
version = 1

[common]
synced_files = [".gitconfig"]

[[profiles]]
name = "work"
synced_files = []
"#;
        std::fs::write(ProfileManifest::manifest_path(repo_path), old_manifest).unwrap();

        let loaded = ProfileManifest::load(repo_path).unwrap();
        assert_eq!(loaded.get_common_packages().len(), 0);
        assert!(loaded.is_common_file(".gitconfig"));
    }

    #[test]
    fn test_manifest_migration_v2_to_v3_preserves_common_packages() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();
        let manifest_path = ProfileManifest::manifest_path(repo_path);

        // A v2 file that already carries common packages (written by a pre-bump build)
        let mut v2 = ProfileManifest::default();
        v2.version = 2;
        v2.add_common_file(".gitconfig");
        v2.add_common_package(make_package("git"));
        v2.save(repo_path).unwrap();
        assert!(std::fs::read_to_string(&manifest_path)
            .unwrap()
            .contains("version = 2"));

        let loaded = ProfileManifest::load(repo_path).unwrap();
        assert_eq!(loaded.version, 3);
        assert!(loaded.is_common_package("git"));
        assert!(loaded.is_common_file(".gitconfig"));

        // Loading never writes: still v2 on disk, no backup left behind
        let content = std::fs::read_to_string(&manifest_path).unwrap();
        assert!(content.contains("version = 2"));
        assert!(!manifest_path.with_extension("toml.backup-v2").exists());

        // The next save persists v3 without losing the common packages
        loaded.save(repo_path).unwrap();
        let content = std::fs::read_to_string(&manifest_path).unwrap();
        assert!(content.contains("version = 3"));
        let reloaded = ProfileManifest::load(repo_path).unwrap();
        assert!(reloaded.is_common_package("git"));
    }

    #[test]
    fn test_load_of_old_manifest_never_touches_disk() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();
        let manifest_path = ProfileManifest::manifest_path(repo_path);
        let v2_manifest = "version = 2\n\n[common]\nsynced_files = []\n";
        std::fs::write(&manifest_path, v2_manifest).unwrap();
        // A directory at the temp-file path would make any save fail: load must not try one.
        std::fs::create_dir(manifest_path.with_extension("toml.tmp")).unwrap();

        let loaded = ProfileManifest::load(repo_path).unwrap();
        assert_eq!(loaded.version, CURRENT_VERSION);

        assert_eq!(
            std::fs::read_to_string(&manifest_path).unwrap(),
            v2_manifest
        );
        assert!(!manifest_path.with_extension("toml.backup-v2").exists());
    }

    #[test]
    fn test_newer_manifest_version_is_rejected_and_not_overwritten() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();
        let manifest_path = ProfileManifest::manifest_path(repo_path);
        let newer = format!(
            "version = {}\n\n[common]\nsynced_files = []\nfuture_field = \"x\"\n",
            CURRENT_VERSION + 1
        );
        std::fs::write(&manifest_path, &newer).unwrap();

        // Load refuses with a clear error
        let err = ProfileManifest::load(repo_path).unwrap_err().to_string();
        assert!(err.contains("newer DotState"), "unexpected error: {err}");
        assert!(ProfileManifest::load_or_backfill(repo_path).is_err());

        // A fresh in-memory manifest must not clobber the newer file
        assert!(ProfileManifest::default().save(repo_path).is_err());

        // A manifest carrying a newer version in memory must not save either
        let mut in_memory = ProfileManifest::default();
        in_memory.version = CURRENT_VERSION + 1;
        let other = TempDir::new().unwrap();
        assert!(in_memory.save(other.path()).is_err());
        assert!(!ProfileManifest::manifest_path(other.path()).exists());

        assert_eq!(std::fs::read_to_string(&manifest_path).unwrap(), newer);
    }

    #[test]
    fn test_current_version_manifest_roundtrip_keeps_common_packages() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        let mut manifest = ProfileManifest::default();
        manifest.add_common_package(make_package("git"));
        manifest.save(repo_path).unwrap();
        // Saving again over an existing current-version file is allowed
        manifest.save(repo_path).unwrap();

        let loaded = ProfileManifest::load(repo_path).unwrap();
        assert_eq!(loaded.version, CURRENT_VERSION);
        assert!(loaded.is_common_package("git"));
    }
}
