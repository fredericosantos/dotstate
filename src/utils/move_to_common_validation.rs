//! Validation for moving files from profile to common
//!
//! This module validates that moving a file to common won't cause conflicts
//! with other profiles. It checks for:
//! - Same file path in other profiles (with content comparison)
//! - Path hierarchy conflicts (file vs directory at same path)

use anyhow::{Context, Result};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Type of conflict detected when moving to common
#[derive(Debug, Clone)]
pub enum MoveToCommonConflict {
    /// Same file path exists in another profile with identical content
    SameContentInProfile { profile_name: String },
    /// Same file path exists in another profile with different content
    DifferentContentInProfile {
        profile_name: String,
        /// Size difference if any (for display purposes)
        size_diff: Option<(u64, u64)>,
    },
    /// The file is tracked in another profile but has no copy on this disk
    /// (synced on another machine, or deleted by hand). Dropping the entry
    /// would silently lose a copy that exists somewhere, so it needs a
    /// named confirmation like different content.
    MissingCopyInProfile { profile_name: String },
    /// Path hierarchy conflict - the file being moved is a parent/child of a path in another profile
    PathHierarchyConflict {
        profile_name: String,
        conflicting_path: String,
        /// true if the conflicting path is a parent of the file being moved
        is_parent: bool,
    },
}

/// Result of validating a move-to-common operation
#[derive(Debug, Clone)]
pub struct MoveToCommonValidation {
    /// Whether the operation can proceed (possibly with user action)
    pub can_proceed: bool,
    /// Conflicts that need user attention
    pub conflicts: Vec<MoveToCommonConflict>,
    /// Whether all conflicts are auto-resolvable (same content)
    pub all_auto_resolvable: bool,
    /// Profiles that would need cleanup if user proceeds (same content only)
    pub profiles_to_cleanup: Vec<String>,
}

impl MoveToCommonValidation {
    /// Create a validation result with no conflicts
    #[must_use]
    pub fn safe() -> Self {
        Self {
            can_proceed: true,
            conflicts: Vec::new(),
            all_auto_resolvable: true,
            profiles_to_cleanup: Vec::new(),
        }
    }
}

