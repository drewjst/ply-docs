//! Checks the `root` argument of a tool call against the roots that the
//! client lists.
//!
//! The arguments of a call come from the model. The roots come from the
//! client, which is the program that the user set up. A `root` therefore
//! names a repository only if the client lists that folder or one around it,
//! so a call can't point the server at any folder on the machine.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// The path that a `file://` URI names, or `None` for any other text.
///
/// The host must be empty or `localhost`. A percent-encoded byte is decoded,
/// and a path that isn't UTF-8 after that is refused.
pub(crate) fn file_uri_path(uri: &str) -> Option<PathBuf> {
    let scheme = uri.get(..7)?;
    if !scheme.eq_ignore_ascii_case("file://") {
        return None;
    }
    let rest = &uri[7..];
    let slash = rest.find('/')?;
    let (host, path) = rest.split_at(slash);
    if !(host.is_empty() || host.eq_ignore_ascii_case("localhost")) {
        return None;
    }

    let mut bytes = Vec::with_capacity(path.len());
    let mut encoded = path.bytes();
    while let Some(byte) = encoded.next() {
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let hex = [encoded.next()?, encoded.next()?];
        // `from_str_radix` takes a sign, and `%+f` is no encoded byte.
        if !hex.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        let hex = std::str::from_utf8(&hex).ok()?;
        bytes.push(u8::from_str_radix(hex, 16).ok()?);
    }
    if bytes.contains(&0) {
        return None;
    }
    let path = String::from_utf8(bytes).ok()?;
    // `file:///C:/work` names `C:/work`.
    let drive = path.as_bytes().get(1..3).is_some_and(|at| {
        cfg!(windows) && at.first().is_some_and(u8::is_ascii_alphabetic) && at.get(1) == Some(&b':')
    });
    Some(PathBuf::from(if drive { &path[1..] } else { &path }))
}

/// The path that a `root` argument names. This reads the text only, and
/// not the file system.
///
/// # Errors
///
/// The text of the refusal, for the caller: the argument isn't an absolute
/// path or a `file://` URI.
pub(crate) fn requested_root(text: &str) -> Result<PathBuf, String> {
    let path = file_uri_path(text).unwrap_or_else(|| PathBuf::from(text));
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(format!(
            "`root` must be an absolute path or a `file://` URI, and `{text}` is neither"
        ))
    }
}

/// The folder at `path` as the file system resolves it, or `None` when no
/// folder is there or the server can't read it.
///
/// The caller must not tell the model which of the two it was, or that a
/// folder exists outside the client's roots: a call could then find out
/// which folders the machine has.
pub(crate) fn existing_folder(path: &Path) -> Option<PathBuf> {
    path.canonicalize().ok().filter(|real| real.is_dir())
}

/// The URIs in the client's answer to `roots/list`.
///
/// # Errors
///
/// Says what is wrong with an answer that isn't a list of roots.
pub(crate) fn root_uris(listed: &Value) -> Result<Vec<String>, String> {
    let malformed = || "the client's roots must be `{\"roots\": [{\"uri\": ...}]}`".to_string();
    let roots = listed
        .get("roots")
        .and_then(Value::as_array)
        .ok_or_else(malformed)?;
    roots
        .iter()
        .map(|root| root.get("uri").and_then(Value::as_str).map(str::to_string))
        .collect::<Option<Vec<String>>>()
        .ok_or_else(malformed)
}

/// The folder at `path`, if one is there and it's inside the client's
/// roots. The server calls this after the client answered, so that the
/// folder is resolved as late as it can be before the query reads it.
pub(crate) fn listed_folder(path: &Path, uris: &[String]) -> Option<PathBuf> {
    existing_folder(path).filter(|root| within(root, uris))
}

