//! CLI module for `DotState` command-line interface.
//!
//! This module provides a modular structure for CLI commands:
//! - `common` - Shared utilities (`CliContext`, prompts, output helpers)
//! - `sync` - Sync with remote repository
//! - `files` - File management (list, add, remove)
//! - `profiles` - Profile activation/deactivation
//! - `packages` - Package management
//! - `doctor` - Diagnostics
//! - `info` - Help, logs, config, repository info
//! - `upgrade` - Update checker
//! - `skill` - Built-in agent skill (`--skill`)

mod common;
mod completions;
mod doctor;
mod files;
mod info;
pub mod packages;
mod profiles;
pub mod skill;
mod sync;
mod upgrade;

// Re-export common utilities for use by CLI commands
pub use common::*;

// Re-export packages command enum for external use
pub use packages::PackagesCommand;

use anyhow::Result;
use clap::{Parser, Subcommand};
use clap_complete::Shell;
use std::path::PathBuf;

/// A friendly TUI tool for managing dotfiles with git sync (GitHub or local)
#[derive(Parser, Debug)]
#[command(name = "dotstate", version, about = "A friendly TUI tool for managing dotfiles with git sync (GitHub or local)", long_about = None, disable_help_subcommand = true, arg_required_else_help = false)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Commands>,

    /// Disable colors in the TUI (also respects `NO_COLOR` env var)
    #[arg(long, global = true)]
    pub no_colors: bool,

    /// Print the built-in agent skill (`SKILL.md`) for AI coding agents, and exit
    #[arg(long)]
    pub skill: bool,

    /// With --skill: install the skill to ~/.claude/skills/dotstate/SKILL.md
    #[arg(long, requires = "skill")]
    pub install: bool,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Sync with remote: commit, pull (with rebase), and push
    Sync {
        /// Custom commit message
        #[arg(short, long)]
        message: Option<String>,
    },
    /// List all synced files
    List {
        /// Show detailed information
        #[arg(short, long)]
        verbose: bool,
    },
    /// Add a file to sync
    Add {
        /// Path to the file to add
        path: PathBuf,
        /// Target profile (defaults to active profile). Any profile works, no switch needed
        #[arg(short, long, conflicts_with = "common")]
        profile: Option<String>,
        /// Add as a common file (shared across all profiles)
        #[arg(long)]
        common: bool,
        /// Skip confirmation prompt
        #[arg(short, long)]
        yes: bool,
    },
    /// Remove a file from sync
    Remove {
        /// Path to the file to remove (relative to home directory, e.g., ".zshrc")
        path: String,
        /// Target profile (defaults to active profile). Any profile works, no switch needed
        #[arg(short, long, conflicts_with = "common")]
        profile: Option<String>,
        /// Remove from common files (shared across all profiles)
        #[arg(long)]
        common: bool,
        /// Skip confirmation prompt
        #[arg(short, long)]
        yes: bool,
    },
    /// Move a file between profiles and common, keeping its content
    Move {
        /// Path to the file (relative to home directory, e.g., ".zshenv.d/50-rex.zsh")
        path: String,
        /// Destination: a profile name or "common"
        #[arg(long)]
        to: String,
        /// Source: a profile name or "common". Needed only when the file is in
        /// more than one layer and the active profile does not use one of them
        #[arg(long)]
        from: Option<String>,
        /// Also remove copies with the same content from profiles that would
        /// inherit the file from the destination
        #[arg(long)]
        dedupe_siblings: bool,
        /// Skip confirmation prompt
        #[arg(short, long)]
        yes: bool,
    },
    /// Activate the symlinks, restores app state after deactivation.
    Activate,
    /// Deactivate symlinks. this might be useful if you are going to uninstall dotstate or you need the original files.
    Deactivate,
    /// Get or switch the active profile
    Profile {
        #[command(subcommand)]
        command: Option<ProfileCommand>,
    },
    /// Run diagnostics and optionally fix issues
    Doctor {
        /// Attempt to auto-fix detected issues
        #[arg(long)]
        fix: bool,
        /// Show detailed diagnostic information
        #[arg(short, long)]
        verbose: bool,
        /// Output results as JSON for scripting
        #[arg(long)]
        json: bool,
    },
    /// Shows the log file location
    Logs,
    /// Configuration file location
    Config,
    /// Repository location
    Repository,
    /// Show help for a specific command
    Help {
        /// Command to show help for
        command: Option<String>,
    },
    /// Check for updates and optionally upgrade `DotState`
    Upgrade {
        /// Check for updates without prompting to install
        #[arg(long)]
        check: bool,
    },
    /// Manage packages for profiles
    Packages {
        #[command(subcommand)]
        command: PackagesCommand,
    },
    /// Generate command-line completions
    #[clap(alias = "completion")]
    Completions {
        /// The shell to generate completions for
        shell: Option<Shell>,
    },
}

#[derive(Subcommand, Debug, Clone, PartialEq, Eq, Default)]
pub enum ProfileCommand {
    #[default]
    /// Print the current profile
    Current,
    /// List all profiles
    List,
    /// Switch to a different profile
    Switch {
        /// Name of the target profile
        name: String,
    },
}

impl Cli {
    /// Execute the CLI command
    pub fn execute(self) -> Result<()> {
        if self.skill {
            return skill::execute(self.install);
        }
        match self.command {
            Some(Commands::Sync { message }) => sync::execute(message),
            Some(Commands::List { verbose }) => files::cmd_list(verbose),
            Some(Commands::Add {
                path,
                profile,
                common,
                yes,
            }) => files::cmd_add(path, profile, common, yes),
            Some(Commands::Remove {
                path,
                profile,
                common,
                yes,
            }) => files::cmd_remove(path, profile, common, yes),
            Some(Commands::Move {
                path,
                to,
                from,
                dedupe_siblings,
                yes,
            }) => files::cmd_move(&path, &to, from, dedupe_siblings, yes),
            Some(Commands::Activate) => profiles::cmd_activate(),
            Some(Commands::Deactivate) => profiles::cmd_deactivate(),
            Some(Commands::Profile { command }) => profiles::execute(command.unwrap_or_default()),
            Some(Commands::Doctor { fix, verbose, json }) => doctor::execute(fix, verbose, json),
            Some(Commands::Help { command }) => info::cmd_help(command),
            Some(Commands::Logs) => info::cmd_logs(),
            Some(Commands::Config) => info::cmd_config(),
            Some(Commands::Repository) => info::cmd_repository(),
            Some(Commands::Upgrade { check }) => upgrade::execute(check),
            Some(Commands::Packages { command }) => packages::execute(command),
            Some(Commands::Completions { shell }) => completions::generate(shell),
            None => {
                // No command provided: main() launches the TUI itself and
                // only calls execute() with a command, so this arm is a
                // no-op for library callers.
                Ok(())
            }
        }
    }
}
