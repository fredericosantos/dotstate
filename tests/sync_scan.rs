//! `scan_dotfiles` marks each file with the layer that provides it for the
//! active profile, honouring layer priority (own copy > ancestor > common).
//!
//! Layout: common -> macos -> {macbook-pro (active), macbook-air}; `linux`
//! is unrelated to the active chain.
//!
//! Run serially (env overrides): `cargo test --test sync_scan -- --test-threads=1`

mod common;

use anyhow::Result;
use common::TestEnv;
use dotstate::config::Config;
use dotstate::file_manager::Dotfile;
use dotstate::services::SyncService;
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

/// Track `path` in each layer, storing a copy there.
fn track(env: &TestEnv, path: &str, layers: &[&str]) -> Result<()> {
    let mut manifest = env.load_manifest()?;
    for layer in layers {
        let file = env.repo_path.join(layer).join(path);
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(&file, path)?;
        manifest.layer_files_mut(layer)?.push(path.to_string());
    }
    manifest.save(&env.repo_path)
}

fn scanned<'a>(dotfiles: &'a [Dotfile], path: &str) -> &'a Dotfile {
    dotfiles
        .iter()
        .find(|d| d.relative_path.to_string_lossy() == path)
        .unwrap_or_else(|| panic!("{path} missing from the scan"))
}

#[test]
fn profile_copy_wins_over_common() -> Result<()> {
    let (env, config) = env()?;
    track(&env, ".a", &["common", "macbook-pro"])?;
    let dotfiles = SyncService::scan_dotfiles(&config)?;
    let a = scanned(&dotfiles, ".a");
    assert!(a.synced);
    assert!(
        !a.is_common,
        "the profile copy wins, so the file is not common"
    );
    assert_eq!(a.inherited_from, None);
    Ok(())
}

#[test]
fn ancestor_copy_wins_over_common() -> Result<()> {
    let (env, config) = env()?;
    track(&env, ".b", &["common", "macos"])?;
    let dotfiles = SyncService::scan_dotfiles(&config)?;
    let b = scanned(&dotfiles, ".b");
    assert!(b.synced);
    assert!(
        !b.is_common,
        "the ancestor copy wins, so the file is not common"
    );
    assert_eq!(b.inherited_from.as_deref(), Some("macos"));
    Ok(())
}

#[test]
fn common_only_file_is_common() -> Result<()> {
    let (env, config) = env()?;
    track(&env, ".c", &["common"])?;
    let dotfiles = SyncService::scan_dotfiles(&config)?;
    let c = scanned(&dotfiles, ".c");
    assert!(c.synced);
    assert!(c.is_common);
    assert_eq!(c.inherited_from, None);
    Ok(())
}

#[test]
fn profile_only_file_is_synced() -> Result<()> {
    let (env, config) = env()?;
    track(&env, ".d", &["macbook-pro"])?;
    let dotfiles = SyncService::scan_dotfiles(&config)?;
    let d = scanned(&dotfiles, ".d");
    assert!(d.synced);
    assert!(!d.is_common);
    assert_eq!(d.inherited_from, None);
    Ok(())
}

#[test]
fn ancestor_only_file_is_inherited() -> Result<()> {
    let (env, config) = env()?;
    track(&env, ".e", &["macos"])?;
    let dotfiles = SyncService::scan_dotfiles(&config)?;
    let e = scanned(&dotfiles, ".e");
    assert!(e.synced);
    assert!(!e.is_common);
    assert_eq!(e.inherited_from.as_deref(), Some("macos"));
    Ok(())
}

#[test]
fn unrelated_profile_copy_is_not_listed_as_synced() -> Result<()> {
    let (env, config) = env()?;
    track(&env, ".f", &["linux"])?;
    let dotfiles = SyncService::scan_dotfiles(&config)?;
    // linux is outside the active chain: the file is not managed here.
    assert!(
        !dotfiles
            .iter()
            .any(|d| d.relative_path.to_string_lossy() == ".f" && d.synced),
        "a copy tracked only outside the active chain must not show as synced"
    );
    Ok(())
}
