//! Package management CLI commands.
//!
//! This module provides CLI commands for managing packages in profiles:
//! - `list` - List packages for a profile
//! - `add` - Add a package to a profile
//! - `remove` - Remove a package from a profile
//! - `check` - Check installation status of packages
//! - `install` - Install all missing packages
//! - `help` - Show help for packages commands

use crate::cli::common::{
    parse_manager, print_error, print_success, print_warning, prompt_confirm, prompt_manager,
    prompt_select_with_suffix, prompt_string, prompt_string_optional, CliContext,
};
use crate::services::{PackageCheckStatus, PackageCreationParams, PackageScope, PackageService};
use crate::utils::profile_manifest::Package;
use anyhow::Result;
use clap::Subcommand;
use tracing::warn;

#[derive(Subcommand, Debug)]
pub enum PackagesCommand {
    /// List packages for a profile
    List {
        /// Target profile (defaults to active profile)
        #[arg(short, long, conflicts_with = "common")]
        profile: Option<String>,
        /// Show detailed package information
        #[arg(short, long)]
        verbose: bool,
        /// List common packages (shared across all profiles)
        #[arg(long)]
        common: bool,
    },
    /// Add a package to a profile
    Add {
        /// Target profile (defaults to active profile)
        #[arg(short, long, conflicts_with = "common")]
        profile: Option<String>,
        /// Package display name
        #[arg(short, long)]
        name: Option<String>,
        /// Package manager (brew, cargo, apt, npm, pip, custom, etc.)
        #[arg(short, long)]
        manager: Option<String>,
        /// Binary name to check for existence
        #[arg(short, long)]
        binary: Option<String>,
        /// Optional description
        #[arg(long)]
        description: Option<String>,
        /// Package name in the manager (defaults to binary name)
        #[arg(long)]
        package_name: Option<String>,
        /// Install command (required for custom manager)
        #[arg(long)]
        install_command: Option<String>,
        /// Command to check if package exists (optional, for custom)
        #[arg(long)]
        existence_check: Option<String>,
        /// Add to common packages (shared across all profiles)
        #[arg(long)]
        common: bool,
    },
    /// Remove a package from a profile
    Remove {
        /// Target profile (defaults to active profile)
        #[arg(short, long, conflicts_with = "common")]
        profile: Option<String>,
        /// Skip confirmation prompt
        #[arg(short, long)]
        yes: bool,
        /// Package name to remove
        name: Option<String>,
        /// Remove from common packages (shared across all profiles)
        #[arg(long)]
        common: bool,
    },
    /// Check installation status of packages
    Check {
        /// Target profile (defaults to active profile)
        #[arg(short, long, conflicts_with = "common")]
        profile: Option<String>,
        /// Check common packages (shared across all profiles)
        #[arg(long)]
        common: bool,
    },
    /// Install all missing packages
    Install {
        /// Target profile (defaults to active profile)
        #[arg(short, long, conflicts_with = "common")]
        profile: Option<String>,
        /// Show package manager output
        #[arg(short, long)]
        verbose: bool,
        /// Install missing common packages (shared across all profiles)
        #[arg(long)]
        common: bool,
    },
    /// Show help for packages commands
    Help {
        /// Command to show help for
        command: Option<String>,
    },
}

/// Execute a packages subcommand.
pub fn execute(command: PackagesCommand) -> Result<()> {
    match command {
        PackagesCommand::List {
            profile,
            verbose,
            common,
        } => cmd_list(profile, verbose, common),
        PackagesCommand::Add {
            profile,
            name,
            manager,
            binary,
            description,
            package_name,
            install_command,
            existence_check,
            common,
        } => cmd_add(
            profile,
            name,
            manager,
            binary,
            description,
            package_name,
            install_command,
            existence_check,
            common,
        ),
        PackagesCommand::Remove {
            profile,
            yes,
            name,
            common,
        } => cmd_remove(profile, yes, name, common),
        PackagesCommand::Check { profile, common } => cmd_check(profile, common),
        PackagesCommand::Install {
            profile,
            verbose,
            common,
        } => cmd_install(profile, verbose, common),
        PackagesCommand::Help { command } => cmd_help(command),
    }
}