/// Whether `root` is one of the client's roots or lies inside one. `root`
/// comes from [`existing_folder`], and each of `uris` is resolved the same
/// way, so a link can't lead out of a root. A root that isn't a `file://`
/// URI, or that doesn't exist, holds nothing.
pub(crate) fn within(root: &Path, uris: &[String]) -> bool {
    uris.iter()
        .filter_map(|uri| file_uri_path(uri)?.canonicalize().ok())
        .any(|listed| root.starts_with(listed))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use super::*;

    /// Clients write roots as URIs, and a folder name can hold a space or a
    /// character outside ASCII. Reading `%20` as three characters would
    /// refuse a `root` inside such a folder.
    #[test]
    fn a_file_uri_names_its_decoded_path() {
        let path = |uri| file_uri_path(uri).map(|p| p.to_string_lossy().into_owned());
        assert_eq!(path("file:///home/a/repo"), Some("/home/a/repo".into()));
        assert_eq!(path("FILE://localhost/home/a"), Some("/home/a".into()));
        assert_eq!(
            path("file:///home/my%20code/caf%C3%A9"),
            Some("/home/my code/café".into())
        );
        for other in [
            "https://example.com/repo",
            "/home/a/repo",
            "file://",
            "file://server/share",
            "file:///a%2",
            "file:///a%zz",
            "file:///a%+fb",
            "file:///a%00b",
            "file:///a%ff",
        ] {
            assert_eq!(path(other), None, "{other}");
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ply-mcp-roots-{name}-{}", std::process::id()));
        if dir.exists() {
            fs::remove_dir_all(&dir).unwrap();
        }
        fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    fn uri(path: &Path) -> String {
        format!("file://{}", path.to_string_lossy().replace(' ', "%20"))
    }

    /// A root holds itself and what is below it, and nothing beside it. A
    /// folder whose name starts with a root's name is beside it: comparing
    /// text would let `/work/repo-private` pass as inside `/work/repo`.
    #[test]
    fn a_root_holds_itself_and_what_is_below_it() {
        let dir = scratch("holds");
        for folder in ["my repo/sub", "my repo-private", "other"] {
            fs::create_dir_all(dir.join(folder)).unwrap();
        }
        let roots = [uri(&dir.join("my repo")), "https://example.com".to_string()];
        let inside = |folder: &str| within(&dir.join(folder), &roots);
        assert!(inside("my repo"));
        assert!(inside("my repo/sub"));
        assert!(!inside("my repo-private"));
        assert!(!inside("other"));
        assert!(!within(&dir, &roots));
        assert!(!within(&dir.join("my repo"), &[]));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A link inside a root can point anywhere. The folder that it leads to
    /// decides, or a link would take the server out of the client's roots.
    #[cfg(unix)]
    #[test]
    fn a_link_out_of_a_root_is_outside_it() {
        let dir = scratch("link");
        fs::create_dir_all(dir.join("root")).unwrap();
        fs::create_dir_all(dir.join("secret")).unwrap();
        std::os::unix::fs::symlink(dir.join("secret"), dir.join("root/link")).unwrap();
        let linked = requested_root(&dir.join("root/link").to_string_lossy()).unwrap();
        let linked = existing_folder(&linked).unwrap();
        assert_eq!(linked, dir.join("secret"));
        assert!(!within(&linked, &[uri(&dir.join("root"))]));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A relative path has no folder to start from, and the refusal names
    /// what the caller sent, so that the model can fix the argument. A file
    /// isn't a repository, and a folder that doesn't exist is none either.
    #[test]
    fn a_root_argument_is_an_absolute_folder() {
        let dir = scratch("argument");
        fs::write(dir.join("file.txt"), "x").unwrap();
        let folder = dir.to_string_lossy().into_owned();
        let resolved = |text: &str| existing_folder(&requested_root(text).unwrap());
        assert_eq!(resolved(&folder), Some(dir.clone()));
        assert_eq!(resolved(&uri(&dir)), Some(dir.clone()));
        assert!(requested_root("src").unwrap_err().contains("absolute path"));
        assert_eq!(resolved(&format!("{folder}/file.txt")), None);
        assert_eq!(resolved(&format!("{folder}/missing")), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The server reads the roots from JSON that the client wrote. An
    /// answer of another shape must be an error, not an empty list that
    /// reads as "no roots" for one reason and as a bug for another.
    #[test]
    fn the_roots_answer_is_a_list_of_uris() {
        let listed = json!({"roots": [{"uri": "file:///a", "name": "A"}, {"uri": "file:///b"}]});
        assert_eq!(root_uris(&listed).unwrap(), ["file:///a", "file:///b"]);
        assert_eq!(
            root_uris(&json!({"roots": []})).unwrap(),
            Vec::<String>::new()
        );
        for malformed in [
            json!({}),
            json!({"roots": "x"}),
            json!({"roots": [{"name": "A"}]}),
        ] {
            assert!(root_uris(&malformed).is_err(), "{malformed}");
        }
    }
}
