//! File management commands: list, add, remove, move.

use super::common::{print_error, print_warning, prompt_confirm, CliContext};
use crate::config::Config;
use crate::services::{AddFileResult, HomeChange, SyncService};
use crate::utils::get_home_dir;
use anyhow::{Context, Result};
use std::path::PathBuf;
use tracing::info;

/// Execute the list command.
pub fn cmd_list(verbose: bool) -> Result<()> {
    let config_path = crate::utils::get_config_path();

    let config = Config::load_or_create(&config_path).context("Failed to load configuration")?;

    // No activation precondition: listing only reads the manifest, so it also
    // works after `deactivate` (skill.md lists it as an inspection command).

    // Get manifest
    let manifest = crate::utils::ProfileManifest::load_or_backfill(&config.repo_path)
        .context("Failed to load profile manifest")?;

    let profile_name = &config.active_profile;

    // Resolve the full file list (handles inheritance + common with overrides)
    let resolved_files = manifest
        .resolve_files(profile_name)
        .context("Failed to resolve files for profile")?;

    if resolved_files.is_empty() {
        println!("No files are currently synced.");
        return Ok(());
    }

    let home_dir = dirs::home_dir().context("Failed to get home directory")?;
    let repo_path = &config.repo_path;

    // Show inheritance chain if applicable
    if let Ok(chain) = manifest.inheritance_chain(profile_name) {
        if chain.len() > 1 {
            println!("Inheritance chain: {}", chain.join(" -> "));
            println!();
        }
    }

    // Group files by source
    let common_files: Vec<_> = resolved_files
        .iter()
        .filter(|f| f.source_profile == "common")
        .collect();
    let own_files: Vec<_> = resolved_files
        .iter()
        .filter(|f| f.source_profile == *profile_name)
        .collect();
    let inherited_files: Vec<_> = resolved_files
        .iter()
        .filter(|f| f.source_profile != "common" && f.source_profile != *profile_name)
        .collect();

    // Print common files first
    if !common_files.is_empty() {
        println!(
            "Common files ({}) - shared across all profiles:",
            common_files.len()
        );
        for file in &common_files {
            print_file_info(
                &home_dir,
                repo_path,
                &file.source_profile,
                &file.relative_path,
                false,
                verbose,
            );
        }
        println!();
    }

    // Print inherited files
    if !inherited_files.is_empty() {
        println!("Inherited files ({}):", inherited_files.len());
        for file in &inherited_files {
            print_file_info(
                &home_dir,
                repo_path,
                &file.source_profile,
                &file.relative_path,
                true,
                verbose,
            );
        }
        println!();
    }

    // Print own profile files
    if !own_files.is_empty() {
        println!("Profile files ({}) - {}:", own_files.len(), profile_name);
        for file in &own_files {
            print_file_info(
                &home_dir,
                repo_path,
                &file.source_profile,
                &file.relative_path,
                false,
                verbose,
            );
        }
    }

    Ok(())
}

/// Print file info (symlink path, storage path, optional status)
fn print_file_info(
    home_dir: &std::path::Path,
    repo_path: &std::path::Path,
    source_profile: &str,
    relative_path: &str,
    show_source: bool,
    verbose: bool,
) {
    let symlink_path = home_dir.join(relative_path);
    let repo_file_path = repo_path.join(source_profile).join(relative_path);

    if verbose {
        let repo_file_exists = repo_file_path.exists();

        println!("  {relative_path}");
        println!("    Symlink:   {}", symlink_path.display());
        match symlink_path.symlink_metadata() {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    if symlink_path.exists() {
                        println!("      Status:  ✓ Active symlink");
                    } else {
                        println!("      Status:  ⚠ Broken symlink");
                    }
                } else {
                    println!("      Status:  ⚠ File exists but is not a symlink");
                }
            }
            Err(_) => {
                println!("      Status:  ✗ Not found");
            }
        }
        println!("    Storage:   {}", repo_file_path.display());
        if repo_file_exists {
            println!("      Status:  ✓ Exists");
        } else {
            println!("      Status:  ✗ Not found");
        }
    } else {
        print!("  {relative_path}");
        if show_source {
            println!("  [from {source_profile}]");
        } else {
            println!();
        }
        println!("    Symlink:   {}", symlink_path.display());
        println!("    Storage:   {}", repo_file_path.display());
    }
}