fn cmd_help(command: Option<String>) -> Result<()> {
    match command.as_deref() {
        Some("list") => {
            println!("Usage: dotstate packages list [OPTIONS]");
            println!();
            println!("List packages for a profile");
            println!();
            println!("Options:");
            println!("  -p, --profile <NAME>  Target profile (defaults to active profile)");
            println!("  -v, --verbose         Show detailed package information");
            println!("      --common          List common packages (shared across all profiles)");
        }
        Some("add") => {
            println!("Usage: dotstate packages add [OPTIONS]");
            println!();
            println!("Add a package to a profile");
            println!();
            println!("Options:");
            println!("  -p, --profile <NAME>       Target profile (defaults to active profile)");
            println!("  -n, --name <NAME>          Package display name");
            println!("  -m, --manager <MANAGER>    Package manager (brew, cargo, apt, npm, pip, custom, etc.)");
            println!("  -b, --binary <NAME>        Binary name to check for existence");
            println!("      --description <TEXT>   Optional description");
            println!("      --package-name <NAME>  Package name in the manager (defaults to binary name)");
            println!(
                "      --install-command <CMD>  Install command (required for custom manager)"
            );
            println!(
                "      --existence-check <CMD>  Command to check if package exists (optional)"
            );
            println!(
                "      --common              Add to common packages (shared across all profiles)"
            );
            println!();
            println!("Examples:");
            println!("  dotstate packages add -n ripgrep -m brew -b rg");
            println!("  dotstate packages add --profile Work -n neovim -m apt -b nvim");
            println!("  dotstate packages add  # Interactive mode");
        }
        Some("remove") => {
            println!("Usage: dotstate packages remove [OPTIONS] [NAME]");
            println!();
            println!("Remove a package from a profile");
            println!();
            println!("Options:");
            println!("  -p, --profile <NAME>  Target profile (defaults to active profile)");
            println!("  -y, --yes             Skip confirmation prompt");
            println!(
                "      --common          Remove from common packages (shared across all profiles)"
            );
            println!();
            println!("Examples:");
            println!("  dotstate packages remove ripgrep");
            println!("  dotstate packages remove --profile Work neovim");
            println!("  dotstate packages remove  # Interactive selection");
        }
        Some("check") => {
            println!("Usage: dotstate packages check [OPTIONS]");
            println!();
            println!("Check installation status of packages");
            println!();
            println!("Options:");
            println!("  -p, --profile <NAME>  Target profile (defaults to active profile)");
            println!("      --common          Check common packages (shared across all profiles)");
        }
        Some("install") => {
            println!("Usage: dotstate packages install [OPTIONS]");
            println!();
            println!("Install all missing packages for a profile");
            println!();
            println!("Options:");
            println!("  -p, --profile <NAME>  Target profile (defaults to active profile)");
            println!("  -v, --verbose         Show package manager output");
            println!("      --common          Install missing common packages (shared across all profiles)");
        }
        Some(cmd) => {
            eprintln!("Unknown command: {cmd}");
            eprintln!("Available commands: list, add, remove, check, install");
            std::process::exit(1);
        }
        None => {
            println!("dotstate packages - Manage packages for profiles");
            println!();
            println!("Usage: dotstate packages <COMMAND>");
            println!();
            println!("Commands:");
            println!("  list     List packages for a profile");
            println!("  add      Add a package to a profile");
            println!("  remove   Remove a package from a profile");
            println!("  check    Check installation status of packages");
            println!("  install  Install all missing packages");
            println!("  help     Show help for a command");
            println!();
            println!("Options:");
            println!("  -h, --help  Print help");
            println!();
            println!("Run 'dotstate packages help <command>' for more info on a command.");
        }
    }
    Ok(())
}

