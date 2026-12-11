//! Add, remove and move files in any layer, with no profile switch.
//!
//! Layout: common -> macos -> {macbook-pro (active), macbook-air}; `linux`
//! is unrelated to the active chain.
//!
//! Run serially (env overrides): `cargo test --test files_layers -- --test-threads=1`

mod common;

use anyhow::Result;
use common::TestEnv;
use dotstate::config::Config;
use dotstate::services::{AddFileResult, HomeChange, RemoveFileResult, SiblingCopy, SyncService};
use std::fs;

fn env() -> Result<(TestEnv, Config)> {
    let env = TestEnv::new()
        .with_profile("macos")
        .with_profile("macbook-pro")
        .with_profile("macbook-air")
        .with_profile("linux")
        .with_activated_profile("macbook-pro")
        .with_env_override()
        .build()?;
    let mut manifest = env.load_manifest()?;
    for child in ["macbook-pro", "macbook-air"] {
        manifest.set_inherits(child, Some("macos".to_string()))?;
    }
    manifest.save(&env.repo_path)?;
    let config = env.load_config()?;
    Ok((env, config))
}

/// Put a file into a layer's storage and manifest without touching $HOME.
fn seed(env: &TestEnv, layer: &str, path: &str, content: &str) -> Result<()> {
    let file = env.repo_path.join(layer).join(path);
    fs::create_dir_all(file.parent().unwrap())?;
    fs::write(&file, content)?;
    let mut manifest = env.load_manifest()?;
    let files = manifest.layer_files_mut(layer)?;
    files.push(path.to_string());
    files.sort();
    manifest.save(&env.repo_path)
}

fn listed_in(env: &TestEnv, path: &str) -> Result<Vec<String>> {
    let m = env.load_manifest()?;
    let mut layers: Vec<String> = m
        .profiles
        .iter()
        .filter(|p| p.synced_files.iter().any(|f| f == path))
        .map(|p| p.name.clone())
        .collect();
    layers.sort();
    if m.is_common_file(path) {
        layers.insert(0, "common".to_string());
    }
    Ok(layers)
}

fn stored(env: &TestEnv, layer: &str, path: &str) -> bool {
    env.repo_path.join(layer).join(path).exists()
}

fn add(env: &TestEnv, config: &Config, path: &str, layer: &str) -> Result<()> {
    let result = SyncService::add_file_to_layer(config, &env.home_path(path), path, layer, false)?;
    assert!(matches!(result, AddFileResult::Success), "{result:?}");
    Ok(())
}

#[test]
fn add_to_ancestor_links_home_to_it() -> Result<()> {
    let (env, config) = env()?;
    env.create_home_file(".a", "a")?;
    add(&env, &config, ".a", "macos")?;
    env.assert_symlink_points_to(".a", &env.profile_file_path("macos", ".a"));
    assert_eq!(listed_in(&env, ".a")?, ["macos"]);
    Ok(())
}

#[test]
fn add_to_unrelated_profile_leaves_home_alone() -> Result<()> {
    let (env, config) = env()?;
    env.create_home_file(".b", "b")?;
    add(&env, &config, ".b", "linux")?;
    env.assert_home_regular_file(".b");
    assert!(stored(&env, "linux", ".b"));
    assert_eq!(listed_in(&env, ".b")?, ["linux"]);
    Ok(())
}

#[test]
fn remove_from_ancestor_restores_regular_file() -> Result<()> {
    let (env, config) = env()?;
    env.create_home_file(".a", "a")?;
    add(&env, &config, ".a", "macos")?;
    let change = SyncService::remove_file_from_layer(&config, ".a", "macos", false)?;
    assert_eq!(change, Some(HomeChange::Restored));
    env.assert_home_regular_file(".a");
    assert_eq!(env.home_file_content(".a").as_deref(), Some("a"));
    assert!(!stored(&env, "macos", ".a"));
    env.assert_file_not_tracked(".a");
    Ok(())
}

