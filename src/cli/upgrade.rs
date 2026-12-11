//! Upgrade command for checking and installing updates.

use crate::version_check::{check_for_updates_with_result, current_version, UpdateInfo};
use anyhow::{Context, Result};
use std::io::{self, Write};

/// Execute the upgrade command.
pub fn execute(check_only: bool) -> Result<()> {
    println!("🔍 Checking for updates...");
    println!("   Current version: {}", current_version());
    println!();

    // check_for_updates_with_result distinguishes "no update" from "the check
    // itself failed" (network error); reporting the latter as "latest version"
    // would be a false positive.
    let update_info = match check_for_updates_with_result() {
        Ok(update) => update,
        Err(e) => {
            eprintln!("❌ Update check failed: {e}");
            eprintln!("   Your version could not be verified. Try again later.");
            std::process::exit(1);
        }
    };

    match update_info {
        Some(update_info) => {
            println!(
                "🎉 New version available: {} (current: {})",
                update_info.latest_version, update_info.current_version
            );
            println!();
            println!("📝 Release notes: {}", update_info.release_url);
            println!();

            if check_only {
                println!("To update, run:");
                println!("  {}", update_info.install_command());
                println!();
                println!("Or download a binary: {}", UpdateInfo::releases_url());
                println!("Run 'dotstate upgrade' (without --check) to install it now.");
                return Ok(());
            }

            println!("This will run:");
            println!("  {}", update_info.install_command());
            println!();
            print!("Continue? [y/N]: ");
            io::stdout().flush().context("Failed to flush stdout")?;

            let mut confirm = String::new();
            io::stdin()
                .read_line(&mut confirm)
                .context("Failed to read input")?;
            let confirmed = confirm.trim().to_lowercase();
            if confirmed != "y" && confirmed != "yes" {
                println!("Cancelled.");
                return Ok(());
            }

            println!();
            let status = std::process::Command::new("cargo")
                .args(update_info.install_args())
                .status()
                .context("Failed to run cargo (is it installed?)")?;
            if status.success() {
                println!();
                println!("✅ Update complete! Restart dotstate to use the new version.");
            } else {
                eprintln!();
                eprintln!(
                    "❌ cargo install failed with exit code: {}",
                    status.code().unwrap_or(-1)
                );
                eprintln!("   Binaries are also on {}", UpdateInfo::releases_url());
                std::process::exit(1);
            }
        }
        None => {
            println!(
                "✅ You're running the latest version ({})!",
                current_version()
            );
        }
    }

    Ok(())
}
