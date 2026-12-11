//! CLI integration tests for `dotstate move` and `config.custom_files`.
//!
//! Spawns the real binary with every directory pointed at the test's temp dir
//! (same isolation as `cli_files_layers.rs`).
//!
//! `add` puts a custom file of the active profile into `config.custom_files`
//! (shown by the TUI file browser); `remove` keeps the entry, because the list
//! persists after unsync. `move` follows both: moving in adds, moving out keeps.

mod common;

use anyhow::Result;
use common::TestEnv;
use std::process::{Command, Stdio};

fn env() -> Result<TestEnv> {
    TestEnv::new()
        .with_profile("macos")
        .with_profile("macbook-pro")
        .with_activated_profile("macbook-pro")
        .with_git()
        .build()
}

/// Run the binary; returns (success, stdout + stderr).
fn run(env: &TestEnv, args: &[&str]) -> (bool, String) {
    let base = env.config_dir.parent().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_dotstate"))
        .args(args)
        .current_dir(&env.home_dir)
        .env("DOTSTATE_TEST_HOME", &env.home_dir)
        .env("DOTSTATE_TEST_CONFIG_DIR", &env.config_dir)
        .env("DOTSTATE_TEST_BACKUP_DIR", &env.backup_dir)
        .env("HOME", &env.home_dir)
        .env("XDG_CONFIG_HOME", base.join("xdg-config"))
        .env("XDG_CACHE_HOME", base.join("cache"))
        .env("XDG_DATA_HOME", base.join("xdg-data"))
        .env("NO_COLOR", "1")
        .env_remove("DOTSTATE_GITHUB_TOKEN")
        .stdin(Stdio::null())
        .output()
        .expect("failed to spawn dotstate binary");
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

/// "mytool-config" is not a default dotfile path, so the service treats it as
/// a custom file (`SyncService::is_custom_file`).
#[test]
fn move_into_the_active_profile_adds_the_custom_file_and_moving_out_keeps_it() -> Result<()> {
    let env = env()?;
    let file = "mytool-config";
    std::fs::write(env.home_path(file), "cfg")?;

    // Added to a non-active profile: it must not enter the active profile's
    // custom-file list.
    let (ok, out) = run(&env, &["add", file, "--profile", "macos", "--yes"]);
    assert!(ok, "{out}");
    assert!(
        !env.load_config()?.custom_files.contains(&file.to_string()),
        "a non-active profile's file is not a custom file of the active profile"
    );

    // Moved into the active profile: it joins the custom-file list.
    let (ok, out) = run(&env, &["move", file, "--to", "macbook-pro", "--yes"]);
    assert!(ok, "{out}");
    assert!(
        env.load_config()?.custom_files.contains(&file.to_string()),
        "moving into the active profile must add the custom file"
    );

    // Moved back out: the entry stays, the same way `remove` keeps it.
    let (ok, out) = run(&env, &["move", file, "--to", "macos", "--yes"]);
    assert!(ok, "{out}");
    assert!(
        env.load_config()?.custom_files.contains(&file.to_string()),
        "moving out of the active profile keeps the custom file, like remove"
    );
    Ok(())
}