/// Validate moving a file to common across all profiles
///
/// This function checks:
/// 1. If the same file path exists in other profiles
/// 2. If the content is identical (safe to auto-cleanup) or different (needs user confirmation)
/// 3. If there are path hierarchy conflicts (file vs directory)
///
/// # Arguments
/// * `repo_path` - Path to the repository root
/// * `source_profile` - Name of the profile the file is currently in
/// * `relative_path` - Relative path of the file (e.g., ".tmux.conf")
///
/// # Returns
/// Validation result with conflicts and cleanup information
pub fn validate_move_to_common(
    repo_path: &Path,
    source_profile: &str,
    relative_path: &str,
) -> Result<MoveToCommonValidation> {
    // Load manifest to get all profiles
    let manifest = crate::utils::ProfileManifest::load_or_backfill(repo_path)?;

    let source_file_path = repo_path.join(source_profile).join(relative_path);

    // Check if source file exists
    if !source_file_path.exists() {
        return Ok(MoveToCommonValidation::safe());
    }

    let mut conflicts = Vec::new();
    let mut profiles_to_cleanup = Vec::new();

    // Check each profile (except the source profile)
    for profile in &manifest.profiles {
        if profile.name == source_profile {
            continue;
        }

        // Check if this profile has the same file path
        if profile.synced_files.contains(&relative_path.to_string()) {
            let other_file_path = repo_path.join(&profile.name).join(relative_path);

            // Check for path hierarchy conflicts first (most critical)
            let hierarchy_conflicts = check_path_hierarchy_conflicts(
                repo_path,
                source_profile,
                &profile.name,
                relative_path,
                &profile.synced_files,
            );
            if !hierarchy_conflicts.is_empty() {
                conflicts.extend(hierarchy_conflicts);
                continue;
            }

            // Check if files have same content
            if other_file_path.exists() {
                match files_have_same_content(&source_file_path, &other_file_path) {
                    Ok(true) => {
                        // Same content - safe to auto-cleanup
                        profiles_to_cleanup.push(profile.name.clone());
                        conflicts.push(MoveToCommonConflict::SameContentInProfile {
                            profile_name: profile.name.clone(),
                        });
                    }
                    Ok(false) => {
                        // Different content - needs user confirmation
                        let size_diff = if let (Ok(meta1), Ok(meta2)) = (
                            fs::metadata(&source_file_path),
                            fs::metadata(&other_file_path),
                        ) {
                            Some((meta1.len(), meta2.len()))
                        } else {
                            None
                        };
                        conflicts.push(MoveToCommonConflict::DifferentContentInProfile {
                            profile_name: profile.name.clone(),
                            size_diff,
                        });
                    }
                    Err(e) => {
                        // Error comparing - treat as different content to be safe
                        tracing::warn!(
                            "Failed to compare files {:?} and {:?}: {}",
                            source_file_path,
                            other_file_path,
                            e
                        );
                        conflicts.push(MoveToCommonConflict::DifferentContentInProfile {
                            profile_name: profile.name.clone(),
                            size_diff: None,
                        });
                    }
                }
            } else {
                // Tracked in the manifest but no copy on this disk: dropping
                // the entry could lose a copy that exists on another machine,
                // so this is a blocking, named conflict — never auto-cleaned.
                conflicts.push(MoveToCommonConflict::MissingCopyInProfile {
                    profile_name: profile.name.clone(),
                });
            }
        } else {
            // Check for path hierarchy conflicts even if exact path doesn't match
            let hierarchy_conflicts = check_path_hierarchy_conflicts(
                repo_path,
                source_profile,
                &profile.name,
                relative_path,
                &profile.synced_files,
            );
            conflicts.extend(hierarchy_conflicts);
        }
    }

    // Determine if we can proceed
    let has_blocking_conflicts = conflicts.iter().any(|c| {
        matches!(
            c,
            MoveToCommonConflict::DifferentContentInProfile { .. }
                | MoveToCommonConflict::MissingCopyInProfile { .. }
                | MoveToCommonConflict::PathHierarchyConflict { .. }
        )
    });

    let all_auto_resolvable = conflicts
        .iter()
        .all(|c| matches!(c, MoveToCommonConflict::SameContentInProfile { .. }));

    Ok(MoveToCommonValidation {
        can_proceed: !has_blocking_conflicts,
        conflicts,
        all_auto_resolvable,
        profiles_to_cleanup,
    })
}

