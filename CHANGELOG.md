# Changelog

All notable changes to DotState will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

---

## [0.5.0-fsx.1] - 2026-12-11

First release of the fredericosantos/dotstate fork. Versions are `X.Y.Z-fsx.N`; updates come from this fork's GitHub releases.

### Added

- **CLI**: `dotstate add` and `dotstate remove` take `--profile <name>` and act on any profile, active or not, with no profile switch. `--profile` and `--common` cannot be combined.
- **CLI**: New `dotstate move <path> --to <profile|common>` moves a file and its manifest entry between layers in one step, keeping its content. `--from` picks the source when needed. Copies in other profiles that would inherit the destination are reported; `--dedupe-siblings` deletes the identical ones.

### Changed

- **Updates**: The update check, `dotstate upgrade` and the TUI update notice now use this fork's GitHub releases (fredericosantos/dotstate), not upstream's, and suggest `cargo install --git … --tag <version> --locked --force`. Upstream lacks manifest v3, so its releases must never replace this build. The crates.io and Homebrew workflows run only on upstream. Fork versions are `X.Y.Z-fsx.N`.
- **Packages**: A profile's package list now includes the `[common]` packages as the lowest layer, like common files. `packages list`, `check` and `install` for a profile (for example `packages install --profile macbook-pro`) cover common, every ancestor and the profile itself. `--common` still selects the common list alone.
- **Profiles**: The profile list is now a tree. Each profile is nested under the profile it inherits from, to any depth, and `common` is not a row because it applies everywhere. The inheritance arrow and the cursor glyph are gone; the leading column shows the active profile and the selected row keeps its highlight colours. Each row shows its total and own file counts.
- **Profiles**: The details pane groups files by the layer that provides them: `common`, then each ancestor from the root down, then `own`, with a count per layer. It scrolls with the page keys and the mouse wheel instead of stopping at ten files.
- **Manage files**: Files inherited from ancestor profiles are listed in a read-only section per ancestor, between the common files and the profile's own files. Changing one shows which profile provides it.
- **Files**: After add, remove and move, the home path follows layer priority for the active profile. Removing a profile's copy now links to an inherited or common copy when one exists, instead of restoring a regular file. The TUI's move to and from common uses the same implementation as `dotstate move`.

### Fixed

