//! Ply's read-only local UI and static export.
//!
//! [`snapshot`] computes everything the page shows. [`render`] turns doc
//! Markdown into safe HTML. [`history`] finds the acknowledged version of a
//! drifted anchor in git.

pub mod history;
pub mod render;
pub mod snapshot;

pub use snapshot::{build_snapshot, snapshot_for_repo, Inputs, Snapshot, State};

#[cfg(test)]
mod tests;