/// The layer a file command acts on: `"common"`, `--profile`, or the active
/// profile. Exits with the `packages --profile` error for an unknown profile.
fn target_layer(ctx: &CliContext, profile: Option<&str>, common: bool) -> String {
    if common {
        return "common".to_string();
    }
    let name = ctx.resolve_profile(profile);
    check_layer(ctx, &name);
    name
}

/// Exit with an error unless `layer` is `"common"` or a profile in the manifest.
fn check_layer(ctx: &CliContext, layer: &str) {
    if layer != "common" && !ctx.profile_exists(layer) {
        print_error(&format!("Profile '{layer}' not found"));
        std::process::exit(1);
    }
}

fn layer_label(layer: &str) -> String {
    if layer == "common" {
        "common files".to_string()
    } else {
        format!("profile '{layer}'")
    }
}

/// Describe what happened to the home path.
fn home_note(relative_path: &str, change: &HomeChange) -> String {
    match change {
        HomeChange::Unchanged => format!("~/{relative_path} is unchanged"),
        HomeChange::Linked(layer) => format!("~/{relative_path} now links to {layer}"),
        HomeChange::Restored => {
            format!("~/{relative_path} is no longer managed and was restored as a regular file")
        }
    }
}

/// Execute the add command.
pub fn cmd_add(path: PathBuf, profile: Option<String>, common: bool, yes: bool) -> Result<()> {
    let ctx = CliContext::load()?;
    let layer = target_layer(&ctx, profile.as_deref(), common);
    let config = &ctx.config;
    let home = get_home_dir();

    let resolved_path = if path.is_absolute() {
        path
    } else {
        std::env::current_dir()?.join(path)
    };

    if !resolved_path.exists() {
        eprintln!("❌ File not found: {resolved_path:?}");
        std::process::exit(1);
    }

    // Compare canonical forms too: a relative path resolves through the real
    // current dir (e.g. /private/var on macOS) while $HOME may name a symlink.
    let canonical_home = home.canonicalize().unwrap_or_else(|_| home.clone());
    let Some(relative) = resolved_path
        .strip_prefix(&home)
        .or_else(|_| resolved_path.strip_prefix(&canonical_home))
        .ok()
        .map(std::path::Path::to_path_buf)
    else {
        eprintln!(
            "❌ {} is not inside your home directory",
            resolved_path.display()
        );
        std::process::exit(1);
    };
    let relative_str = relative.to_string_lossy().to_string();

    if !yes {
        println!(
            "⚠️  Warning: This will copy the following path to {} and, if that copy is the one this machine uses, replace it with a symlink:",
            layer_label(&layer)
        );
        println!("   {}", resolved_path.display());
        if common {
            println!("\n   This file will be shared across ALL profiles.");
        }
        if !prompt_confirm("\n   Continue?")? {
            println!("Cancelled.");
            return Ok(());
        }
    }

    info!("CLI: Adding {} to layer '{}'", relative_str, layer);

    match SyncService::add_file_to_layer(
        config,
        &resolved_path,
        &relative_str,
        &layer,
        config.backup_enabled,
    )? {
        AddFileResult::Success => {
            // Custom files of the active profile are listed in the TUI's file browser.
            if layer == config.active_profile && SyncService::is_custom_file(&relative_str) {
                let mut config = Config::load_or_create(&ctx.config_path)
                    .context("Failed to load configuration")?;
                if !config.custom_files.contains(&relative_str) {
                    config.custom_files.push(relative_str.clone());
                    config.save(&ctx.config_path)?;
                }
            }
            println!("✅ Added {relative_str} to {}", layer_label(&layer));
        }
        AddFileResult::AlreadySynced => {
            println!("ℹ️  {relative_str} is already in {}", layer_label(&layer));
        }
        AddFileResult::ValidationFailed(msg) => {
            eprintln!("❌ {msg}");
            std::process::exit(1);
        }
    }

    Ok(())
}