#[test]
fn remove_from_unrelated_profile_leaves_home_alone() -> Result<()> {
    let (env, config) = env()?;
    seed(&env, "linux", ".b", "b")?;
    let change = SyncService::remove_file_from_layer(&config, ".b", "linux", false)?;
    assert_eq!(change, Some(HomeChange::Unchanged));
    assert!(!env.home_file_exists(".b"));
    assert!(!stored(&env, "linux", ".b"));
    assert_eq!(listed_in(&env, ".b")?.len(), 0);
    Ok(())
}

#[test]
fn child_copy_overrides_parent_and_removing_it_falls_back() -> Result<()> {
    let (env, config) = env()?;
    env.create_home_file(".c", "child")?;
    add(&env, &config, ".c", "macbook-pro")?;
    seed(&env, "macos", ".c", "parent")?;

    // Removing the parent's copy does not touch the child's link.
    assert_eq!(
        SyncService::remove_file_from_layer(&config, ".c", "macos", false)?,
        Some(HomeChange::Unchanged)
    );
    env.assert_symlink_points_to(".c", &env.profile_file_path("macbook-pro", ".c"));

    // Removing the child's copy falls back to the parent's.
    seed(&env, "macos", ".c", "parent")?;
    assert_eq!(
        SyncService::remove_file_from_layer(&config, ".c", "macbook-pro", false)?,
        Some(HomeChange::Linked("macos".to_string()))
    );
    env.assert_symlink_points_to(".c", &env.profile_file_path("macos", ".c"));
    assert_eq!(env.home_file_content(".c").as_deref(), Some("parent"));
    Ok(())
}

#[test]
fn move_to_ancestor_relinks_without_switch() -> Result<()> {
    let (env, config) = env()?;
    env.create_home_file(".zshenv.d/50-rex.zsh", "rex")?;
    add(&env, &config, ".zshenv.d/50-rex.zsh", "macbook-pro")?;

    let from = SyncService::move_source(&config, ".zshenv.d/50-rex.zsh")?;
    let change =
        SyncService::move_file(&config, ".zshenv.d/50-rex.zsh", &from, "macos", &[], false)?;

    assert_eq!(change, HomeChange::Linked("macos".to_string()));
    env.assert_symlink_points_to(
        ".zshenv.d/50-rex.zsh",
        &env.profile_file_path("macos", ".zshenv.d/50-rex.zsh"),
    );
    assert_eq!(listed_in(&env, ".zshenv.d/50-rex.zsh")?, ["macos"]);
    assert!(!stored(&env, "macbook-pro", ".zshenv.d/50-rex.zsh"));
    assert_eq!(
        env.home_file_content(".zshenv.d/50-rex.zsh").as_deref(),
        Some("rex")
    );
    env.assert_active_profile("macbook-pro");
    Ok(())
}

#[test]
fn move_to_unrelated_profile_restores_home() -> Result<()> {
    let (env, config) = env()?;
    env.create_home_file(".d", "d")?;
    add(&env, &config, ".d", "macbook-pro")?;
    let change = SyncService::move_file(&config, ".d", "macbook-pro", "linux", &[], false)?;
    assert_eq!(change, HomeChange::Restored);
    env.assert_home_regular_file(".d");
    assert!(stored(&env, "linux", ".d"));
    assert_eq!(listed_in(&env, ".d")?, ["linux"]);
    env.assert_file_not_tracked(".d");
    Ok(())
}

#[test]
fn move_to_and_from_common() -> Result<()> {
    let (env, config) = env()?;
    env.create_home_file(".e", "e")?;
    add(&env, &config, ".e", "macos")?;

    SyncService::move_file(&config, ".e", "macos", "common", &[], false)?;
    env.assert_symlink_points_to(".e", &env.common_path().join(".e"));
    assert_eq!(listed_in(&env, ".e")?, ["common"]);

    SyncService::move_file(&config, ".e", "common", "macbook-pro", &[], false)?;
    env.assert_symlink_points_to(".e", &env.profile_file_path("macbook-pro", ".e"));
    assert_eq!(listed_in(&env, ".e")?, ["macbook-pro"]);
    Ok(())
}

