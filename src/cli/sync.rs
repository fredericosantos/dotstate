//! Sync command for synchronizing with remote repository.

use crate::config::{Config, RepoMode};
use crate::git::GitManager;
use crate::services::ProfileService;
use anyhow::{Context, Result};
use tracing::{info, warn};

/// Execute the sync command.
pub fn execute(message: Option<String>) -> Result<()> {
    info!("CLI: sync command executed");
    let config_path = crate::utils::get_config_path();

    let config = Config::load_or_create(&config_path).context("Failed to load configuration")?;

    // Check if repository is configured (either GitHub or Local mode)
    if !config.is_repo_configured() {
        warn!("CLI sync: Repository not configured");
        eprintln!("❌ Repository not configured. Please run 'dotstate' to set up repository sync.");
        std::process::exit(1);
    }

    let repo_path = &config.repo_path;

    // Refuse to initialise a repo at the configured path: a missing
    // directory means there is nothing to sync yet (matching
    // `GitService::sync`). `open_or_init` would silently create a stray
    // empty repo, and the first pull would then fail with a confusing
    // "Remote 'origin' not found".
    if !repo_path.exists() {
        anyhow::bail!(
            "Repository not found at {repo_path:?}\n\nPlease sync some files first, \
             or run 'dotstate' to set up the repository."
        );
    }

    let git_mgr = GitManager::open_or_init(repo_path).context("Failed to open repository")?;

    // Sync needs an 'origin' remote: without one the pull/push below would
    // fail mid-sync with a confusing error. Report the misconfiguration up
    // front, before any commit is made (matching `GitService::sync`).
    if !git_mgr.has_remote("origin") {
        anyhow::bail!(
            "No 'origin' remote configured for {repo_path:?}\n\n\
             Add one with: git remote add origin <url>"
        );
    }

    // The storage repo is always on `main`; the fallback only matters in a
    // broken repo where the branch is unreadable.
    let branch = git_mgr
        .get_current_branch()
        .unwrap_or_else(|| "main".to_string());

    // Get token based on repo mode (None for Local mode)
    let token_string = match config.repo_mode {
        RepoMode::Local => None,
        RepoMode::GitHub => config.get_github_token(),
    };
    let token = token_string.as_deref();

    // Only require token for GitHub mode
    if matches!(config.repo_mode, RepoMode::GitHub) && token.is_none() {
        eprintln!("❌ GitHub token not found.");
        eprintln!();
        eprintln!("Please provide a GitHub token using one of these methods:");
        eprintln!("  1. Set the DOTSTATE_GITHUB_TOKEN environment variable:");
        eprintln!("     export DOTSTATE_GITHUB_TOKEN=ghp_your_token_here");
        eprintln!("  2. Configure it in the TUI by running 'dotstate'");
        eprintln!();
        eprintln!("Create a token at: https://github.com/settings/tokens");
        eprintln!("Required scope: repo (full control of private repositories)");
        std::process::exit(1);
    }

    // Whether this sync run created the commit that a failed pull/push
    // must undo.
    let mut made_commit = false;

    if git_mgr.has_uncommitted_changes().unwrap_or(false) {
        println!("📝 Committing changes...");
        let commit_msg = message.unwrap_or_else(|| {
            git_mgr
                .generate_commit_message()
                .unwrap_or_else(|_| "Update dotfiles".to_string())
        });
        // Track whether this run made the commit: a failed pull/push must
        // undo it (matching `GitService::sync` and the CHANGELOG promise).
        match git_mgr
            .commit_all(&commit_msg)
            .context("Failed to commit changes")
        {
            Ok(true) => made_commit = true,
            Ok(false) => println!("   Nothing to commit."),
            Err(e) => return Err(e),
        }
    } else {
        println!("📝 No local changes to commit.");
    }

    println!("📥 Pulling changes from remote...");
    let pulled_count = match git_mgr
        .pull_with_rebase("origin", &branch, token)
        .context("Failed to pull from remote")
    {
        Ok(count) => count,
        Err(e) => {
            if made_commit {
                undo_sync_commit(&git_mgr, "pull");
            }
            return Err(e);
        }
    };

    let push_dest = match config.repo_mode {
        RepoMode::GitHub => "GitHub",
        RepoMode::Local => "remote",
    };
    println!("📤 Pushing to {push_dest}...");
    if let Err(e) = git_mgr
        .push("origin", &branch, token)
        .context("Failed to push to remote")
    {
        if made_commit {
            undo_sync_commit(&git_mgr, "push");
        }
        return Err(e);
    }

    if pulled_count > 0 {
        info!("CLI sync completed: pulled {} commit(s)", pulled_count);
        println!(
            "✅ Successfully synced with remote! Pulled {pulled_count} change(s) from remote."
        );

        // Ensure symlinks for any new files pulled from remote
        println!("🔗 Checking for new files to symlink...");
        match ProfileService::ensure_profile_symlinks(
            repo_path,
            &config.active_profile,
            config.backup_enabled,
        ) {
            Ok((created, _skipped, errors)) => {
                if created > 0 {
                    println!("   Created {created} symlink(s) for new files.");
                } else {
                    println!("   All files already have symlinks.");
                }
                if !errors.is_empty() {
                    eprintln!("⚠️  Warning: {} error(s) creating symlinks:", errors.len());
                    for error in errors {
                        eprintln!("   {error}");
                    }
                }
            }
            Err(e) => {
                warn!("Failed to ensure symlinks after pull: {}", e);
                eprintln!("⚠️  Warning: Failed to create symlinks for new files: {e}");
            }
        }

        // Also ensure common symlinks
        match ProfileService::ensure_common_symlinks(repo_path, config.backup_enabled) {
            Ok((created, _skipped, errors)) => {
                if created > 0 {
                    println!("   Created {created} common symlink(s).");
                }
                if !errors.is_empty() {
                    eprintln!(
                        "⚠️  Warning: {} error(s) creating common symlinks:",
                        errors.len()
                    );
                    for error in errors {
                        eprintln!("   {error}");
                    }
                }
            }
            Err(e) => {
                warn!("Failed to ensure common symlinks after pull: {}", e);
                eprintln!("⚠️  Warning: Failed to create common symlinks: {e}");
            }
        }
    } else {
        info!("CLI sync completed: no changes pulled");
        println!("✅ Successfully synced with remote! No changes pulled from remote.");
    }
    Ok(())
}

/// Undo the commit this sync run made, so the user's changes stay staged
/// and a retry works (matching `GitService::sync`).
fn undo_sync_commit(git_mgr: &GitManager, stage: &str) {
    match git_mgr.reset_soft_head() {
        Ok(()) => {
            println!("⏪ The commit has been undone. Your changes are still staged.");
            println!("   Failed to {stage}; fix the issue and sync again.");
        }
        Err(e) => {
            warn!("Failed to undo the sync commit after a failed {stage}: {e}");
            eprintln!("⚠️  Failed to undo the sync commit: {e}");
            eprintln!("   You may need to run: git reset --soft HEAD~1");
        }
    }
}