/// Execute the remove command.
pub fn cmd_remove(path: String, profile: Option<String>, common: bool, yes: bool) -> Result<()> {
    let ctx = CliContext::load()?;
    let layer = target_layer(&ctx, profile.as_deref(), common);
    let config = &ctx.config;

    if !yes {
        println!(
            "⚠️  Warning: This will delete {path} from {}. If this machine uses that copy, it falls back to an inherited copy or is restored as a regular file.",
            layer_label(&layer)
        );
        if !prompt_confirm("   Continue?")? {
            println!("Cancelled.");
            return Ok(());
        }
    }

    info!("CLI: Removing {} from layer '{}'", path, layer);

    match SyncService::remove_file_from_layer(config, &path, &layer)? {
        Some(change) => {
            if layer == config.active_profile {
                let mut config = Config::load_or_create(&ctx.config_path)
                    .context("Failed to load configuration")?;
                config.custom_files.retain(|f| f != &path);
                config.save(&ctx.config_path)?;
            }
            println!(
                "✅ Removed {path} from {}; {}",
                layer_label(&layer),
                home_note(&path, &change)
            );
        }
        None => println!("ℹ️  {path} is not in {}", layer_label(&layer)),
    }

    Ok(())
}

/// Execute the move command.
pub fn cmd_move(
    path: &str,
    to: &str,
    from: Option<String>,
    dedupe_siblings: bool,
    yes: bool,
) -> Result<()> {
    let ctx = CliContext::load()?;
    let config = &ctx.config;
    check_layer(&ctx, to);
    let from = match from {
        Some(f) => {
            check_layer(&ctx, &f);
            f
        }
        None => SyncService::move_source(config, path).unwrap_or_else(|e| {
            print_error(&e.to_string());
            std::process::exit(1);
        }),
    };

    let siblings = SyncService::sibling_copies(&config.repo_path, path, &from, to)?;
    let dedupe: Vec<String> = if dedupe_siblings {
        siblings
            .iter()
            .filter(|s| s.same_content)
            .map(|s| s.profile.clone())
            .collect()
    } else {
        Vec::new()
    };

    if !yes {
        println!(
            "Move {path} from {} to {}?",
            layer_label(&from),
            layer_label(to)
        );
        if !dedupe.is_empty() {
            println!(
                "   Also delete the identical copies in: {}",
                dedupe.join(", ")
            );
        }
        if !prompt_confirm("   Continue?")? {
            println!("Cancelled.");
            return Ok(());
        }
    }

    let change = SyncService::move_file(config, path, &from, to, &dedupe)?;

    // Keep config.custom_files (the TUI file browser's custom-file list) in
    // sync with the move, the way add and remove do.
    let active = config.active_profile.as_str();
    if from == active || to == active {
        let mut config = Config::load_or_create(&ctx.config_path)
            .context("Failed to load configuration")?;
        if from == active {
            config.custom_files.retain(|f| f != path);
        }
        if to == active
            && SyncService::is_custom_file(path)
            && !config.custom_files.iter().any(|f| f == path)
        {
            config.custom_files.push(path.to_string());
        }
        config.save(&ctx.config_path)?;
    }

    println!(
        "✅ Moved {path} from {} to {}; {}",
        layer_label(&from),
        layer_label(to),
        home_note(path, &change)
    );

    for s in siblings.iter().filter(|s| !dedupe.contains(&s.profile)) {
        let what = if s.same_content {
            "an identical copy (pass --dedupe-siblings to delete it)"
        } else {
            "a different copy, which still overrides the moved file there"
        };
        print_warning(&format!("Profile '{}' keeps {what}", s.profile));
    }

    Ok(())
}
