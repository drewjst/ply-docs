//! The page's files, the snapshot payload, and the static export.
//!
//! The page is three files embedded in the binary. `snapshot.js` assigns the
//! snapshot to `window.PLY_DATA`: `ply ui` serves it, and `ply build` writes
//! it next to the page, so the export works from a `file://` URL, where
//! browsers block `fetch` of a local file.

use std::fs;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::Serialize;

use crate::snapshot::{snapshot_for_repo, Snapshot};

macro_rules! csp {
    () => {
        "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; base-uri 'none'; form-action 'none'"
    };
}

/// The policy in `index.html`. A `<meta>` policy cannot set `frame-ancestors`.
pub const CSP_META: &str = csp!();
/// The policy on every response from `ply ui`.
pub const CSP_HEADER: &str = concat!(csp!(), "; frame-ancestors 'none'");

/// The file that marks a directory as written by `ply build`.
pub const BUILD_MARKER: &str = ".ply-build";

const INDEX_HTML: &str = include_str!("../assets/index.html");
const APP_JS: &str = include_str!("../assets/app.js");
const APP_CSS: &str = include_str!("../assets/app.css");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asset {
    Index,
    Script,
    Style,
}

impl Asset {
    pub fn bytes(self) -> &'static [u8] {
        match self {
            Asset::Index => INDEX_HTML.as_bytes(),
            Asset::Script => APP_JS.as_bytes(),
            Asset::Style => APP_CSS.as_bytes(),
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Asset::Index => "text/html; charset=utf-8",
            Asset::Script => "text/javascript; charset=utf-8",
            Asset::Style => "text/css; charset=utf-8",
        }
    }

    fn file_name(self) -> &'static str {
        match self {
            Asset::Index => "index.html",
            Asset::Script => "app.js",
            Asset::Style => "app.css",
        }
    }
}

#[derive(Serialize)]
struct Payload<'a> {
    /// True when `ply ui` serves the page and the page should poll for changes.
    live: bool,
    fingerprint: Option<&'a str>,
    snapshot: &'a Snapshot,
}

/// The snapshot as JSON, with the fingerprint it was built at when it is live.
///
/// # Errors
///
/// Returns an error if the snapshot cannot be serialized.
pub fn payload_json(snapshot: &Snapshot, fingerprint: Option<&str>) -> Result<String> {
    Ok(serde_json::to_string(&Payload {
        live: fingerprint.is_some(),
        fingerprint,
        snapshot,
    })?)
}

/// The `snapshot.js` file for a JSON payload.
pub fn payload_script(payload_json: &str) -> String {
    format!("window.PLY_DATA = {payload_json};\n")
}

/// What `ply build` wrote.
#[derive(Debug)]
pub struct BuildSummary {
    pub out: PathBuf,
    pub files: Vec<&'static str>,
    pub docs: usize,
}

/// Writes the page and a snapshot of the repository at `root` to `out`.
///
/// `out` must be missing, empty, or a directory that an earlier `ply build`
/// wrote, so that a mistyped path never overwrites someone's files.
///
/// # Errors
///
/// Returns an error if `out` holds files that `ply build` did not write, if
/// the snapshot cannot be built, or if a file cannot be written.
pub fn build_site(root: &Path, out: &Path) -> Result<BuildSummary> {
    // A cloned repository can ship `ply-site` as a link, or a "previous
    // build" whose files are links. Writing through either would let the
    // repository overwrite any file the user can write.
    if is_symlink(out) {
        bail!(
            "`{}` is a symbolic link; `ply build` writes only into a real directory, so pass --out with a new or empty directory",
            out.display()
        );
    }
    if out.exists() {
        if !out.is_dir() {
            bail!("`{}` exists and is not a directory", out.display());
        }
        let has_entries = fs::read_dir(out)
            .with_context(|| format!("could not read `{}`", out.display()))?
            .next()
            .is_some();
        if has_entries && !is_regular_file(&out.join(BUILD_MARKER)) {
            bail!(
                "`{}` is not empty and has no `{BUILD_MARKER}` file, so `ply build` did not write it; pass --out with a new or empty directory",
                out.display()
            );
        }
    }
    let snapshot = snapshot_for_repo(root)?;
    let script = payload_script(&payload_json(&snapshot, None)?);

    fs::create_dir_all(out).with_context(|| format!("could not create `{}`", out.display()))?;
    let write = |name: &str, bytes: &[u8]| {
        replace_file(out, name, bytes)
            .with_context(|| format!("could not write `{}`", out.join(name).display()))
    };
    write(
        BUILD_MARKER,
        b"Written by `ply build`. `ply build` replaces the files in this directory.\n",
    )?;
    for asset in [Asset::Index, Asset::Script, Asset::Style] {
        write(asset.file_name(), asset.bytes())?;
    }
    write("snapshot.js", script.as_bytes())?;
    Ok(BuildSummary {
        out: out.to_path_buf(),
        files: vec!["index.html", "app.js", "app.css", "snapshot.js"],
        docs: snapshot.docs.len(),
    })
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

/// Writes `bytes` to `dir/name` without following a link at either path.
///
/// The bytes go to a new file (`create_new` refuses an existing path, links
/// included), which is then renamed over `name`. A rename replaces a link
/// itself and never writes to the file the link points to.
fn replace_file(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = dir.join(format!("{name}.ply-tmp"));
    match fs::remove_file(&tmp) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    file.write_all(bytes)?;
    drop(file);
    fs::rename(&tmp, dir.join(name))
}
