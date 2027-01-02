//! Extraction of the main content and comments, ported from Python
//! trafilatura 2.4.0.

pub(crate) mod baseline;
mod external;
mod justext;
mod main_content;
pub(crate) mod output;
pub(crate) mod processing;
mod readability;
pub(crate) mod sequence;
pub(crate) mod text;
pub(crate) mod url;

use crate::etree::{Id, Tree};

/// Result of an extraction step: an element holding the extracted blocks, in
/// a tree of its own or that of the page.
pub(crate) struct Extracted {
    pub tree: Tree,
    pub body: Id,
    /// Text content, used to measure and compare results.
    pub text: String,
}