- **Backups**: `activate`, `sync` and other commands no longer leave an empty timestamped folder in `~/.dotstate-backups` when they replace no file. The session folder is created by the first backup into it. Tests no longer contact GitHub or open sockets (the version check is skipped in test mode).
- **Symlinks**: A failed backup no longer deletes the original: the file, folder or old link stays in place and that link is reported as failed, so `activate` exits 1 and names the path and a profile switch rolls back. With backups disabled, replacing a real file still removes it without a copy; the docs now say so. Renaming a profile keeps no dead backup reference, and tracking stays one entry per home target.
- **Profiles**: `profile_activated` has one default (`true`) everywhere, so a new install is no longer reported as deactivated while its links are live. Profile names are validated the same way when a manifest is rebuilt from folders, removing a profile moves its children to the grandparent, and the name-length limit counts characters consistently.
- **Doctor**: `doctor --fix` re-activates with the user's backup setting instead of backups off. The "Sync activation state" fix no longer turns activation off, "Rebuild manifest" really rebuilds, failed fixes are not counted as fixed, the Profiles check covers inherited files, and a broken manifest is saved under a new numbered name each time. Adding a folder refuses only relative links that point outside it, and a folder copy finishes before it reports skipped links, so a backup is never cut short.
- **Profiles**: Deleting a profile checks the manifest before it removes the folder. A rename whose symlink update fails still updates the config and shows a warning to run `dotstate activate`. "Copy from" copies the profile you picked (it used a list position from the wrong order). Package moves keep package names unique.
- **Git and setup**: When setup replaces a storage folder after a successful clone, the old folder is kept as `.dotstate-replaced-*` and its path is shown; a failed clone or a repo with unpushed work is never replaced. A failed setup deletes only a folder it created. A failed sync no longer runs `git reset --hard`, and `dotstate sync` undoes its own commit when the pull fails.
- **CLI**: `deactivate` reports files it could not restore and exits 1, instead of counting them as restored. `activate` no longer trusts a stale "already activated" flag; it re-creates missing links. `activate` and `switch` count only links they created. `repository` fails when no repository is configured, `packages check`/`install --profile <other>` fail instead of doing nothing, `upgrade --check` reports a failed check, `list` works while deactivated, the `packages` help lists `--common`, and `move` adds a custom file to the active profile's list when it moves in.
- **Docs**: README and website match the code again: storage setup takes a local clone, keymap overrides use `[[keymap.overrides]]`, exit codes, package check/install output, theme count, `move` and `--profile`, and common packages. The changelog page fails the website build when its notes do not match the `Cargo.toml` version.
- **Files**: The TUI file list follows layer priority (a profile's own or inherited copy wins over common). `remove` and `move` keep the user's backup setting when they relink a home file. `move` refuses when the stored copy is missing, before the manifest changes. Folder copies count as identical only when their contents match. A sibling profile that tracks a file but has no copy on this disk now blocks a move to common, named, instead of being cleaned up silently. `remove` keeps the `custom_files` entry and names the layers that still track the file.
- **Files**: `add` no longer deletes a file that is inside a home folder linking into the dotfiles repo (that file is already the stored copy). It refuses and says to track the folder. `add` of a folder that already links to its stored copy now records it without copying.
- **Files**: Adding a folder now replaces the entries of files inside it that the same layer tracks, instead of refusing. Their links become real files first, so nothing is lost when the folder is stored.
- **Files**: A folder and a file inside it can no longer be tracked in different layers (`add` and `move` refuse). The error names each file, the layer that tracks it and the folder, and gives the `dotstate remove` command that clears it.
- **Symlinks**: Linking a folder drops the tracking entries of files inside it, so a manifest change from file to folder that arrives by `sync` leaves no stale entry. `sync` also tracks a correct link that was made by hand, instead of reporting it as not tracked.
- **Doctor**: The "expected files" check now covers inherited files too, not only the active profile's own and common files.
- **Doctor**: Files that cannot be linked because a home folder links into the dotfiles repo get their own error naming that folder and the fix, instead of "expected files not tracked" with a "Re-activate profile" fix that cannot work.
- **Files**: `remove` (and `move` out of the active chain) no longer deletes the stored copy when the home path cannot get a real copy back. The restore now runs first: a missing home folder is recreated, and if a home folder links into the dotfiles repo, or the restored copy does not match, the command fails and changes nothing. Before, it deleted the stored file and reported a successful restore.
- **Symlinks**: Activation (and `doctor --fix`) no longer replaces a tracked file whose parent directory is itself a link into the dotfiles repo. That file is the stored copy, so replacing it deleted the stored content and left a link to itself. The link now fails with a message to track the directory instead.
- **Profiles**: `dotstate activate` and `doctor --fix` now check every link before changing anything, like a profile switch does. If a path blocks a link (a parent that is a file, a dangling link, or a link into the dotfiles repo), activation stops with the list and changes nothing, instead of stopping part-way.
- **CLI**: `dotstate add` with a path outside the home directory now fails. It used to copy the file onto itself. A relative path under a symlinked directory (for example `/var` on macOS) now resolves correctly.
- **Symlinks**: A common file overridden by a profile layer is no longer linked back to `common` after `sync` pulls, and each target now has one tracking entry with the most specific source. Before, `doctor` reported "symlinks point to wrong targets" for these files and `doctor --fix` could not clear it.

---

## [0.4.5] - 2026-10-18

### Fixed

- **Packages**: `packages list`, `check` and `install` now use the profile's resolved packages, including those inherited from its ancestors. They only read the profile's own list, so a profile that inherits everything reported "No packages configured" and its inherited packages could not be installed. `add` and `remove` still edit only the profile's own list, and common packages are still handled with `--common`.

---

## [0.4.4] - 2026-10-18

### Fixed

- **Manifest**: Loading the profile manifest no longer writes to disk. Old versions are migrated in memory and persisted by the next `save()`. `list`, `doctor` and every other read path used to rewrite the tracked `.dotstate-profiles.toml`, leaving an uncommitted change that `sync` would commit.
- **Profiles**: `profile switch` checks that every new link can be created before removing the old ones. A file, dangling symlink, symlink to a file, or symlink into the repo in the way is reported and nothing is changed. Previously the old links were removed first, and the rollback could not run when the old profile no longer existed in the manifest (for example after a rename).

---

## [0.4.3] - 2026-10-18

### Changed

- **Fork**: Merged upstream `main` (sync-with-remote runs on a background thread with an animated spinner, #66; `tokio`, `serde_json`, `toml`, `indoc` patch bumps). No manifest or profile changes since 0.4.2.

### Added

- **Sync with Remote**: Show an animated loading spinner dialog while syncing, so large payloads and slow connections give visible feedback instead of a frozen screen. Sync now runs on a background thread with the result polled via `tick()`, and both screens share one spinner frame table.

### Fixed

- **Sync with Remote**: Removed the write-only `sync_progress` state (replaced by the spinner).

---

## [0.4.2] - 2026-10-18

### Added

- **Common Packages**: Packages can now be stored in a shared `[common]` section (like common files), visible across all profiles. TUI shows two sections ("Common Packages" and "Profile Packages") with section headers; `m` moves a package between sections. New keymap action `CreateCommon` (`Shift+C` Standard, `Shift+O` Vim/Emacs) adds directly to common
- **Keymap**: Emacs `CreateCommon` is `Shift+O` instead of `Ctrl+Shift+O`, which plain terminals deliver as `Ctrl+O` (the Create binding) and so was unreachable; added a test that Manage Packages actions never share a key within a preset
- **CLI `--common` flag**: All `dotstate packages` subcommands (`list`, `add`, `remove`, `check`, `install`) accept `--common` to operate on the shared package list instead of a profile

### Changed

- **Manifest**: Schema version bumped 2 -> 3 (`[common] packages`), with a no-op v2 -> v3 migration that backs up the file first. Builds now refuse to load or overwrite a manifest with a version newer than they support, instead of silently dropping unknown fields on save. Note: builds that predate this guard (including upstream v0.4.1) do not check for newer versions and will still drop `[common] packages` if they save a v3 manifest
- **Packages**: Package names must now be unique across common, the target profile and its inherited profiles, enforced in the service layer for add and update (CLI and TUI). A clash returns an error naming the scope ("in common", "in profile 'X'", "inherited from 'Y'") and the CLI exits non-zero. A child profile may still override an inherited package with the same name and manager; the same name with a different manager is rejected

### Fixed

- **Keymap**: `DeselectAll` is now `Alt+A` in all presets instead of `Ctrl+Shift+A`, which plain terminals deliver as `Ctrl+A` (`SelectAll`), so it could never fire. `Alt+A` rather than `Shift+A` so uppercase `A` can still be typed in the import filter. Terminals that compose `Option`/`Alt` into characters (macOS Terminal.app and iTerm2 defaults) need "Option as Meta" enabled
- **Keymap**: Removed the dead Emacs chord bindings `ctrl+x ctrl+c` (Quit) and `ctrl+x s` (Sync); the key parser rejects chords and `KeyBinding::matches` silently treated them as never matching. Emacs Quit stays on `q` / `Ctrl+C` (the footer now shows `q` instead of a garbled chord) and Emacs Sync is now `Shift+S`, as in the other presets. Also removed a duplicate Emacs `ctrl+r` (Refresh) entry
- **Keymap**: New tests fail if any preset key string does not parse, if any two actions share a key within a preset (treating `Ctrl+Shift+<letter>` as `Ctrl+<letter>`), or if a binding does not resolve back to its own action on a plain terminal
- **Packages**: Moving a package between the profile and common lists now carries its cached install status to the new list and removes the stale entry from the old one. If nothing was cached, a status check starts instead of leaving the package `Unknown` (and skipped by install) until a manual check
- **Packages**: Moving a package between the profile and common lists now keeps the cached status's original `last_checked` time instead of stamping it as freshly checked; an existing cache entry in the destination scope is overwritten by the moved one
- **Packages**: Section headers in the Manage Packages list can no longer be selected (keyboard, scroll or click), and the selected package now stays selected across add/edit/delete/move instead of drifting to a different row or a header; a newly added or edited package is selected, and a deleted or moved one falls back to the nearest package
- **Packages**: Mouse-wheel scrolling in Manage Packages moves the selection 3 packages per tick and skips section headers (same step as Dotfile Selection), instead of counting headers as rows
- **Packages**: After moving a package between the profile and common lists, the selection follows it into its new section instead of falling back to a neighbour
- **Packages**: A manifest that already contains a name clash (written before the uniqueness rule existed, or hand-edited) can be edited again: an update that keeps the package's name and manager unchanged (e.g. description only) skips the uniqueness check. Renames and manager changes are still checked
- **Packages**: Adding a package to (or renaming / changing the manager of a package in) a parent profile is now rejected when a descendant profile, direct or transitive, already defines the same name with a different manager ("already defined in descendant profile 'X' with a different manager"), since the child's resolved list would otherwise contain both. The same name and manager in a descendant remains a valid override

---

## [0.4.1] - 2026-09-22

### Added

- **CLI**: `dotstate --skill` prints a built-in agent skill (SKILL.md) that teaches AI agents DotState's concepts and commands. `dotstate --skill --install` installs it to `~/.claude/skills/dotstate/`.
- **CLI**: `add` and `remove` accept `-y/--yes` to skip the confirmation prompt.

### Changed

- **Dependencies**: `dirs` 6 -> 7 (#58). Require ratatui 0.30.2 and replace the deprecated `Cell::set_skip` with `set_diff_option`, which was failing CI under `-D warnings`.
- **Build**: `Cargo.lock` is now committed, so CI and `cargo install --locked` build with pinned dependency versions.

### Fixed

- **Doctor**: Report tracked symlinks whose storage file is missing (#59). Doctor used to compare only the recorded link path, so a dangling `~/.bashrc` showed as healthy. It now follows each link and lists the broken files as errors.
- **Sync**: Fixed sync reliability with the git rebase workflow. Sync no longer fails with "conflicts prevent checkout" when the local branch is ahead of the remote, a failed rebase no longer leaves the storage repo on a detached HEAD, and sync no longer creates empty "Update dotfiles" commits.

---

## [0.4.0] - 2026-05-30

### Added

- **Git**: Support for repositories using the SHA-256 object format (#35). DotState previously failed to open them with "unknown object format sha256". Enabled via git2 0.21's experimental `unstable-sha256` feature; SHA-256 hashing is routed through thread-safe vendored OpenSSL (`https` feature). When you add a local SHA-256 repo during setup, a confirmation popup warns that support is experimental and asks you to confirm before proceeding, and `doctor` flags already-configured SHA-256 repos.

### Changed

- **Dependencies**: Upgraded `git2` from 0.20 to 0.21. Adapted to its API changes (`Remote::url`, `Reference::name`, and `StatusEntry::path` now return `Result` instead of `Option`).

---

## [0.3.4] - 2026-05-17

### Fixed

- **Form Popups**: Enforce a minimum size and render a "Terminal too small" fallback so Create/Rename Profile, Add/Edit Package, Import, Profile Selection, and File Browser popups no longer silently collapse their inner fields on short terminals (#53)
- **Theme Contrast**: Recalibrated `text_muted`, `text_placeholder`, and `border` across every preset to clear WCAG 3:1 against the popup background. Tokyo Night Dark previously rendered labels and unfocused borders at ~1.85:1 / ~1.4:1, nearly invisible on Ghostty. Hierarchy preserved: `text` brightest, `text_muted` ~5:1, `text_placeholder` ~3.5:1 (clearly subordinate to typed text) (#53)
- **Manage Profiles**: Page footer is no longer hidden when a popup opens — it now dims behind the modal so the page hotkeys stay visible. Description input gained a placeholder hint
- **Text Input**: `TextInput::is_empty()` now checks raw emptiness instead of trimmed, so typed leading whitespace renders visibly rather than as invisible muted placeholder text. Callers needing the old behavior should use `text_trimmed().is_empty()`

---

## [0.3.3] - 2026-05-16

### Added

- **CLI**: `dotstate profile` shows the active profile, `dotstate profile list` lists all profiles with active/inactive markers, and `dotstate profile switch <name>` switches and activates a profile from the command line (#50)

### Fixed

- **Dialog Widget**: Prevent panic (`min > max`) when the terminal is narrower than the dialog's `min_width`; auto-width now degrades gracefully to the available width (#52)
- **Package Check**: Honor the user-provided `existence_check` field on custom packages — previously stored but never evaluated, so packages with a custom check were always reported via the binary/manager fallbacks (#51)

---

## [0.3.2] - 2026-03-30

### Added

- **Profile Inheritance**: Profiles can now inherit from a parent profile with child-wins override semantics. Multi-level chaining (child → parent → grandparent), cycle detection, delete protection for inherited profiles, and rename propagation across the inheritance chain. Manifest auto-migrates from v1 to v2.
- **Manage Profiles UI**: Create popup includes "Inherits From" field with live parent selection; profile details show resolved file counts with source annotations (own / inherited / common)
- **CLI**: `list` command groups files by source and shows inheritance chain; `activate` resolves the full inheritance chain

### Changed

- **Manage Profiles UI**: "Inherits From" and "Copy From" are now mutually exclusive in the create popup — selecting one disables the other with descriptive labels ("live link to parent profile" vs "one-time file copy")
- **Docs**: Updated README, website, and CONTRIBUTING.md with profile inheritance documentation

### Fixed

- **Profile Switch**: Atomic profile switching with rollback — if activating the new profile fails, the old profile's symlinks are restored automatically
- **Symlink Manager**: Deduplicated `activate_profile`/`ensure_profile_symlinks` into their resolved-file counterparts, eliminating parallel code paths
- **Navigation**: `NavigateWithMessage` payloads are now shown in a dialog instead of being dropped
- **Backups**: Switched backup session timestamps to filesystem-safe format (`YYYY-MM-DDTHH-MM-SS`)
- **Tests**: Made backup/symlink tests sandbox-safe using test-local paths instead of real home directory

---

## [0.3.1] - 2026-02-16

- **Manage Files**: Add visual differentiation for custom files and ability to permanently remove inactive custom entries from the file list (closes #43)
- **Docs**: Add profile workflow documentation to README and website (closes #42)

---

## [0.3.0] - 2026-02-05

### Added

- **Mouse Support**: Comprehensive mouse interactions across all screens — click to select, focus panes, scroll lists/previews, and interact with popup dialogs (Profile Create, Package Add/Edit, Package Import)
- **Themes**: Six new themes — Gruvbox Dark/Light, Catppuccin Mocha/Latte, and Tokyo Night Dark/Light

### Fixed

- **Sync Screen**: Focus-based pane switching (Tab key) and mouse-targeted scrolling between file list and diff preview
- **Scrolling**: Preview panes and dialogs now clamp scroll offset to prevent infinite scrolling past content

### Changed

- **Settings**: Renamed "Embed Credentials in URL" to "Token in Remote URL" with clearer description; hidden in local repo mode
- **Themes**: Simplified theme cycling logic

---

## [0.2.25] - 2026-02-04

### Fixed

- **Git SSH**: Use system git for SSH remote operations (fetch, push, pull, clone) to fix compatibility with 1Password SSH Agent, YubiKey Agent, Secretive, and other non-standard SSH agent implementations. HTTPS operations continue to use git2 as before.

---

## [0.2.24] - 2026-02-03

### Added

- **Dialogs**: Scrollable dialogs with keyboard navigation (↑↓/jk, PageUp/PageDown, Home) for viewing long content

### Fixed

- **Git Sync**: Improved recovery from failed sync operations - commit is automatically undone on push failure to preserve staged changes
- **Git Sync**: Better error messages for push rejections - now captures and displays full git hook output

---

## [0.2.23] - 2026-02-02

### Added

- **Settings**: New "Embed Credentials in URL" toggle - allows disabling credential embedding in git remote URLs for environments that reject URLs with embedded tokens

### Changed

- **Profile Selection**: Converted from full-screen to popup dialog during onboarding with inline profile creation and preview panel

### Fixed

- **Profile Selection**: Fixed text input where global keybindings interfered with typing
- **Git Sync**: Fixed silent push failures - server-side rejections are now properly captured and reported

---

## [0.2.22] - 2026-02-01

### Added

- **File Versioning**: Schema versioning for all config/data files with automatic migration on load. Files without a version field are treated as v0 and auto-migrated with backup safety.
- **Atomic Saves**: All config/data file saves now use atomic write (temp file + rename) to prevent corruption on crash.

### Fixed

- **Package Installation**: Fixed Homebrew on custom installations, CLI output streaming, TUI responsiveness during install, and auto-scroll behavior
- **Storage Setup**: Fixed GitHub setup progress popup being clipped
- **Packages CLI**: Fixed `packages list` and `packages check` not populating cache
- **Main Menu**: Fixed "requires setup" check using proper `is_repo_configured()`

---

## [0.2.21] - 2025-01-30

### Fixed

- **Storage Setup**: Fixed setup flow issues affecting both GitHub and local repo modes - async step handling no longer hangs, and "already configured" check now works correctly

---

## [0.2.20] - 2025-01-29

### Added

- **Code Quality**: Comprehensive clippy lint configuration with pedantic lints enabled

### Changed

- **Main Menu**: Selection now persists when navigating back from sub-screens

### Fixed

- **Dotfile Selection**: Added confirmation dialog when removing common files from sync
- **Stability**: Theme system recovers gracefully from RwLock poison instead of panicking
- **Stability**: Fixed potential race conditions in symlink metadata checks

---

## [0.2.19] - 2025-01-27

### Added

- **CLI**: `dotstate packages` subcommand for managing packages from command line
  - `packages list` - List packages with installation status
  - `packages add` - Add packages interactively or via flags
  - `packages remove` - Remove packages by name or selection
  - `packages check` - Check installation status
  - `packages install` - Install all missing packages
  - All commands support `--profile` flag for non-active profiles
- **CLI**: Modular CLI architecture with `src/cli/` folder structure

### Changed

- **App Architecture**: Major refactor of `app.rs` - reduced from ~2400 to ~1400 lines (40% reduction)
- **Screens**: Screens now handle their own actions via `process_action()` methods with type-safe action enums

---

## [0.2.18] - 2025-01-25

### Added

- **Storage Setup**: New unified storage setup screen with async GitHub flow, visual progress tracking, and edit token functionality in reconfiguration mode

### Fixed

- **Deactivate**: Fixed crash when deactivating directories containing symlinks; restore errors are now warnings instead of fatal
- **Storage Setup**: Improved error recovery - config resets to unconfigured state on failure, empty repos get default profile created
- **Storage Setup**: Fixed reconfiguration mode - Enter no longer triggers re-setup, disabled fields block input, token updates work with scoped tokens
- **Storage Setup**: Fixed global keybindings (q, t) being triggered while typing in text fields
- **Storage Setup**: Added support for fine-grained tokens (`github_pat_`) with detailed permission help text
- **Sync**: Fixed sync not detecting modified files (only untracked files were being detected)
- **Git**: Improved push error messages with token permission guidance for classic and fine-grained tokens
- **Documentation**: Updated README with detailed GitHub token setup guide

### Removed

- **GitHub Auth Screen**: Removed legacy screen, replaced by new `StorageSetupScreen`

---

## [0.2.17] - 2025-01-23

### Added

- **Dotfile Candidates**: Added AI tool configurations as sync candidates

### Changed

- **Installer**: Revamped install script with version detection, auto-PATH configuration, CLI flags, and ASCII banner

---

## [0.2.16] - 2025-01-21

### Fixed

- **Keymap**: Fixed vim keybindings `h` and `l` being captured as cursor movement instead of typing characters in text input fields (Fixes #39)

---

## [0.2.15] - 2025-01-21

### Fixed

- **Package Manager**: Fixed installation progress counter off-by-one error and added auto-scroll to output window
- **Package Manager**: Fixed app freeze with custom `sudo` commands (checks password requirement, closes stdin for interactive commands)
- **Package Manager**: Package check now shows detailed check attempts when package is not found

---

## [0.2.14] - 2025-01-21

### Fixed

- **Sync with Remote**: Fixed local repo mode to work without token and results popup now closes correctly with Enter key
- **Manage Files**: Fixed common files handling (warning dialog when trying to unsync, proper file marking when re-entering screen)

---

## [0.2.13] - 2025-01-21

### Added

- **UI**: Toast notification system for non-blocking success confirmations (auto-dismiss after 3 seconds)

### Changed

- **UI**: Error messages now display as centered modal dialogs instead of full-screen overlays
- **Manage Files**: Preview pane is now always visible, improving layout consistency
- **Package Manager**: Import tabs now use ratatui's built-in Tabs widget for consistent styling

### Fixed

- **Move to Common**: Fixed bug where confirming deletion of files with different content in other profiles did not actually delete them

---

## [0.2.12] - 2025-01-20

### Fixed

- **Sync Validation**: Added symlink validation before adding directories to sync, preventing crashes from broken, circular, or problematic symlinks

---

## [0.2.11] - 2025-01-20

### Added

- **Package Manager**: Import packages from installed package managers with `Shift+I`. Supports Homebrew, Pacman, APT, DNF, Yum, Snap, Cargo, npm, pip, and gem with a tabbed interface, multi-select filtering, and result caching
- **Package Manager**: Prompt to install newly added packages if not already installed

### Changed

- **Sync**: Now uses git rebase instead of merge when pulling remote changes, resulting in cleaner linear commit history
- **Package Manager**: Improved status cache management for added/deleted packages

### Fixed

- **Sync**: Fixed various issues with rebase workflow (branch reference updates, detached HEAD state)
- **Package Manager**: Fixed installation reliability and UI rendering issues
- **Keymap**: Fixed Shift+key bindings on terminals that send uppercase characters

---

## [0.2.10] - 2025-01-19

### Changed

- **CLI**: Enhanced doctor command with comprehensive diagnostics:
  - Added version check (shows if updates are available)
  - Added 7 diagnostic categories: Environment, Configuration, Repository, Profiles, Symlinks, Backups, Filesystem
  - Added `--verbose` flag for detailed output with file paths and extra info
  - Added `--json` flag for machine-readable output (scripting support)
  - Colored output with timing per check and summary statistics
  - Fixed backup check to read actual config setting and correct backup location (~/.dotstate-backups)

### Security

- **Git URLs**: Credentials/tokens are now redacted from git remote URLs in all output (doctor, error messages, UI displays)

### Fixed

- **Sync Service**: Fixed `move_to_common` and `move_from_common` to use SymlinkManager instead of raw symlinks, ensuring proper symlink tracking

## [0.2.9] - 2026-01-19

### Added

- **CLI**: Add doctor command to check for issues with the dotstate configuration

### Fixed

- **Package Manager**: Only update packages in the manage packages screen if the active profile has changed.
- **Setup**: Fix an issue where common files were not created after setup.
- **CLI**: Fix an issue where activate/deactivate commands were not working properly.
- **Symlinks**: Fix an issue where symlinks tracking could go out of sync.
- **UI**: Unified some more UI components

## [0.2.8] - 2026-01-17

### Added

- **Settings**: Added new settings page with options to configure keymap, icon set, backups, and updates
- **Theme**: Added new themes: Solarized, Solarized Dark, and Midnight

### Changed

- **Theme**: Updated color definitions to be more consistent

## [0.2.7] - 2026-01-17

### Added

- **Theme**: Added new fixed theme with unified colors

### Fixed

- **Keymap**: Fixed keyhandling issues when inputs are focused

### Changed

- **Theme**: Updated color definitions to be more consistent

## [0.2.6] - 2026-01-16

### Added

- **Package Check Status**: Show the status of package checks in the UI and remember the status for each package
- **File Manager**: Show details of the folder contents in the file manager

### Changed

- **Theme**: Unify border styles and add to themes

### Fixed

- **Package Manager**: Fix check all packages command

---

## [0.2.5] - 2026-01-16

### Added

- **Common Files Support**: Core implementation for shared dotfiles that persist across multiple profiles
- **Improved File Management**:
  - New 'Move' action with dedicated keybindings for better file organization
  - Dialog-based validation and confirmation when moving files to the common profile
- **Sync Enhancements**:
  - Automatic management of common file symlinks after remote sync operations
  - Sync service now detects and includes files from the manifest that are missing in the local configuration
  - Integration of profile symlink verification into the sync process for better consistency
- **UI Improvements**:
  - Visual error display during profile creation for better feedback
  - Standardized title padding across all screens

### Changed

- **UI Component Standardization**:
  - Standardized all Popups and Dialogs (Delete, Switch, Create, Rename) for a uniform look and feel
  - Improved popup rendering with footers now correctly placed inside borders
- **GitHub Authentication**: Refactored `GitHubAuthScreen` for improved rendering and more robust event handling

### Removed

- **ViewSyncedFiles Screen**: Removed the redundant "View Synced Files" screen to streamline the user flow

---

## [0.2.4] - 2026-01-14

### Added

- **Configurable Keymap System**: Complete refactor of keyboard command handling to use a configurable keymap system
  - Three preset keymaps: Standard (arrow keys), Vim (hjkl), and Emacs (Ctrl+N/P)
  - Custom key binding overrides - override any action with any key combination
  - Override shadowing - when an action is overridden, preset bindings for that action are automatically removed
  - Dynamic footer display - UI footers automatically reflect actual key bindings including overrides
  - Help overlay (press `?`) shows all current key bindings based on your configuration
  - Keymap configuration stored in `~/.config/dotstate/config.toml` with TOML format
  - Example configuration file: `examples/keymap_override_example.toml`
  - All screens and components migrated to use keymap actions instead of hardcoded keys
  - Support for modifier keys in overrides (e.g., `ctrl+h`, `ctrl+shift+j`)
  - Support for special keys in overrides (e.g., `f1`, `enter`, `esc`, `tab`)

- **Enhanced Git Sync Status**: Detailed tracking of ahead/behind counts and pending changes
- **Icon System**: Native support for NerdFonts, Emojis, and ASCII icons with configurable settings
- **New Main Menu**: Redesigned main menu interface for better usability
- **Enhanced Status UI**: Improved detailed Git status display for sync operations

### Changed

- **Keyboard Event Handling**: All keyboard commands now use the configurable keymap system instead of hardcoded key checks
- **Component Event Handling**: Components now use keymap actions instead of hardcoded key codes
- **Footer Display**: Footers dynamically show actual key bindings based on current keymap configuration
- **Help Overlay**: Help overlay now displays all bindings from keymap (preset + overrides) instead of hardcoded values
- **Architectural Refactor**: Major migration to a Screen-based architecture for better state management and UI responsiveness
- **Text Input Handling**: Unified and improved text input behavior across all screens
- **Sync Efficiency**: Improved efficiency of file syncing operations
- **Performance**: Optimized profile checks to reduce IO operations
- **UI Components**: Refactored UI components for consistency and better performance

### Fixed

- Removed redundant hardcoded key fallbacks that were no longer needed after keymap migration
- Fixed component event handling to properly use keymap system
- Fixed display functions to reflect actual key bindings instead of preset-only values
- **Keymap Display**: Fixed display issues for keymaps and footers
- **Profile Selection**: Fixed bug with initial profile selection logic

---

## [0.2.2] - 2026-01-09

### Added

- Robust integration tests to catch bugs related to syncing early on

### Fixed

- Users could add nested files or nested .git folder, which would cause the app to crash before completing the sync
- main menu default selection fixed.

## [0.2.1] - 2026-01-08

### Fixed

- **Universal Linux Binaries**: Switched from glibc to musl static linking for Linux builds
  - Fixes GLIBC version errors (`GLIBC_2.38 not found`, `GLIBC_2.39 not found`) on older systems
  - Binaries now work on any Linux distribution regardless of glibc version
  - Tested on Ubuntu 22.04/20.04, Debian 11, Alpine, CentOS 7, and Amazon Linux 2
  - Resolves [#12](https://github.com/serkanyersen/dotstate/issues/12)

### Changed

- Release workflow now uses `cross` tool with musl targets for Linux builds
- Install script updated to download musl binaries (`*-linux-musl` instead of `*-linux-gnu`)

## [0.2.0] - 2026-01-07

### Added

- **Local Repository Mode**: Use your own git repository instead of having DotState create one via GitHub
  - Support for any git host (GitHub, GitLab, Bitbucket, self-hosted, etc.)
  - Uses system git credentials (SSH keys, git credential manager) - no token required
  - New setup mode selection screen on initial setup
  - Validation for local repos (checks for .git directory and origin remote)
- **Update Notifications**: DotState now checks for updates and notifies you when a new version is available
  - Update notification banner in main menu
  - New `dotstate upgrade` CLI command with interactive options
  - Configurable check interval and ability to disable update checks
  - Multiple update methods: install script, cargo, or homebrew
- **Theme System**: Comprehensive theme support for light and dark terminal backgrounds
  - Automatic theme detection and adaptation
  - Light and dark themes with consistent color palette
  - Syntax highlighting themes automatically match UI theme (light/dark)
  - All UI elements (headers, footers, borders, text, lists) use theme colors
  - Configurable via `theme` setting in config file (`"dark"` or `"light"`)
  - `--no-colors` CLI flag to disable colors entirely
  - `theme = "nocolor"` to disable all UI colors (same as `NO_COLOR=1`)
- Custom commit message support for `dotstate sync -m "message"`
- Automatic commit message generation from changed files (when no `-m` flag is provided)
- Unified commit logic for both CLI and TUI

### Changed

- Renamed "Setup GitHub Repository" to "Setup git repository" in main menu
- Updated menu explanation to describe both setup options (GitHub vs Local)
- Sync operations now work without token in Local mode
- CLI commands updated to support Local mode
- Improved popup sizing for custom packages
- Enhanced package checking UX (removed auto-check on page load)
- Better error messages and user feedback
- Commit messages are now automatically generated from changed files instead of generic "Update dotfiles"
- Made existence check field optional for custom packages (if empty, uses standard binary name check)
- **UI Color System**: All hardcoded colors replaced with theme-based system
  - Consistent color usage across all components
  - Better visibility in both light and dark terminals
  - All borders, headers, footers, and text now respect theme settings

### Fixed

- Fixed git clone failures caused by `.gitconfig` URL rewrites (e.g., `url."git@github.com:".insteadOf = "https://github.com/"`)
  - Token is now embedded directly in the URL to bypass gitconfig rewrites
  - Improved error messages to show underlying git2 errors with troubleshooting tips
  - Handle existing repositories more gracefully (reuse instead of failing)
- Fixed `dotstate logs` command showing incomplete path (now includes `dotstate.log` filename)

## [0.1.3] - 2025-12-23

### Added

- cargo publish workflow
- updated website instructions

## [0.1.2] - 2025-12-23

### Added

- homebrew tap

## [0.1.1] - 2025-12-23

### Added

- Syntax Highlighting for file previews
- Added preview to sync changes page
- added website

## [0.1.0] - 2025-01-22

### Added

- Initial release
- TUI interface for managing dotfiles
- GitHub sync functionality
- Profile management (multiple profiles support)
- Automatic symlink management
- Backup system before file operations
- CLI commands for automation
- File browser for custom file selection
- Package manager integration
- Real-time installation progress
- Mouse support in TUI

### Security

- No shell injection vulnerabilities
- Safe path validation
- Git repository detection to prevent nested repos
