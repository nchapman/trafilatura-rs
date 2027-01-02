//! Author names, from `json_metadata.py` and `metadata.py` in Python
//! trafilatura 2.4.0.

use std::borrow::Cow;

use regex::Captures;

use super::rules::{no_author, AUTHOR};
use super::text::{excerpt, strip_markup, title_case};
use crate::etree::Tree;
use crate::extraction::text::{length, trim_plain, unescape};
use crate::xpaths::regex;

regex!(
    PREFIX,
    r"(?i)^(?:(?:\w+\s+){0,4}?by(?:\s+|$)|",
    r"(?:[a-zäöüß]+(?:ed|t))? ?(?:written by|words by|words|by|von|from|por|par|door) )",
);
regex!(NUMBERS, r"(?:\b\d.|\d+\s).*$");
regex!(TWITTER, r"@\w+");
regex!(NICKNAME, r#"["‘(\{\[’'][^"]+?[‘’"')\]}]"#);
regex!(SPECIAL, r"[^\p{L}\p{N}_]+$|[:()?*$#!%/<>{}~¿]");
regex!(
    PREPOSITION,
    r"(?i)\b\s+(?:am|on|for|at|in|to|from|of|via|with|—|-|–)\s+.*"
);
regex!(EMAIL, r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b");
regex!(SEPARATOR, r"(?i)/|;|,|\||&|(?:^|\W)[ua]nd(?:$|\W)");
regex!(
    DATELINE,
    r"\s+(?:in|reporting\s+from)\s+[A-ZÀ-Þ][^,;|/&]*?(?:,\s*[A-ZÀ-Þ][^\s,;|/&]*)?",
    r"(?P<next>\s+(?:and|with)\s+|\s*[,;|/&]|$)",
);
regex!(
    EMOJI,
    "[\u{2600}-\u{26ff}\u{2700}-\u{27be}\u{1f300}-\u{1f64f}\u{1f680}-\u{1f6ff}",
    "\u{1f900}-\u{1f9ff}\u{1fa70}-\u{1faff}]+",
);
regex!(ESCAPE, r"\\u([0-9a-fA-F]{4})");

/// Decodes `\uXXXX` escapes; lone surrogates are dropped.
pub(super) fn decode_escapes(text: &str) -> Cow<'_, str> {
    ESCAPE.replace_all(text, |escape: &Captures| {
        let code = u32::from_str_radix(&escape[1], 16).expect("hexadecimal digits");
        char::from_u32(code).map(String::from).unwrap_or_default()
    })
}

/// Removes " in Paris, France" and the like up to the next name.
fn remove_datelines(text: &str) -> String {
    let (mut out, mut position) = (String::with_capacity(text.len()), 0);
    while let Some(found) = DATELINE.captures_at(text, position) {
        let start = found.get(0).expect("whole match").start();
        out.push_str(&text[position..start]);
        position = found.name("next").expect("group takes part").start();
    }
    out.push_str(&text[position..]);
    out
}

/// A single name without prefixes, handles and details that follow it.
fn clean_name(name: &str) -> String {
    let name = trim_plain(name);
    let name = EMOJI.replace_all(&name, "");
    let name = TWITTER.replace_all(&name, "");
    let name = trim_plain(&name.replace(['.', '_', '+'], " "));
    let name = NICKNAME.replace_all(&name, "");
    let name = SPECIAL.replace_all(&name, "");
    let name = PREFIX.replace(&name, "");
    let name = NUMBERS.replace(&name, "");
    PREPOSITION.replace(&name, "").into_owned()
}

/// Adds the names in a text to those known already, separated by "; ".
pub(super) fn normalize_authors(current: &str, text: &str) -> String {
    const MAX_WORD_LENGTH: usize = 50;
    let lowercase = text.to_lowercase();
    if lowercase.starts_with("http") || lowercase.starts_with("www.") {
        return current.to_string();
    }
    let mut names: Vec<String> = match current {
        "" => Vec::new(),
        current => current.split("; ").map(String::from).collect(),
    };
    let mut text = decode_escapes(text);
    if text.contains("&#") || text.contains("&amp;") {
        text = Cow::Owned(unescape(&text).into_owned());
    }
    let text = remove_datelines(&EMAIL.replace_all(&strip_markup(&text), ""));
    for name in SEPARATOR.split(&text) {
        let mut name = clean_name(name);
        let Some(first) = name.chars().next() else {
            continue;
        };
        if length(&name) >= MAX_WORD_LENGTH && !name.contains([' ', '-']) {
            continue;
        }
        if !first.is_uppercase() {
            name = title_case(&name);
        }
        if !names.contains(&name) {
            names.push(name);
        }
    }
    // only the fullest form of each name
    let fullest = names.iter().filter(|&name| {
        !names
            .iter()
            .any(|other| other != name && other.contains(name.as_str()))
    });
    let joined = fullest.cloned().collect::<Vec<_>>().join("; ");
    joined.trim_matches([';', ' ']).to_string()
}

/// Turns "Last, First" into "First Last". Lists of full names stay.
pub(super) fn invert_citation_name(name: &str) -> String {
    if let Some((last, first)) = name.split_once(',') {
        let (last, first) = (last.trim(), first.trim());
        if !last.is_empty()
            && !first.is_empty()
            && !first.contains(',')
            && !(last.contains(' ') && first.contains(' '))
        {
            return format!("{first} {last}");
        }
    }
    name.to_string()
}

pub(super) fn remove_excluded(authors: &str, excluded: &[String]) -> String {
    if excluded.is_empty() {
        return authors.to_string();
    }
    let excluded: Vec<String> = excluded.iter().map(|name| name.to_lowercase()).collect();
    let kept: Vec<&str> = authors
        .split(';')
        .map(str::trim)
        .filter(|name| !excluded.contains(&name.to_lowercase()))
        .collect();
    kept.join("; ").trim_matches([';', ' ']).to_string()
}

/// Author named in the page's text.
pub(super) fn find_author(tree: &Tree) -> String {
    const MAX_LENGTH: usize = 120;
    let skip = |id| no_author(tree, id);
    // the candidates of weaker rules, found on the way to those of the first
    let mut weaker = [Vec::new(), Vec::new()];
    let mut next = Some(tree.root());
    let text = |id| {
        let text = excerpt(tree, id, MAX_LENGTH, " ", &skip);
        ((3..MAX_LENGTH).contains(&length(&text))).then(|| normalize_authors("", &text))
    };
    while let Some(id) = next {
        let is_skipped = id != tree.root() && skip(id);
        if !is_skipped && id != tree.root() {
            if AUTHOR[0](tree, id) {
                if let Some(author) = text(id) {
                    return author;
                }
            }
            for (rule, found) in AUTHOR[1..].iter().zip(&mut weaker) {
                if rule(tree, id) {
                    found.push(id);
                }
            }
        }
        next = if is_skipped {
            tree.after(id)
        } else {
            tree.first_child(id).or_else(|| tree.after(id))
        };
    }
    weaker
        .iter()
        .flatten()
        .find_map(|&id| text(id))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cases from Python's `metadata_tests.py`.
    #[test]
    fn normalizes_authors() {
        for (current, text, expected) in [
            ("", "abc", "Abc"),
            ("", "Steve Steve 123", "Steve Steve"),
            ("", "By Steve Steve", "Steve Steve"),
            ("", "Seán Federico O'Murchú", "Seán Federico O'Murchú"),
            ("", "John Doe", "John Doe"),
            ("", "Alice; Bob", "Alice; Bob"),
            ("Alice", "Bob", "Alice; Bob"),
            ("Alice; Bob", "Bob", "Alice; Bob"),
            ("", "Jane Doe in Paris, France", "Jane Doe"),
            (
                "",
                "Jane Doe and Alice Smith in Paris",
                "Jane Doe; Alice Smith",
            ),
            ("", "words by Jane Doe", "Jane Doe"),
            ("", "Jenny Smith ❤️", "Jenny Smith"),
            ("", "Jane \\u00c9lise Doe", "Jane Élise Doe"),
            ("", "jane@example.org", ""),
            ("X Y", "https://example.org/jane", "X Y"),
            ("", "Jane", "Jane"),
            ("Jane", "Jane Doe", "Jane Doe"),
        ] {
            assert_eq!(normalize_authors(current, text), expected, "{text}");
        }
    }

    #[test]
    fn inverts_citation_names() {
        for (name, expected) in [
            ("Doe, Jane", "Jane Doe"),
            ("Doe, Jane Mary", "Jane Mary Doe"),
            ("Jane Doe, John Roe", "Jane Doe, John Roe"),
            ("Doe, Jane, Roe", "Doe, Jane, Roe"),
            ("Jane Doe", "Jane Doe"),
        ] {
            assert_eq!(invert_citation_name(name), expected);
        }
    }

    #[test]
    fn excluded_authors_ignore_case() {
        let excluded = ["A".to_string(), "b".to_string()];
        assert_eq!(remove_excluded("a; B; c; d", &excluded), "c; d");
        assert_eq!(remove_excluded("a", &excluded), "");
    }
}