#[test]
fn move_rejects_destination_that_already_has_the_file() -> Result<()> {
    let (env, config) = env()?;
    seed(&env, "macos", ".f", "1")?;
    seed(&env, "linux", ".f", "2")?;
    assert!(SyncService::move_file(&config, ".f", "linux", "macos", &[], false).is_err());
    assert_eq!(listed_in(&env, ".f")?, ["linux", "macos"]);
    Ok(())
}

#[test]
fn move_into_parent_reports_and_dedupes_sibling_copy() -> Result<()> {
    let (env, config) = env()?;
    env.create_home_file(".g", "same")?;
    add(&env, &config, ".g", "macbook-pro")?;
    seed(&env, "macbook-air", ".g", "same")?;
    seed(&env, "linux", ".g", "unrelated")?; // linux does not inherit macos

    // Two layers track it; the active profile's copy is the default source.
    assert_eq!(SyncService::move_source(&config, ".g")?, "macbook-pro");

    let siblings = SyncService::sibling_copies(&env.repo_path, ".g", "macbook-pro", "macos")?;
    assert_eq!(
        siblings,
        [SiblingCopy {
            profile: "macbook-air".to_string(),
            same_content: true
        }]
    );

    // Without dedupe the sibling's copy stays.
    SyncService::move_file(&config, ".g", "macbook-pro", "macos", &[], false)?;
    assert_eq!(listed_in(&env, ".g")?, ["linux", "macbook-air", "macos"]);

    // With dedupe it goes.
    SyncService::move_file(&config, ".g", "macos", "macbook-pro", &[], false)?;
    SyncService::move_file(
        &config,
        ".g",
        "macbook-pro",
        "macos",
        &["macbook-air".to_string()],
        false,
    )?;
    assert_eq!(listed_in(&env, ".g")?, ["linux", "macos"]);
    assert!(!stored(&env, "macbook-air", ".g"));
    Ok(())
}

#[test]
fn sibling_with_different_content_is_reported_as_different() -> Result<()> {
    let (env, _config) = env()?;
    seed(&env, "macbook-pro", ".h", "mine")?;
    seed(&env, "macbook-air", ".h", "theirs")?;
    let siblings = SyncService::sibling_copies(&env.repo_path, ".h", "macbook-pro", "common")?;
    assert_eq!(
        siblings,
        [SiblingCopy {
            profile: "macbook-air".to_string(),
            same_content: false
        }]
    );
    Ok(())
}

/// Track `dir/file` in `layer`, linked from home like `add` does.
fn tracked(env: &TestEnv, config: &Config, layer: &str, dir: &str) -> Result<String> {
    let path = format!("{dir}/f.txt");
    env.create_home_file(&path, "keep me")?;
    add(env, config, &path, layer)?;
    Ok(path)
}

#[test]
fn remove_refuses_when_home_folder_links_into_repo() -> Result<()> {
    let (env, config) = env()?;
    for layer in ["common", "macbook-pro"] {
        let dir = format!(".linked-{layer}");
        let path = tracked(&env, &config, layer, &dir)?;
        // Replace the home folder with a link to the stored folder.
        fs::remove_dir_all(env.home_path(&dir))?;
        std::os::unix::fs::symlink(env.repo_path.join(layer).join(&dir), env.home_path(&dir))?;

        let err = SyncService::remove_file_from_layer(&config, &path, layer, false).unwrap_err();
        assert!(
            err.to_string().contains("links into the dotfiles repo"),
            "{err}"
        );
        let stored = env.repo_path.join(layer).join(&path);
        assert_eq!(
            fs::read_to_string(&stored)?,
            "keep me",
            "{layer}: stored copy lost"
        );
        assert_eq!(
            listed_in(&env, &path)?,
            [layer],
            "{layer}: manifest changed"
        );
    }
    Ok(())
}

