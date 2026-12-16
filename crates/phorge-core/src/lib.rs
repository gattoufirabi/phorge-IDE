//! Editor-agnostic building blocks: documents, text positions, project
//! file trees and workspace-wide search. Nothing in here depends on a UI.

pub mod document;
pub mod edit;
pub mod project;
pub mod search;
pub mod snippet;
pub mod text;

pub use document::{Document, DocumentId};
pub use project::{FileNode, ProjectTree};
pub use search::{
    SearchHit, SearchOptions, build_regex, find_all, replace_all, replacement_for, search_in_files,
};
pub use text::LineIndex;
