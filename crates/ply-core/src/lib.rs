mod atomic_write;
mod bundle;
pub mod code_roots;
pub mod config;
pub mod config_diff;
pub mod graph;
pub mod links;
pub mod lock;
pub mod model;
pub mod parser;
pub mod query;
pub mod render;
pub mod report;
pub mod retired;
pub mod rule_edit;
pub mod rules;
pub mod search;
mod slice;
pub mod sources;
pub mod tracked;
pub mod verify;

pub use atomic_write::write_atomic;
pub use bundle::why as format_relevance;
pub use code_roots::{other_source_folders, root_source_files};
pub use config::PlyConfig;
pub use graph::{
    ChangeSelection, CompiledContext, ContextSlice, Coverage, KnowledgeGraph, OmittedDoc,
    Relevance, RelevanceOrigin, SliceSection, TargetCoverage,
};
pub use links::{Link, Links, LINKS_PATH};
pub use lock::{
    build_lock, build_scoped_lock, diff_locks, file_content_hash, load_lock, parse_lock,
    parse_lock_skipping_duplicates, write_lock_atomic, BindRecord, DocRecord, DuplicateRecord,
    FileRecord, Lock, LockDiff, LockState, LOCK_PATH,
};
pub use model::{Anchor, AnchorKind, Authority, DocKind, DocStatus, Document, Evidence};
pub use parser::{
    parse_document, parse_document_str, parse_document_str_with, parse_document_with, sha256_short,
};
pub use query::{CheckOutput, CheckView, DiffOutput, DiffView, DocHash, Page, View};
pub use report::{
    build_pr_report, extract_anchor_claim, extract_doc_section, render_job_summary_markdown,
    render_pr_markdown, render_pr_markdown_with, unified_diff, unified_diff_paths, DriftEvidence,
    DriftStatus, FailOn, PrReport, PrReportCounts, RenderOptions, UnacknowledgedItem,
};
pub use retired::{retired_docs, RetiredBy, RetiredDoc};
pub use rule_edit::{Passage, RuleEdit};
pub use rules::HashRules;
pub use sources::{DocRule, DocRules, Preset, SourcesConfig};
pub use tracked::ChangedFiles;
pub use verify::{verify, Diagnostic, Report, Severity};