#[test]
fn remove_recreates_a_deleted_home_folder() -> Result<()> {
    let (env, config) = env()?;
    for layer in ["common", "macbook-pro"] {
        let dir = format!(".gone-{layer}");
        let path = tracked(&env, &config, layer, &dir)?;
        fs::remove_dir_all(env.home_path(&dir))?;

        let change = SyncService::remove_file_from_layer(&config, &path, layer, false)?;
        assert_eq!(change, Some(HomeChange::Restored));
        env.assert_home_regular_file(&path);
        assert_eq!(env.home_file_content(&path).as_deref(), Some("keep me"));
        assert!(!stored(&env, layer, &path));
    }
    Ok(())
}

#[test]
fn remove_keeps_stored_copy_when_home_has_a_different_real_file() -> Result<()> {
    let (env, config) = env()?;
    let path = tracked(&env, &config, "common", ".differs")?;
    fs::remove_file(env.home_path(&path))?;
    fs::write(env.home_path(&path), "edited by hand")?;

    assert!(SyncService::remove_file_from_layer(&config, &path, "common", false).is_err());
    assert!(stored(&env, "common", &path));
    assert_eq!(
        env.home_file_content(&path).as_deref(),
        Some("edited by hand")
    );
    assert_eq!(listed_in(&env, &path)?, ["common"]);
    Ok(())
}

#[test]
fn move_out_of_chain_refuses_when_home_folder_links_into_repo() -> Result<()> {
    let (env, config) = env()?;
    let path = tracked(&env, &config, "macbook-pro", ".mv")?;
    fs::remove_dir_all(env.home_path(".mv"))?;
    std::os::unix::fs::symlink(env.repo_path.join("macbook-pro/.mv"), env.home_path(".mv"))?;

    assert!(SyncService::move_file(&config, &path, "macbook-pro", "linux", &[], false).is_err());
    assert!(stored(&env, "macbook-pro", &path));
    assert!(!stored(&env, "linux", &path));
    assert_eq!(listed_in(&env, &path)?, ["macbook-pro"]);
    Ok(())
}

#[test]
fn add_refuses_a_file_inside_a_home_folder_linked_into_the_repo() -> Result<()> {
    let (env, config) = env()?;
    let stored_dir = env.common_path().join(".skill");
    fs::create_dir_all(&stored_dir)?;
    fs::write(stored_dir.join("SKILL.md"), "keep me")?;
    std::os::unix::fs::symlink(&stored_dir, env.home_path(".skill"))?;

    for layer in ["common", "macbook-pro"] {
        let result = SyncService::add_file_to_layer(
            &config,
            &env.home_path(".skill/SKILL.md"),
            ".skill/SKILL.md",
            layer,
            false,
        )?;
        match result {
            AddFileResult::ValidationFailed(msg) => {
                assert!(msg.contains("links into the dotfiles repo"), "{msg}");
            }
            other => panic!("{layer}: expected a refusal, got {other:?}"),
        }
        assert_eq!(fs::read_to_string(stored_dir.join("SKILL.md"))?, "keep me");
        assert_eq!(listed_in(&env, ".skill/SKILL.md")?.len(), 0);
    }
    Ok(())
}

#[test]
fn adding_a_folder_replaces_the_entries_of_files_inside_it() -> Result<()> {
    let (env, config) = env()?;
    env.create_home_file(".fa/a.txt", "A")?;
    add(&env, &config, ".fa/a.txt", "common")?;
    env.create_home_file(".fa/b.txt", "B")?; // not tracked before

    add(&env, &config, ".fa", "common")?;

    assert_eq!(listed_in(&env, ".fa")?, ["common"]);
    assert_eq!(listed_in(&env, ".fa/a.txt")?.len(), 0);
    env.assert_symlink_points_to(".fa", &env.common_path().join(".fa"));
    assert_eq!(env.home_file_content(".fa/a.txt").as_deref(), Some("A"));
    assert_eq!(env.home_file_content(".fa/b.txt").as_deref(), Some("B"));
    env.assert_file_not_tracked(".fa/a.txt");
    env.assert_file_tracked(".fa");
    Ok(())
}

