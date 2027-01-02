//! Text helpers for metadata.

use std::borrow::Cow;

use crate::etree::{Id, Tree};
use crate::extraction::text::{is_visible, remove_control_characters, trim_plain, unescape};
use crate::xpaths::regex;

regex!(MARKUP, "(?s)<!--.*?-->|<[^>]*>");

pub(super) fn strip_markup(text: &str) -> Cow<'_, str> {
    if text.contains('<') {
        MARKUP.replace_all(text, "")
    } else {
        Cow::Borrowed(text)
    }
}

/// Collects text with whitespace collapsed, up to a number of characters.
struct Words {
    out: String,
    left: usize,
    space: bool,
}

impl Words {
    /// Returns whether there is room left.
    fn push(&mut self, text: &str) -> bool {
        for c in text.chars() {
            if self.left == 0 {
                return false;
            }
            if c.is_whitespace() {
                self.space = !self.out.is_empty();
                continue;
            }
            if self.space {
                self.out.push(' ');
                self.space = false;
                self.left -= 1;
                if self.left == 0 {
                    return false;
                }
            }
            self.out.push(c);
            self.left -= 1;
        }
        self.left > 0
    }
}

/// Start of an element's text, at most `max` characters, as if the skipped
/// descendants had been removed from the page. `separator` goes between the
/// texts of different elements.
pub(super) fn excerpt(
    tree: &Tree,
    id: Id,
    max: usize,
    separator: &str,
    skip: &dyn Fn(Id) -> bool,
) -> String {
    let mut words = Words {
        out: String::new(),
        left: max,
        space: false,
    };
    collect(tree, id, separator, skip, &mut words);
    words.out
}

fn collect(
    tree: &Tree,
    id: Id,
    separator: &str,
    skip: &dyn Fn(Id) -> bool,
    words: &mut Words,
) -> bool {
    if !tree.text(id).is_none_or(|text| words.push(text)) {
        return false;
    }
    for child in tree.children(id) {
        let separator = if skip(child) {
            ""
        } else {
            words.push(separator);
            if !collect(tree, child, separator, skip, words) {
                return false;
            }
            separator
        };
        if let Some(tail) = tree.tail(child) {
            words.push(separator);
            if !words.push(tail) {
                return false;
            }
        }
    }
    true
}

/// Final cleaning of a field.
pub(super) fn clean(text: &str) -> String {
    clean_decoded(&unescape(text))
}

/// Like [`clean`] for URLs, whose parameters may look like entities.
pub(super) fn clean_decoded(text: &str) -> String {
    const MAX_LENGTH: usize = 10_000;
    let text = match text.char_indices().nth(MAX_LENGTH) {
        Some(_) => text.chars().take(MAX_LENGTH - 1).chain(['…']).collect(),
        None => Cow::Borrowed(text),
    };
    let cleaned = trim_plain(&remove_control_characters(&text));
    if is_visible(&cleaned) {
        cleaned
    } else {
        String::new()
    }
}

/// Python's `str.title`.
pub(super) fn title_case(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_word = false;
    for c in text.chars() {
        if in_word {
            out.extend(c.to_lowercase());
        } else {
            out.extend(c.to_uppercase());
        }
        in_word = c.is_alphabetic();
    }
    out
}

/// Python's `str.islower`.
pub(super) fn is_lowercase(text: &str) -> bool {
    text.chars().any(char::is_lowercase) && !text.chars().any(char::is_uppercase)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::etree::Tag;

    #[test]
    fn excerpt_joins_text_around_skipped_elements() {
        let tree = Tree::parse("<p>a<i>b</i> c<time>x</time>d <b>e</b></p>");
        let p = tree.find(tree.root(), Tag::P).unwrap();
        let skip = |id| tree.tag(id) == Tag::Time;
        assert_eq!(excerpt(&tree, p, 50, "", &skip), "ab cd e");
        assert_eq!(excerpt(&tree, p, 50, " ", &skip), "a b cd e");
        assert_eq!(excerpt(&tree, p, 4, "", &skip), "ab c");
    }

    #[test]
    fn title_case_restarts_after_punctuation() {
        assert_eq!(title_case("john o'BRIEN-smith"), "John O'Brien-Smith");
        assert!(is_lowercase("abc 1") && !is_lowercase("aBc") && !is_lowercase("1"));
    }
}