fn cmd_list(profile: Option<String>, verbose: bool, common: bool) -> Result<()> {
    let ctx = CliContext::load()?;

    if common {
        let packages = PackageService::get_common_packages(&ctx.config.repo_path)?;
        if packages.is_empty() {
            println!("No common packages configured.");
            println!("Use 'dotstate packages add --common' to add shared packages.");
            return Ok(());
        }
        println!("Common packages (shared across all profiles):\n");
        print_package_list(&packages, verbose, true, "common", &[]);
        return Ok(());
    }

    let profile_name = ctx.resolve_profile(profile.as_deref());

    if !ctx.profile_exists(&profile_name) {
        print_error(&format!("Profile '{profile_name}' not found"));
        std::process::exit(1);
    }

    let is_active = ctx.is_active_profile(&profile_name);
    let packages = PackageService::get_resolved_packages(&ctx.config.repo_path, &profile_name)?;

    if packages.is_empty() {
        println!("No packages configured for profile '{profile_name}'");
        println!("Use 'dotstate packages add' to add packages.");
        return Ok(());
    }

    println!("Packages for profile '{profile_name}':\n");
    // The resolved list includes common packages; they cache under "common" so
    // the TUI (and later `--common` runs) find their status where it belongs.
    print_package_list(
        &packages,
        verbose,
        is_active,
        &profile_name,
        &ctx.manifest.common.packages,
    );

    Ok(())
}

/// Cache scope for one resolved package: common packages (matched by name, the
/// cache key is name-only) cache under "common" — where the TUI and the
/// `--common` paths read common statuses — everything else under the listing
/// profile's own scope.
fn package_cache_scope<'a>(
    package: &Package,
    common_packages: &[Package],
    profile_scope: &'a str,
) -> &'a str {
    if common_packages.iter().any(|p| p.name == package.name) {
        "common"
    } else {
        profile_scope
    }
}

/// Shared logic for listing packages with optional status checking.
///
/// When `check_status` is true, each package's installation status is checked,
/// cached under its [`package_cache_scope`] scope, and displayed. Otherwise only
/// name/manager are shown. `common_packages` is the manifest's common list, used
/// to tell common entries in a resolved list apart from profile ones.
fn print_package_list(
    packages: &[Package],
    verbose: bool,
    check_status: bool,
    cache_scope: &str,
    common_packages: &[Package],
) {
    use crate::utils::package_cache::PackageCache;

    let mut cache = PackageCache::new().unwrap_or_default();
    let mut installed_count = 0;
    let mut missing_count = 0;

    for package in packages {
        let manager_str = format!("{:?}", package.manager).to_lowercase();

        let status_str = if check_status {
            let check_result = PackageService::check_package(package);
            let (installed, status) = match check_result.status {
                PackageCheckStatus::Installed => {
                    installed_count += 1;
                    (Some(true), "\u{2713} installed".to_string())
                }
                PackageCheckStatus::NotInstalled => {
                    missing_count += 1;
                    (Some(false), "\u{2717} not installed".to_string())
                }
                PackageCheckStatus::Error(ref e) => (None, format!("? {e}")),
                PackageCheckStatus::Unknown => (None, "? unknown".to_string()),
            };

            if let Some(is_installed) = installed {
                if let Err(e) = cache.update_status(
                    package_cache_scope(package, common_packages, cache_scope),
                    &package.name,
                    is_installed,
                    None,
                    None,
                ) {
                    warn!(
                        "Failed to update package cache for '{}': {}",
                        package.name, e
                    );
                }
            }

            Some(status)
        } else {
            None
        };

        if verbose {
            println!("  {}", package.name);
            println!("    Manager: {manager_str}");
            if let Some(ref pkg_name) = package.package_name {
                println!("    Package: {pkg_name}");
            }
            println!("    Binary: {}", package.binary_name);
            if let Some(ref desc) = package.description {
                println!("    Description: {desc}");
            }
            if let Some(ref cmd) = package.install_command {
                println!("    Install: {cmd}");
            }
            if let Some(ref check) = package.existence_check {
                println!("    Check: {check}");
            }
            if let Some(ref status) = status_str {
                println!("    Status: {status}");
            }
            println!();
        } else if let Some(ref status) = status_str {
            println!("  {:<12} {:<8} {}", package.name, manager_str, status);
        } else {
            println!("  {:<12} {}", package.name, manager_str);
        }
    }

    if check_status {
        println!(
            "\n{} packages ({} installed, {} missing)",
            packages.len(),
            installed_count,
            missing_count
        );
    } else {
        println!("\n{} packages", packages.len());
    }
}