#[test]
fn adding_a_folder_that_already_links_to_its_stored_copy_records_it() -> Result<()> {
    let (env, config) = env()?;
    // The state found on two machines: the file is tracked, the folder was
    // linked into the repo by hand.
    seed(&env, "common", ".s/SKILL.md", "keep me")?;
    std::os::unix::fs::symlink(env.common_path().join(".s"), env.home_path(".s"))?;

    add(&env, &config, ".s", "common")?;

    assert_eq!(listed_in(&env, ".s")?, ["common"]);
    assert_eq!(listed_in(&env, ".s/SKILL.md")?.len(), 0);
    assert_eq!(
        fs::read_to_string(env.common_path().join(".s/SKILL.md"))?,
        "keep me"
    );
    env.assert_symlink_points_to(".s", &env.common_path().join(".s"));
    env.assert_file_tracked(".s");
    Ok(())
}

#[test]
fn add_and_move_refuse_a_folder_and_a_file_inside_it_in_different_layers() -> Result<()> {
    let (env, config) = env()?;
    seed(&env, "macbook-pro", ".n/inner.txt", "child")?;
    env.create_home_file(".n/other.txt", "x")?;

    // A folder in common over a file another layer tracks: refused.
    let result =
        SyncService::add_file_to_layer(&config, &env.home_path(".n"), ".n", "common", false)?;
    let AddFileResult::ValidationFailed(msg) = &result else {
        panic!("expected a refusal, got {result:?}");
    };
    assert!(
        msg.contains(".n/inner.txt is tracked in profile 'macbook-pro', inside the folder .n you want to track"),
        "{msg}"
    );
    assert!(
        msg.contains("dotstate remove .n/inner.txt --profile macbook-pro"),
        "{msg}"
    );
    assert_eq!(listed_in(&env, ".n")?.len(), 0);

    // Moving a file under a folder another layer tracks: refused.
    seed(&env, "linux", ".m", "folder-as-file")?;
    fs::create_dir_all(env.repo_path.join("macos/.m"))?;
    seed(&env, "macos", ".m/x.txt", "x")?;
    let err =
        SyncService::move_file(&config, ".m/x.txt", "macos", "common", &[], false).unwrap_err();
    assert!(
        err.to_string()
            .contains(".m/x.txt is inside the folder .m, which is tracked in profile 'linux'"),
        "{err}"
    );
    assert_eq!(listed_in(&env, ".m/x.txt")?, ["macos"]);
    Ok(())
}

#[test]
fn sync_reconcile_tracks_a_correct_link_made_by_hand() -> Result<()> {
    let (env, _config) = env()?;
    seed(&env, "common", ".h/SKILL.md", "x")?;
    let mut manifest = env.load_manifest()?;
    manifest
        .layer_files_mut("common")?
        .retain(|f| f != ".h/SKILL.md");
    manifest.layer_files_mut("common")?.push(".h".to_string());
    manifest.save(&env.repo_path)?;
    std::os::unix::fs::symlink(env.common_path().join(".h"), env.home_path(".h"))?;
    env.assert_file_not_tracked(".h");

    // What `dotstate sync` runs after a pull.
    dotstate::services::ProfileService::ensure_profile_symlinks(
        &env.repo_path,
        "macbook-pro",
        false,
    )?;
    dotstate::services::ProfileService::ensure_common_symlinks(&env.repo_path, false)?;

    env.assert_file_tracked(".h");
    env.assert_symlink_points_to(".h", &env.common_path().join(".h"));
    Ok(())
}

/// Content of a backed-up file named `name`, searching every backup session.
fn backed_up(env: &TestEnv, name: &str) -> Option<String> {
    for session in fs::read_dir(&env.backup_dir).ok()?.flatten() {
        let candidate = session.path().join(name);
        if let Ok(content) = fs::read_to_string(&candidate) {
            return Some(content);
        }
    }
    None
}

/// Track `path` in `layer` with a real file at home, then replace the home
/// link with a hand-made regular file. Returns once home holds `replaced`.
fn hand_replaced(env: &TestEnv, config: &Config, path: &str, layer: &str) -> Result<()> {
    env.create_home_file(path, "mine")?;
    add(env, config, path, layer)?;
    seed(env, "macos", path, "parent")?;
    fs::remove_file(env.home_path(path))?;
    fs::write(env.home_path(path), "hand-replaced")?;
    Ok(())
}

