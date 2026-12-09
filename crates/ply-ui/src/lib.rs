//! Ply's read-only local UI and static export.
//!
//! [`snapshot`] computes everything the page shows. [`render`] turns doc
//! Markdown into safe HTML. [`history`] finds the acknowledged version of a
//! drifted anchor in git. [`server`] serves the page on localhost for
//! `ply ui`, and [`site`] writes it to a directory for `ply build`.

pub mod fingerprint;
pub mod history;
pub mod render;
pub mod server;
pub mod site;
pub mod snapshot;

pub use server::{UiServer, DEFAULT_PORT};
pub use site::{build_site, BuildSummary};
pub use snapshot::{build_snapshot, snapshot_for_repo, Inputs, Snapshot, State};

#[cfg(test)]
mod tests;
