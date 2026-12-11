//! Application services layer.
//!
//! This module contains service modules that encapsulate business logic
//! separated from the UI layer. Services provide a clean interface for
//! performing operations like file syncing, profile management, and
//! package management.
//!
//! # Architecture
//!
//! ```text
//! ┌─────────────────────────────────────────────────┐
//! │                   UI Layer                      │
//! │  (App, Screens, Components)                     │
//! └─────────────────────┬───────────────────────────┘
//!                       │
//!                       ▼
//! ┌────────────────────────────────────────────────────┐
//! │               Services Layer                       │
//! │  ┌─────────────┐ ┌───────────────┐ ┌──────────────┐│
//! │  │ SyncService │ │ProfileService │ │PackageService││
//! │  └─────────────┘ └───────────────┘ └──────────────┘│
//! │  ┌───────────────┐                                 │
//! │  │ GitService    │                                 │
//! │  └───────────────┘                                 │
//! └─────────────────────┬──────────────────────────────┘
//!                       │
//!                       ▼
//! ┌──────────────────────────────────────────────────┐
//! │             Infrastructure Layer                 │
//! │  (GitManager, FileManager, Config, etc.)         │
//! └──────────────────────────────────────────────────┘
//! ```

pub mod git_service;
pub mod package_service;
pub mod profile_service;
pub mod storage_setup_service;
pub mod sync_service;

// Re-export common types
pub use git_service::GitService;
pub use package_service::{
    PackageCheckStatus, PackageCreationParams, PackageScope, PackageService,
};
pub use profile_service::ProfileService;
pub use storage_setup_service::{StepHandle, StepResult, StorageSetupService};
pub use sync_service::{AddFileResult, HomeChange, RemoveFileResult, SiblingCopy, SyncService};

/// Serializes unit tests that redirect `DotState`'s path resolution through the
/// `DOTSTATE_TEST_*` environment variables. Every test module that sets these
/// variables must hold this lock while it does, or two tests overwrite each
/// other's config/home directories.
#[cfg(test)]
pub(crate) fn test_env_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}
