//! The hash rules that wrote a lock record.
//!
//! A lock record holds hashes, and a hash depends on two things: the text
//! that was hashed, and the rules that turned the text into a hash. When a Ply
//! upgrade changes the rules, hashes change under code that nobody touched.
//! Each record therefore names its rules, so that Ply can tell "this code
//! changed" from "these two hashes can't be compared".
//!
//! The rules are versioned for each language, because a change to one adapter
//! leaves every other language's hashes as they were. They are stored on each
//! record, not once for the lock, for two reasons: a scoped `ply ack` rewrites
//! some records and keeps the rest, and git can merge records that two builds
//! of Ply wrote on two branches.

use std::fmt;
use std::str::FromStr;

use ply_ast::SymbolRecord;
use serde::{Deserialize, Serialize};

/// The version of the rules in [`crate::lock::doc_text_hash`]. Raise it when
/// the same doc gets another hash.
const DOC_VERSION: u32 = 1;
/// The version of the rules in [`crate::lock::file_content_hash`]. Raise it
/// when the same bytes get another hash.
const FILE_VERSION: u32 = 1;

const DOC: &str = "doc";
const FILE: &str = "file";

/// The name and version of one set of hash rules, written as `rust-1`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct HashRules {
    /// A language in lowercase, `doc`, or `file`.
    name: String,
    version: u32,
}

/// Whether this build can compare its own hashes with a record's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// The record was written by the rules of this build.
    Current,
    /// The record was written by earlier rules, or before records named their
    /// rules. `ply ack` brings it up to date.
    Older,
    /// The record was written by rules that this build doesn't have. Only a
    /// newer build can check it.
    Newer,
}

impl HashRules {
    /// The rules that hash the text of a binding doc.
    pub fn doc() -> Self {
        Self {
            name: DOC.to_string(),
            version: DOC_VERSION,
        }
    }

    /// The rules that hash the file that a `[[file:...]]` anchor names.
    pub fn file() -> Self {
        Self {
            name: FILE.to_string(),
            version: FILE_VERSION,
        }
    }

    /// The rules that hashed `symbol`, or `None` when no adapter owns its file.
    pub fn symbol(symbol: &SymbolRecord) -> Option<Self> {
        let language = symbol.language()?;
        Some(Self {
            name: language.name().to_ascii_lowercase(),
            version: language.hash_rules(),
        })
    }

    /// The version of the rules called `name` in this build.
    fn current_version(name: &str) -> Option<u32> {
        match name {
            DOC => Some(DOC_VERSION),
            FILE => Some(FILE_VERSION),
            _ => ply_ast::lang::by_name(name).map(|language| language.hash_rules()),
        }
    }

    /// How a record that names `rules` relates to this build.
    pub fn standing(rules: Option<&Self>) -> Standing {
        let Some(rules) = rules else {
            return Standing::Older;
        };
        match Self::current_version(&rules.name) {
            Some(current) if rules.version == current => Standing::Current,
            Some(current) if rules.version < current => Standing::Older,
            _ => Standing::Newer,
        }
    }

    /// Whether two records' hashes can be compared with each other. Records
    /// of two languages can: the rules didn't change under one text, the code
    /// moved from one language to another.
    pub fn comparable(a: Option<&Self>, b: Option<&Self>) -> bool {
        match (a, b) {
            (Some(a), Some(b)) => a.name != b.name || a.version == b.version,
            _ => false,
        }
    }

    /// Why this build can't compare hashes with a record that names `rules`,
    /// as a clause for a message.
    pub fn mismatch(rules: Option<&Self>) -> String {
        let Some(rules) = rules else {
            return "its lock record doesn't name the hash rules that wrote it".to_string();
        };
        match Self::current_version(&rules.name) {
            Some(current) => format!(
                "hash rules `{rules}` wrote its lock record, and this build uses `{}-{current}`",
                rules.name
            ),
            None => format!(
                "hash rules `{rules}` wrote its lock record, and this build doesn't have them"
            ),
        }
    }
}

impl fmt::Display for HashRules {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.name, self.version)
    }
}

impl FromStr for HashRules {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let invalid = || format!("`{raw}` is not a hash rules name such as `rust-1`");
        let (name, version) = raw.rsplit_once('-').ok_or_else(invalid)?;
        // The name reaches messages and the PR report, so it is held to the
        // characters that a rules name can have.
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_lowercase()) {
            return Err(invalid());
        }
        Ok(Self {
            name: name.to_string(),
            version: version.parse().map_err(|_| invalid())?,
        })
    }
}

impl TryFrom<String> for HashRules {
    type Error = String;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        raw.parse()
    }
}

impl From<HashRules> for String {
    fn from(rules: HashRules) -> Self {
        rules.to_string()
    }
}