/// Print the service's collision/validation error and exit non-zero; otherwise pass the value through.
fn exit_on_name_clash<T>(result: Result<T>) -> T {
    match result {
        Ok(v) => v,
        Err(e) => {
            print_error(&e.to_string());
            std::process::exit(1);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn cmd_add(
    profile: Option<String>,
    name: Option<String>,
    manager: Option<String>,
    binary: Option<String>,
    description: Option<String>,
    package_name: Option<String>,
    install_command: Option<String>,
    existence_check: Option<String>,
    common: bool,
) -> Result<()> {
    let ctx = CliContext::load()?;

    if common {
        return cmd_add_common(
            name,
            manager,
            binary,
            description,
            package_name,
            install_command,
            existence_check,
            &ctx,
        );
    }

    let profile_name = ctx.resolve_profile(profile.as_deref());

    // Validate profile exists
    if !ctx.profile_exists(&profile_name) {
        print_error(&format!("Profile '{profile_name}' not found"));
        std::process::exit(1);
    }

    let is_active = ctx.is_active_profile(&profile_name);

    // Prompt for missing required fields
    let name = match name {
        Some(n) => n,
        None => prompt_string("Name", None)?,
    };

    let manager = match manager {
        Some(m) => parse_manager(&m).ok_or_else(|| {
            anyhow::anyhow!(
                "Invalid manager '{m}'. Valid: brew, apt, cargo, npm, pip, custom, etc."
            )
        })?,
        None => prompt_manager(is_active)?,
    };

    // Fail before prompting for the remaining fields; `add_package` re-checks on write.
    exit_on_name_clash(PackageService::ensure_name_available(
        &ctx.config.repo_path,
        PackageScope::Profile(&profile_name),
        &name,
        &manager,
        None,
    ));

    let is_custom = matches!(
        manager,
        crate::utils::profile_manifest::PackageManager::Custom
    );

    let binary = match binary {
        Some(b) => b,
        None => prompt_string("Binary name", None)?,
    };

    // For non-custom, get package_name (defaults to binary)
    let pkg_name = if is_custom {
        if package_name.is_some() {
            print_warning("--package-name has no effect for the custom manager; ignoring it");
        }
        String::new()
    } else {
        match package_name {
            Some(p) => p,
            None => prompt_string("Package name in manager", Some(&binary))?,
        }
    };

    // For custom, get install_command (required)
    let install_cmd = if is_custom {
        match install_command {
            Some(c) => c,
            None => prompt_string("Install command", None)?,
        }
    } else {
        String::new()
    };

    // For custom, get existence_check (optional)
    let exist_check = if is_custom {
        match existence_check {
            Some(c) => Some(c),
            None => prompt_string_optional("Existence check")?,
        }
    } else {
        None
    };

    // Description is always optional
    let desc = match description {
        Some(d) => d,
        None => prompt_string_optional("Description")?.unwrap_or_default(),
    };

    // Validate
    let validation = PackageService::validate_package(
        &name,
        &binary,
        is_custom,
        &pkg_name,
        &install_cmd,
        Some(&manager),
    );

    if !validation.is_valid {
        print_error(
            &validation
                .error_message
                .unwrap_or_else(|| "Validation failed".to_string()),
        );
        std::process::exit(1);
    }

    // Create package
    let package = PackageService::create_package(PackageCreationParams {
        name: &name,
        description: &desc,
        manager: manager.clone(),
        is_custom,
        package_name: &pkg_name,
        binary_name: &binary,
        install_command: &install_cmd,
        existence_check: exist_check.as_deref().unwrap_or(""),
        manager_check: "",
    });

    // Add to profile
    exit_on_name_clash(PackageService::add_package(
        &ctx.config.repo_path,
        &profile_name,
        package,
    ));

    print_success(&format!(
        "Package '{name}' added to profile '{profile_name}'"
    ));

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_add_common(
    name: Option<String>,
    manager: Option<String>,
    binary: Option<String>,
    description: Option<String>,
    package_name: Option<String>,
    install_command: Option<String>,
    existence_check: Option<String>,
    ctx: &CliContext,
) -> Result<()> {
    let name = match name {
        Some(n) => n,
        None => prompt_string("Name", None)?,
    };

    let manager = match manager {
        Some(m) => parse_manager(&m).ok_or_else(|| {
            anyhow::anyhow!(
                "Invalid manager '{m}'. Valid: brew, apt, cargo, npm, pip, custom, etc."
            )
        })?,
        None => prompt_manager(true)?,
    };

    // Fail before prompting for the remaining fields; `add_common_package` re-checks on write.
    exit_on_name_clash(PackageService::ensure_name_available(
        &ctx.config.repo_path,
        PackageScope::Common,
        &name,
        &manager,
        None,
    ));

    let is_custom = matches!(
        manager,
        crate::utils::profile_manifest::PackageManager::Custom
    );

    let binary = match binary {
        Some(b) => b,
        None => prompt_string("Binary name", None)?,
    };

    let pkg_name = if is_custom {
        if package_name.is_some() {
            print_warning("--package-name has no effect for the custom manager; ignoring it");
        }
        String::new()
    } else {
        match package_name {
            Some(p) => p,
            None => prompt_string("Package name in manager", Some(&binary))?,
        }
    };

    let install_cmd = if is_custom {
        match install_command {
            Some(c) => c,
            None => prompt_string("Install command", None)?,
        }
    } else {
        String::new()
    };

    let exist_check = if is_custom {
        match existence_check {
            Some(c) => Some(c),
            None => prompt_string_optional("Existence check")?,
        }
    } else {
        None
    };

    let desc = match description {
        Some(d) => d,
        None => prompt_string_optional("Description")?.unwrap_or_default(),
    };

    let validation = PackageService::validate_package(
        &name,
        &binary,
        is_custom,
        &pkg_name,
        &install_cmd,
        Some(&manager),
    );
    if !validation.is_valid {
        print_error(
            &validation
                .error_message
                .unwrap_or_else(|| "Validation failed".to_string()),
        );
        std::process::exit(1);
    }

    let package = PackageService::create_package(PackageCreationParams {
        name: &name,
        description: &desc,
        manager: manager.clone(),
        is_custom,
        package_name: &pkg_name,
        binary_name: &binary,
        install_command: &install_cmd,
        existence_check: exist_check.as_deref().unwrap_or(""),
        manager_check: "",
    });

    exit_on_name_clash(PackageService::add_common_package(
        &ctx.config.repo_path,
        package,
    ));
    print_success(&format!(
        "Common package '{name}' added (shared across all profiles)"
    ));
    Ok(())
}

fn cmd_remove(
    profile: Option<String>,
    yes: bool,
    name: Option<String>,
    common: bool,
) -> Result<()> {
    let ctx = CliContext::load()?;

    if common {
        return cmd_remove_common(yes, name, &ctx);
    }

    let profile_name = ctx.resolve_profile(profile.as_deref());

    // Validate profile exists
    if !ctx.profile_exists(&profile_name) {
        print_error(&format!("Profile '{profile_name}' not found"));
        std::process::exit(1);
    }

    let packages = PackageService::get_packages(&ctx.config.repo_path, &profile_name)?;

    if packages.is_empty() {
        println!("No packages found in profile '{profile_name}'");
        return Ok(());
    }

    // Find package by name or prompt for selection
    let (index, package_name, manager_str) = if let Some(ref n) = name {
        // Find by name
        if let Some(i) = packages.iter().position(|p| p.name == *n) {
            let mgr = format!("{:?}", packages[i].manager).to_lowercase();
            (i, n.clone(), mgr)
        } else {
            print_error(&format!(
                "Package '{n}' not found in profile '{profile_name}'"
            ));
            std::process::exit(1);
        }
    } else {
        // Interactive selection
        println!("Select package to remove from profile '{profile_name}':\n");
        let options: Vec<(String, Option<String>)> = packages
            .iter()
            .map(|p| {
                let mgr = format!("{:?}", p.manager).to_lowercase();
                let suffix = format!("({mgr})");
                (p.name.clone(), Some(suffix))
            })
            .collect();

        let options_ref: Vec<(&str, Option<&str>)> = options
            .iter()
            .map(|(n, s)| (n.as_str(), s.as_deref()))
            .collect();

        let selected = prompt_select_with_suffix("Package", &options_ref)?;
        let mgr = format!("{:?}", packages[selected].manager).to_lowercase();
        (selected, packages[selected].name.clone(), mgr)
    };

    // Confirm unless --yes
    if !yes {
        let confirm_msg =
            format!("Remove '{package_name}' ({manager_str}) from profile '{profile_name}'?");
        if !prompt_confirm(&confirm_msg)? {
            println!("Cancelled.");
            return Ok(());
        }
    }

    // Delete package
    PackageService::delete_package(&ctx.config.repo_path, &profile_name, index)?;

    print_success(&format!(
        "Package '{package_name}' removed from profile '{profile_name}'"
    ));

    Ok(())
}

fn cmd_remove_common(yes: bool, name: Option<String>, ctx: &CliContext) -> Result<()> {
    let packages = PackageService::get_common_packages(&ctx.config.repo_path)?;

    if packages.is_empty() {
        println!("No common packages found.");
        return Ok(());
    }

    let (index, package_name) = if let Some(ref n) = name {
        if let Some(i) = packages.iter().position(|p| p.name == *n) {
            (i, n.clone())
        } else {
            print_error(&format!("Common package '{n}' not found"));
            std::process::exit(1);
        }
    } else {
        println!("Select common package to remove:\n");
        let options: Vec<(&str, Option<&str>)> =
            packages.iter().map(|p| (p.name.as_str(), None)).collect();
        let selected = prompt_select_with_suffix("Package", &options)?;
        (selected, packages[selected].name.clone())
    };

    if !yes && !prompt_confirm(&format!("Remove common package '{package_name}'?"))? {
        println!("Cancelled.");
        return Ok(());
    }

    PackageService::delete_common_package(&ctx.config.repo_path, index)?;
    print_success(&format!("Common package '{package_name}' removed"));
    Ok(())
}

fn cmd_check(profile: Option<String>, common: bool) -> Result<()> {
    let ctx = CliContext::load()?;

    if common {
        let packages = PackageService::get_common_packages(&ctx.config.repo_path)?;
        if packages.is_empty() {
            println!("No common packages configured.");
            return Ok(());
        }
        println!("Checking common packages (shared across all profiles)...\n");
        check_and_print_packages(&packages, "common", &[]);
        return Ok(());
    }

    let profile_name = ctx.resolve_profile(profile.as_deref());

    if !ctx.profile_exists(&profile_name) {
        print_error(&format!("Profile '{profile_name}' not found"));
        std::process::exit(1);
    }

    if !ctx.is_active_profile(&profile_name) {
        print_warning(&format!(
            "Cannot check installation status for non-active profile '{profile_name}'"
        ));
        println!("   Packages may be for a different system. Use 'list' to view packages.");
        std::process::exit(1);
    }

    let packages = PackageService::get_resolved_packages(&ctx.config.repo_path, &profile_name)?;

    if packages.is_empty() {
        println!("No packages configured for profile '{profile_name}'");
        return Ok(());
    }

    println!("Checking packages for profile '{profile_name}'...\n");
    check_and_print_packages(&packages, &profile_name, &ctx.manifest.common.packages);

    Ok(())
}

/// Shared logic for checking package installation status and printing results.
///
/// Each package's status caches under its [`package_cache_scope`] scope; see
/// [`print_package_list`] for the `common_packages` argument.
fn check_and_print_packages(packages: &[Package], cache_scope: &str, common_packages: &[Package]) {
    use crate::utils::package_cache::PackageCache;

    let mut cache = PackageCache::new().unwrap_or_default();
    let mut installed = 0;
    let mut not_installed = 0;
    let mut errors = 0;

    for package in packages {
        let manager_str = format!("{:?}", package.manager).to_lowercase();
        let result = PackageService::check_package(package);

        let (is_installed, status_str) = match result.status {
            PackageCheckStatus::Installed => {
                installed += 1;
                (Some(true), "\u{2713} installed")
            }
            PackageCheckStatus::NotInstalled => {
                not_installed += 1;
                (Some(false), "\u{2717} not installed")
            }
            PackageCheckStatus::Error(ref e) => {
                errors += 1;
                println!("  {:<12} {:<8} ? {}", package.name, manager_str, e);
                continue;
            }
            PackageCheckStatus::Unknown => {
                errors += 1;
                (None, "? unknown")
            }
        };

        if let Some(installed_status) = is_installed {
            if let Err(e) = cache.update_status(
                package_cache_scope(package, common_packages, cache_scope),
                &package.name,
                installed_status,
                None,
                None,
            ) {
                warn!(
                    "Failed to update package cache for '{}': {}",
                    package.name, e
                );
            }
        }

        println!("  {:<12} {:<8} {}", package.name, manager_str, status_str);
    }

    println!();
    if not_installed > 0 {
        println!(
            "{} of {} packages installed ({} missing)",
            installed,
            packages.len(),
            not_installed
        );
    } else {
        println!("{} of {} packages installed", installed, packages.len());
    }

    if errors > 0 {
        println!("({errors} check errors)");
    }
}

fn cmd_install(profile: Option<String>, verbose: bool, common: bool) -> Result<()> {
    let ctx = CliContext::load()?;

    if common {
        let packages = PackageService::get_common_packages(&ctx.config.repo_path)?;
        if packages.is_empty() {
            println!("No common packages configured.");
            return Ok(());
        }
        return install_missing_packages(&packages, verbose);
    }

    let profile_name = ctx.resolve_profile(profile.as_deref());

    if !ctx.profile_exists(&profile_name) {
        print_error(&format!("Profile '{profile_name}' not found"));
        std::process::exit(1);
    }

    if !ctx.is_active_profile(&profile_name) {
        print_warning(&format!(
            "Cannot install packages for non-active profile '{profile_name}'"
        ));
        println!("   Switch to this profile first or install manually on the target system.");
        std::process::exit(1);
    }

    let packages = PackageService::get_resolved_packages(&ctx.config.repo_path, &profile_name)?;

    if packages.is_empty() {
        println!("No packages configured for profile '{profile_name}'");
        return Ok(());
    }

    install_missing_packages(&packages, verbose)
}

/// Shared logic for finding and installing missing packages.
fn install_missing_packages(packages: &[Package], verbose: bool) -> Result<()> {
    use crate::utils::package_installer::PackageInstaller;
    use std::sync::mpsc;
    use std::thread;

    let missing: Vec<_> = packages
        .iter()
        .filter(|p| {
            let result = PackageService::check_package(p);
            matches!(result.status, PackageCheckStatus::NotInstalled)
        })
        .collect();

    if missing.is_empty() {
        print_success("All packages are already installed");
        return Ok(());
    }

    println!("Installing {} missing package(s)...\n", missing.len());

    let mut success_count = 0;
    let mut fail_count = 0;

    for package in missing {
        let manager_str = format!("{:?}", package.manager).to_lowercase();

        if verbose {
            println!("Installing {} ({})...", package.name, manager_str);
        }

        let (tx, rx) = mpsc::channel();
        let pkg_clone = package.clone();
        thread::spawn(move || {
            PackageInstaller::install(&pkg_clone, tx);
        });

        let mut install_success = false;
        let mut error_msg = None;

        for status in rx {
            match status {
                crate::ui::InstallationStatus::Output(line) => {
                    if verbose {
                        println!("{line}");
                    }
                }
                crate::ui::InstallationStatus::Complete { success, error } => {
                    install_success = success;
                    error_msg = error;
                }
            }
        }

        if install_success {
            success_count += 1;
            println!("  \u{2713} {} ({})", package.name, manager_str);
        } else {
            fail_count += 1;
            let err = error_msg.unwrap_or_else(|| "Unknown error".to_string());
            println!("  \u{2717} {} ({}) - {}", package.name, manager_str, err);
        }
    }

    println!();
    if fail_count == 0 {
        print_success(&format!("{success_count} package(s) installed"));
    } else {
        println!(
            "{} of {} package(s) installed ({} failed)",
            success_count,
            success_count + fail_count,
            fail_count
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::package_cache_scope;
    use crate::utils::profile_manifest::{Package, PackageManager};

    fn pkg(name: &str) -> Package {
        Package {
            name: name.to_string(),
            description: None,
            manager: PackageManager::Custom,
            package_name: None,
            binary_name: name.to_string(),
            install_command: None,
            existence_check: None,
            manager_check: None,
        }
    }

    #[test]
    fn resolved_packages_cache_under_common_only_for_common_names() {
        let common = vec![pkg("commontool")];
        // A common package in a profile's resolved list caches under "common",
        // matching where the TUI and the --common paths read common statuses;
        // everything else stays under the listing profile.
        assert_eq!(
            package_cache_scope(&pkg("commontool"), &common, "child"),
            "common"
        );
        assert_eq!(
            package_cache_scope(&pkg("parenttool"), &common, "child"),
            "child"
        );
        // The --common paths pass an empty list; their scope is already "common".
        assert_eq!(
            package_cache_scope(&pkg("commontool"), &[], "common"),
            "common"
        );
    }
}