#[test]
fn remove_backs_up_a_hand_replaced_home_file_when_backup_enabled() -> Result<()> {
    let (env, config) = env()?;
    hand_replaced(&env, &config, ".bk", "macbook-pro")?;

    // Removing the winning copy falls back to the ancestor's: the home path
    // holds a real file, which must be backed up before it is replaced.
    let change = SyncService::remove_file_from_layer(&config, ".bk", "macbook-pro", true)?;
    assert_eq!(change, Some(HomeChange::Linked("macos".to_string())));
    env.assert_symlink_points_to(".bk", &env.profile_file_path("macos", ".bk"));
    assert_eq!(
        backed_up(&env, ".bk").as_deref(),
        Some("hand-replaced"),
        "the hand-replaced home file was deleted without a backup"
    );
    Ok(())
}

#[test]
fn remove_without_backup_leaves_no_backup_but_still_relinks() -> Result<()> {
    let (env, config) = env()?;
    hand_replaced(&env, &config, ".bk2", "macbook-pro")?;

    // Backups off is the user's choice: the file is still replaced, nothing
    // is backed up.
    let change = SyncService::remove_file_from_layer(&config, ".bk2", "macbook-pro", false)?;
    assert_eq!(change, Some(HomeChange::Linked("macos".to_string())));
    env.assert_symlink_points_to(".bk2", &env.profile_file_path("macos", ".bk2"));
    assert_eq!(backed_up(&env, ".bk2"), None);
    Ok(())
}

#[test]
fn move_backs_up_a_hand_replaced_home_file_when_backup_enabled() -> Result<()> {
    let (env, config) = env()?;
    env.create_home_file(".bm", "mine")?;
    add(&env, &config, ".bm", "macbook-pro")?;
    fs::remove_file(env.home_path(".bm"))?;
    fs::write(env.home_path(".bm"), "hand-replaced")?;

    let change = SyncService::move_file(&config, ".bm", "macbook-pro", "macos", &[], true)?;
    assert_eq!(change, HomeChange::Linked("macos".to_string()));
    env.assert_symlink_points_to(".bm", &env.profile_file_path("macos", ".bm"));
    assert_eq!(
        backed_up(&env, ".bm").as_deref(),
        Some("hand-replaced"),
        "the hand-replaced home file was deleted without a backup"
    );
    Ok(())
}

#[test]
fn remove_reports_the_fallback_link() -> Result<()> {
    let (env, config) = env()?;
    env.create_home_file(".fb", "child")?;
    add(&env, &config, ".fb", "macbook-pro")?;
    seed(&env, "macos", ".fb", "parent")?;

    // The active profile's copy is the winner; removing it falls back to the
    // ancestor's, and the result must say so: the file is still synced.
    let result = SyncService::remove_file_from_sync(&config, ".fb", false)?;
    assert!(
        matches!(
            result,
            RemoveFileResult::Success(HomeChange::Linked(ref layer)) if layer == "macos"
        ),
        "{result:?}"
    );
    env.assert_symlink_points_to(".fb", &env.profile_file_path("macos", ".fb"));
    Ok(())
}

#[test]
fn move_refuses_when_the_stored_copy_is_missing() -> Result<()> {
    let (env, config) = env()?;
    // Tracked in the manifest, but the stored copy is gone (e.g. deleted by
    // hand). Moving must not save the manifest: the entry would end up
    // pointing at a copy that exists nowhere.
    seed(&env, "macbook-pro", ".miss", "x")?;
    fs::remove_file(env.profile_file_path("macbook-pro", ".miss"))?;

    let err =
        SyncService::move_file(&config, ".miss", "macbook-pro", "common", &[], false).unwrap_err();
    assert!(err.to_string().contains("missing"), "{err}");
    assert_eq!(listed_in(&env, ".miss")?, ["macbook-pro"]);
    assert!(!stored(&env, "common", ".miss"));
    Ok(())
}
