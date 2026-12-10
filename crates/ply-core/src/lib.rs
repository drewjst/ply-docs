pub mod config;
pub mod graph;
pub mod lock;
pub mod model;
pub mod parser;
pub mod render;
pub mod report;
pub mod sources;
pub mod verify;

pub use config::PlyConfig;
pub use graph::{CompiledContext, ContextSlice, KnowledgeGraph, OmittedDoc};
pub use lock::{
    build_lock, build_scoped_lock, diff_locks, file_content_hash, load_lock, parse_lock,
    write_lock_atomic, BindRecord, FileRecord, Lock, LockDiff, LockState, LOCK_PATH,
};
pub use model::{Anchor, AnchorKind, Authority, DocKind, DocStatus, Document, Evidence};
pub use parser::{
    parse_document, parse_document_str, parse_document_str_with, parse_document_with, sha256_short,
};
pub use report::{
    build_pr_report, extract_doc_section, render_pr_markdown, unified_diff, unified_diff_paths,
    DriftEvidence, DriftStatus, PrReport, PrReportCounts, UnacknowledgedItem,
};
pub use sources::{DocRule, DocRules, Preset, SourcesConfig};
pub use verify::{verify, Diagnostic, Report, Severity};