/// Compare the content of two paths.
///
/// Returns true if they are identical: regular files are compared byte for
/// byte; directories must have the same set of entry names and every pair of
/// entries must match recursively. An entry that cannot be read counts as
/// not identical.
pub(crate) fn files_have_same_content(path1: &Path, path2: &Path) -> Result<bool> {
    let meta1 = fs::metadata(path1).context("Failed to read source file metadata")?;
    let meta2 = fs::metadata(path2).context("Failed to read target file metadata")?;

    // If one is a directory and the other isn't, they're different
    if meta1.is_dir() != meta2.is_dir() {
        return Ok(false);
    }

    // For files, compare size first (quick check)
    if !meta1.is_dir() {
        if meta1.len() != meta2.len() {
            return Ok(false);
        }

        // If sizes match, compare actual content
        let content1 = fs::read(path1).context("Failed to read source file")?;
        let content2 = fs::read(path2).context("Failed to read target file")?;
        return Ok(content1 == content2);
    }

    // For directories: the entry-name sets must match, then every pair of
    // entries must match too. A directory we cannot read counts as different,
    // never as identical.
    let names1 = match entry_names(path1) {
        Some(n) => n,
        None => return Ok(false),
    };
    let names2 = match entry_names(path2) {
        Some(n) => n,
        None => return Ok(false),
    };
    if names1 != names2 {
        return Ok(false);
    }

    for name in names1 {
        if !files_have_same_content(&path1.join(&name), &path2.join(&name)).unwrap_or(false) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The entry names of a directory, or `None` if it cannot be read.
fn entry_names(path: &Path) -> Option<HashSet<String>> {
    let dir = fs::read_dir(path).ok()?;
    let mut names = HashSet::new();
    for entry in dir.filter_map(std::result::Result::ok) {
        names.insert(entry.file_name().to_string_lossy().to_string());
    }
    Some(names)
}

/// Check for path hierarchy conflicts
///
/// A path hierarchy conflict occurs when:
/// - The file being moved is a child of a directory in another profile
/// - A file in another profile is a child of the directory being moved
///
/// This function checks path structure to detect potential conflicts.
/// It's conservative - it flags conflicts even if we can't be 100% sure
/// from path structure alone, to avoid data loss.
///
/// # Arguments
/// * `repo_path` - Path to the repository root
/// * `source_profile` - Name of the source profile (where the file currently is)
/// * `profile_name` - Name of the profile to check
/// * `relative_path` - The path being moved to common
/// * `profile_files` - List of files synced in the profile
///
/// # Returns
/// Vector of path hierarchy conflicts found
fn check_path_hierarchy_conflicts(
    repo_path: &Path,
    source_profile: &str,
    profile_name: &str,
    relative_path: &str,
    profile_files: &[String],
) -> Vec<MoveToCommonConflict> {
    let mut conflicts = Vec::new();
    let path_buf = PathBuf::from(relative_path);
    let profile_path = repo_path.join(profile_name);
    let source_path = repo_path.join(source_profile);

    for synced_file in profile_files {
        let synced_path = PathBuf::from(synced_file);
        let synced_full_path = profile_path.join(&synced_path);

        // Check if synced_file exists and is a directory
        let synced_is_dir = synced_full_path.exists() && synced_full_path.is_dir();

        // Check if the file being moved is inside a synced directory
        if synced_is_dir {
            // synced_file is a directory - check if relative_path is inside it
            if path_buf.starts_with(&synced_path) && path_buf != synced_path {
                conflicts.push(MoveToCommonConflict::PathHierarchyConflict {
                    profile_name: profile_name.to_string(),
                    conflicting_path: synced_file.clone(),
                    is_parent: true,
                });
                continue; // Found conflict, no need to check reverse
            }
        }

        // Check if relative_path is a directory and synced_file is inside it
        let relative_full_path = source_path.join(&path_buf);
        let relative_is_dir = relative_full_path.exists() && relative_full_path.is_dir();

        // Also check if path structure suggests it's a directory
        let relative_looks_like_dir = relative_path.ends_with('/')
            || (path_buf.components().count() > 1 && path_buf.extension().is_none());

        if relative_is_dir || relative_looks_like_dir {
            // relative_path is a directory - check if synced_file is inside it
            if synced_path.starts_with(&path_buf) && synced_path != path_buf {
                conflicts.push(MoveToCommonConflict::PathHierarchyConflict {
                    profile_name: profile_name.to_string(),
                    conflicting_path: synced_file.clone(),
                    is_parent: false,
                });
            }
        }
    }

    conflicts
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn test_files_have_same_content_identical() {
        let temp_dir = TempDir::new().unwrap();
        let file1 = temp_dir.path().join("file1.txt");
        let file2 = temp_dir.path().join("file2.txt");

        fs::write(&file1, b"identical content").unwrap();
        fs::write(&file2, b"identical content").unwrap();

        assert!(files_have_same_content(&file1, &file2).unwrap());
    }

    #[test]
    fn test_files_have_same_content_different() {
        let temp_dir = TempDir::new().unwrap();
        let file1 = temp_dir.path().join("file1.txt");
        let file2 = temp_dir.path().join("file2.txt");

        fs::write(&file1, b"content one").unwrap();
        fs::write(&file2, b"content two").unwrap();

        assert!(!files_have_same_content(&file1, &file2).unwrap());
    }

    #[test]
    fn test_directories_compare_contents_not_just_entry_names() {
        let temp_dir = TempDir::new().unwrap();
        let dir1 = temp_dir.path().join("d1");
        let dir2 = temp_dir.path().join("d2");
        fs::create_dir_all(dir1.join("sub")).unwrap();
        fs::create_dir_all(dir2.join("sub")).unwrap();
        fs::write(dir1.join("a.txt"), b"same").unwrap();
        fs::write(dir2.join("a.txt"), b"same").unwrap();
        fs::write(dir1.join("sub/b.txt"), b"one").unwrap();
        fs::write(dir2.join("sub/b.txt"), b"two").unwrap();

        // Same entry names, different nested contents: not identical.
        assert!(!files_have_same_content(&dir1, &dir2).unwrap());

        // Make the contents identical: now they are.
        fs::write(dir2.join("sub/b.txt"), b"one").unwrap();
        assert!(files_have_same_content(&dir1, &dir2).unwrap());

        // An entry only one side has: different.
        fs::create_dir(dir1.join("extra")).unwrap();
        assert!(!files_have_same_content(&dir1, &dir2).unwrap());
    }

    #[test]
    fn test_files_have_same_content_directories_same_names_different_content() {
        // A "same content" verdict drives automatic deletion of the other
        // profile's stored copy, so directories with identical entry names
        // but different file contents must NOT compare as the same.
        let temp_dir = TempDir::new().unwrap();
        let dir1 = temp_dir.path().join("dir1");
        let dir2 = temp_dir.path().join("dir2");
        fs::create_dir_all(&dir1).unwrap();
        fs::create_dir_all(&dir2).unwrap();

        fs::write(dir1.join("config.toml"), b"original").unwrap();
        fs::write(dir2.join("config.toml"), b"different content").unwrap();

        assert!(!files_have_same_content(&dir1, &dir2).unwrap());
    }

    #[test]
    fn test_files_have_same_content_directories_nested_difference() {
        // Same names at the top level, different content one level down.
        let temp_dir = TempDir::new().unwrap();
        let dir1 = temp_dir.path().join("dir1");
        let dir2 = temp_dir.path().join("dir2");
        fs::create_dir_all(dir1.join("nested")).unwrap();
        fs::create_dir_all(dir2.join("nested")).unwrap();

        fs::write(dir1.join("nested").join("file.txt"), b"a").unwrap();
        fs::write(dir2.join("nested").join("file.txt"), b"b").unwrap();

        assert!(!files_have_same_content(&dir1, &dir2).unwrap());
    }

    #[test]
    fn test_files_have_same_content_directories_identical() {
        // Identical nested structure and content still compares as the same.
        let temp_dir = TempDir::new().unwrap();
        let dir1 = temp_dir.path().join("dir1");
        let dir2 = temp_dir.path().join("dir2");
        fs::create_dir_all(dir1.join("nested")).unwrap();
        fs::create_dir_all(dir2.join("nested")).unwrap();

        fs::write(dir1.join("file.txt"), b"same").unwrap();
        fs::write(dir2.join("file.txt"), b"same").unwrap();
        fs::write(dir1.join("nested").join("file.txt"), b"also same").unwrap();
        fs::write(dir2.join("nested").join("file.txt"), b"also same").unwrap();

        assert!(files_have_same_content(&dir1, &dir2).unwrap());
    }

    #[test]
    fn test_files_have_same_content_directories_extra_entry() {
        // One directory holds an extra entry: not the same.
        let temp_dir = TempDir::new().unwrap();
        let dir1 = temp_dir.path().join("dir1");
        let dir2 = temp_dir.path().join("dir2");
        fs::create_dir_all(&dir1).unwrap();
        fs::create_dir_all(&dir2).unwrap();

        fs::write(dir1.join("file.txt"), b"x").unwrap();
        fs::write(dir2.join("file.txt"), b"x").unwrap();
        fs::write(dir2.join("extra.txt"), b"y").unwrap();

        assert!(!files_have_same_content(&dir1, &dir2).unwrap());
    }

    #[test]
    fn test_path_hierarchy_conflicts_parent() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        // Create directory structure
        let profile_path = repo_path.join("test_profile");
        fs::create_dir_all(profile_path.join("foo/bar")).unwrap();

        let conflicts = check_path_hierarchy_conflicts(
            repo_path,
            "source_profile",
            "test_profile",
            "foo/bar/config.toml",
            &["foo/bar".to_string()],
        );

        assert_eq!(conflicts.len(), 1);
        match &conflicts[0] {
            MoveToCommonConflict::PathHierarchyConflict {
                profile_name,
                conflicting_path,
                is_parent,
            } => {
                assert_eq!(profile_name, "test_profile");
                assert_eq!(conflicting_path, "foo/bar");
                assert!(*is_parent);
            }
            _ => panic!("Expected PathHierarchyConflict"),
        }
    }

    #[test]
    fn test_path_hierarchy_conflicts_child() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        // Create directory structure
        let source_path = repo_path.join("source_profile");
        fs::create_dir_all(source_path.join("foo/bar")).unwrap();

        let conflicts = check_path_hierarchy_conflicts(
            repo_path,
            "source_profile",
            "test_profile",
            "foo/bar",
            &["foo/bar/config.toml".to_string()],
        );

        assert_eq!(conflicts.len(), 1);
        match &conflicts[0] {
            MoveToCommonConflict::PathHierarchyConflict {
                profile_name,
                conflicting_path,
                is_parent,
            } => {
                assert_eq!(profile_name, "test_profile");
                assert_eq!(conflicting_path, "foo/bar/config.toml");
                assert!(!*is_parent);
            }
            _ => panic!("Expected PathHierarchyConflict"),
        }
    }

    #[test]
    fn test_validate_move_to_common_no_conflicts() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        // Create a simple repo structure
        let profile_a = repo_path.join("profile_a");
        fs::create_dir_all(&profile_a).unwrap();
        fs::write(profile_a.join(".zshrc"), b"profile a content").unwrap();

        let mut manifest = crate::utils::ProfileManifest::default();
        manifest.add_profile("profile_a".to_string(), None);
        manifest
            .update_synced_files("profile_a", vec![".zshrc".to_string()])
            .unwrap();
        manifest.save(repo_path).unwrap();

        let result = validate_move_to_common(repo_path, "profile_a", ".zshrc").unwrap();

        assert!(result.can_proceed);
        assert!(result.conflicts.is_empty());
        assert!(result.all_auto_resolvable);
    }

    #[test]
    fn test_validate_move_to_common_same_content() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        // Create two profiles with identical files
        let profile_a = repo_path.join("profile_a");
        let profile_b = repo_path.join("profile_b");
        fs::create_dir_all(&profile_a).unwrap();
        fs::create_dir_all(&profile_b).unwrap();

        let content = b"identical content";
        fs::write(profile_a.join(".tmux.conf"), content).unwrap();
        fs::write(profile_b.join(".tmux.conf"), content).unwrap();

        let mut manifest = crate::utils::ProfileManifest::default();
        manifest.add_profile("profile_a".to_string(), None);
        manifest.add_profile("profile_b".to_string(), None);
        manifest
            .update_synced_files("profile_a", vec![".tmux.conf".to_string()])
            .unwrap();
        manifest
            .update_synced_files("profile_b", vec![".tmux.conf".to_string()])
            .unwrap();
        manifest.save(repo_path).unwrap();

        let result = validate_move_to_common(repo_path, "profile_a", ".tmux.conf").unwrap();

        assert!(result.can_proceed);
        assert_eq!(result.conflicts.len(), 1);
        assert!(matches!(
            result.conflicts[0],
            MoveToCommonConflict::SameContentInProfile { .. }
        ));
        assert!(result.all_auto_resolvable);
        assert_eq!(result.profiles_to_cleanup, vec!["profile_b"]);
    }

    #[test]
    fn test_validate_move_to_common_different_content() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        // Create two profiles with different files
        let profile_a = repo_path.join("profile_a");
        let profile_b = repo_path.join("profile_b");
        fs::create_dir_all(&profile_a).unwrap();
        fs::create_dir_all(&profile_b).unwrap();

        fs::write(profile_a.join(".tmux.conf"), b"profile a content").unwrap();
        fs::write(profile_b.join(".tmux.conf"), b"profile b content").unwrap();

        let mut manifest = crate::utils::ProfileManifest::default();
        manifest.add_profile("profile_a".to_string(), None);
        manifest.add_profile("profile_b".to_string(), None);
        manifest
            .update_synced_files("profile_a", vec![".tmux.conf".to_string()])
            .unwrap();
        manifest
            .update_synced_files("profile_b", vec![".tmux.conf".to_string()])
            .unwrap();
        manifest.save(repo_path).unwrap();

        let result = validate_move_to_common(repo_path, "profile_a", ".tmux.conf").unwrap();

        assert!(!result.can_proceed); // Blocked by different content
        assert_eq!(result.conflicts.len(), 1);
        assert!(matches!(
            result.conflicts[0],
            MoveToCommonConflict::DifferentContentInProfile { .. }
        ));
        assert!(!result.all_auto_resolvable);
    }

    #[test]
    fn test_validate_move_to_common_missing_copy_is_blocking() {
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        // profile_a has the file; profile_b tracks it but has no copy on
        // this disk (synced on another machine, or deleted by hand).
        let profile_a = repo_path.join("profile_a");
        let profile_b = repo_path.join("profile_b");
        fs::create_dir_all(&profile_a).unwrap();
        fs::create_dir_all(&profile_b).unwrap();
        fs::write(profile_a.join(".tmux.conf"), b"profile a content").unwrap();

        let mut manifest = crate::utils::ProfileManifest::default();
        manifest.add_profile("profile_a".to_string(), None);
        manifest.add_profile("profile_b".to_string(), None);
        manifest
            .update_synced_files("profile_a", vec![".tmux.conf".to_string()])
            .unwrap();
        manifest
            .update_synced_files("profile_b", vec![".tmux.conf".to_string()])
            .unwrap();
        manifest.save(repo_path).unwrap();

        let result = validate_move_to_common(repo_path, "profile_a", ".tmux.conf").unwrap();

        // Dropping an entry with no local copy can lose a copy that exists
        // elsewhere: blocking, named explicitly, never auto-cleaned.
        assert!(!result.can_proceed);
        assert_eq!(result.conflicts.len(), 1);
        assert!(matches!(
            result.conflicts[0],
            MoveToCommonConflict::MissingCopyInProfile { ref profile_name }
                if profile_name == "profile_b"
        ));
        assert_eq!(result.profiles_to_cleanup.len(), 0);
        assert!(!result.all_auto_resolvable);
    }

    #[test]
    fn test_validate_move_to_common_directory_same_names_different_content() {
        // Directories with identical entry names but different file contents
        // must block the move: an auto-resolved "same content" verdict would
        // delete profile_b's stored copy without warning.
        let temp_dir = TempDir::new().unwrap();
        let repo_path = temp_dir.path();

        let profile_a = repo_path.join("profile_a");
        let profile_b = repo_path.join("profile_b");
        fs::create_dir_all(profile_a.join(".config")).unwrap();
        fs::create_dir_all(profile_b.join(".config")).unwrap();

        fs::write(profile_a.join(".config").join("settings.json"), b"a").unwrap();
        fs::write(
            profile_b.join(".config").join("settings.json"),
            b"different",
        )
        .unwrap();

        let mut manifest = crate::utils::ProfileManifest::default();
        manifest.add_profile("profile_a".to_string(), None);
        manifest.add_profile("profile_b".to_string(), None);
        manifest
            .update_synced_files("profile_a", vec![".config".to_string()])
            .unwrap();
        manifest
            .update_synced_files("profile_b", vec![".config".to_string()])
            .unwrap();
        manifest.save(repo_path).unwrap();

        let result = validate_move_to_common(repo_path, "profile_a", ".config").unwrap();

        assert!(!result.can_proceed);
        assert_eq!(result.profiles_to_cleanup, Vec::<String>::new());
        assert!(result
            .conflicts
            .iter()
            .any(|c| { matches!(c, MoveToCommonConflict::DifferentContentInProfile { .. }) }));
    }
}
