//! Text helpers with the semantics of Python's `utils.py`, aware of
//! formatting marks.
//!
//! Python unwraps `<b>`, `<i>` and other formatting tags before it extracts,
//! and its output depends on that. To produce the same text and still keep the
//! formatting in HTML, unwrapped tags leave a *mark* in the text: one control
//! character for the start and one for the end. The parser removes control
//! characters from pages, so marks cannot be confused with content. Everything
//! here that measures, compares or trims text treats marks as absent.

use std::borrow::Cow;
use std::sync::LazyLock;

use html5ever::data::NAMED_ENTITIES;
use regex::{Captures, Regex};
use tendril::StrTendril;

use crate::etree::{Id, Tag, Tree};

// ---------------------------------------------------------------------------
// Marks
// ---------------------------------------------------------------------------

/// Formatting tags represented by marks.
pub(crate) const MARKED_TAGS: [Tag; 11] = [
    Tag::B,
    Tag::Strong,
    Tag::I,
    Tag::Em,
    Tag::U,
    Tag::Kbd,
    Tag::Samp,
    Tag::Tt,
    Tag::Var,
    Tag::Sub,
    Tag::Sup,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mark {
    Start(Tag),
    End(Tag),
}

/// The 22 control characters used: 0x01-0x08 and 0x0e-0x1b.
const fn is_mark(byte: u8) -> bool {
    matches!(byte, 0x01..=0x08 | 0x0e..=0x1b)
}

fn is_mark_char(c: char) -> bool {
    c.is_ascii() && is_mark(c as u8)
}

fn encode(index: usize) -> char {
    let byte = if index < 8 {
        index + 1
    } else {
        index - 8 + 0x0e
    };
    byte as u8 as char
}

pub(crate) fn start_mark(tag: Tag) -> char {
    let index = MARKED_TAGS.iter().position(|&t| t == tag);
    encode(2 * index.expect("a formatting tag"))
}

pub(crate) fn end_mark(tag: Tag) -> char {
    let index = MARKED_TAGS.iter().position(|&t| t == tag);
    encode(2 * index.expect("a formatting tag") + 1)
}

pub(crate) fn decode_mark(c: char) -> Option<Mark> {
    if !is_mark_char(c) {
        return None;
    }
    let byte = c as usize;
    let index = if byte <= 8 { byte - 1 } else { byte - 0x0e + 8 };
    let tag = MARKED_TAGS[index / 2];
    Some(if index.is_multiple_of(2) {
        Mark::Start(tag)
    } else {
        Mark::End(tag)
    })
}

fn has_marks(text: &str) -> bool {
    // no early exit: this form is vectorized
    text.bytes().fold(false, |found, b| found | is_mark(b))
}

pub(crate) fn without_marks(text: &str) -> Cow<'_, str> {
    if has_marks(text) {
        Cow::Owned(text.chars().filter(|&c| !is_mark_char(c)).collect())
    } else {
        Cow::Borrowed(text)
    }
}

// ---------------------------------------------------------------------------
// Tests and measures
// ---------------------------------------------------------------------------

/// Whether there is any text, Python's `if text`.
pub(crate) fn filled(text: Option<&StrTendril>) -> bool {
    text.is_some_and(|text| text.bytes().any(|b| !is_mark(b)))
}

/// Zero-width joiners are needed in some scripts but invisible on their own.
fn is_joiner(c: char) -> bool {
    matches!(c, '\u{200c}' | '\u{200d}')
}

/// Whether the text has visible characters, Python's `text_chars_test`.
pub(crate) fn is_visible(text: &str) -> bool {
    text.chars()
        .any(|c| !c.is_whitespace() && !is_joiner(c) && !is_mark_char(c))
}

pub(crate) fn has_visible(text: Option<&StrTendril>) -> bool {
    text.is_some_and(|text| is_visible(text))
}

/// Length in characters.
pub(crate) fn length(text: &str) -> usize {
    let is_counted = |b: u8| (b & 0xc0) != 0x80 && !is_mark(b);
    text.bytes().filter(|&b| is_counted(b)).count()
}

/// Length of an element's text content.
pub(crate) fn content_length(tree: &Tree, id: Id) -> usize {
    tree.texts(id).map(|chunk| length(chunk)).sum()
}

/// Length of an element's text content once trimmed.
pub(crate) fn trimmed_length(tree: &Tree, id: Id) -> usize {
    let (mut total, mut in_word, mut words) = (0, false, 0);
    for chunk in tree.texts(id) {
        for c in chunk.chars() {
            if c.is_whitespace() {
                in_word = false;
            } else if !is_mark_char(c) {
                words += usize::from(!in_word);
                in_word = true;
                total += 1;
            }
        }
    }
    total + words.max(1) - 1
}

pub(crate) fn first_char(text: &str) -> Option<char> {
    text.chars().find(|&c| !is_mark_char(c))
}

pub(crate) fn last_char(text: &str) -> Option<char> {
    text.chars().rev().find(|&c| !is_mark_char(c))
}

pub(crate) fn starts_with_space(text: &str) -> bool {
    first_char(text).is_some_and(char::is_whitespace)
}

pub(crate) fn ends_with_space(text: &str) -> bool {
    last_char(text).is_some_and(char::is_whitespace)
}

// ---------------------------------------------------------------------------
// Trimming
// ---------------------------------------------------------------------------

fn is_trimmed(text: &str) -> bool {
    let mut after_space = true;
    for c in text.chars() {
        if c.is_whitespace() {
            if c != ' ' || after_space {
                return false;
            }
            after_space = true;
        } else if is_mark_char(c) {
            return false;
        } else {
            after_space = false;
        }
    }
    !after_space || text.is_empty()
}

/// Collapses whitespace and strips it at both ends. Marks stay next to the
/// text they enclose, and those around nothing but space are dropped.
pub(crate) fn trim(text: &str) -> Cow<'_, str> {
    if is_trimmed(text) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let (mut visible, mut space) = (false, false);
    let mut starts: Vec<char> = Vec::new();
    for c in text.chars() {
        if c.is_whitespace() {
            space = visible;
        } else {
            match decode_mark(c) {
                Some(Mark::Start(_)) => starts.push(c),
                Some(Mark::End(_)) => {
                    if starts.pop().is_none() {
                        out.push(c);
                    }
                }
                None => {
                    if space {
                        out.push(' ');
                        space = false;
                    }
                    out.extend(starts.drain(..));
                    out.push(c);
                    visible = true;
                }
            }
        }
    }
    out.extend(starts);
    Cow::Owned(out)
}

/// Trimmed text without marks.
pub(crate) fn trim_plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() {
            space = !out.is_empty();
        } else if !is_mark_char(c) {
            if space {
                out.push(' ');
                space = false;
            }
            out.push(c);
        }
    }
    out
}

/// Trimmed text for storing on an element, `trim(text) or None`.
pub(crate) fn trim_opt(text: Option<&StrTendril>) -> Option<StrTendril> {
    let text = text?;
    match trim(text) {
        Cow::Borrowed("") => None,
        Cow::Borrowed(_) => Some(text.clone()),
        Cow::Owned(trimmed) if trimmed.is_empty() => None,
        Cow::Owned(trimmed) => Some(trimmed.as_str().into()),
    }
}

/// Removes leading whitespace, marks stay.
pub(crate) fn strip_start(text: &str) -> Cow<'_, str> {
    let content = text.find(|c: char| !c.is_whitespace() && !is_mark_char(c));
    let (head, rest) = text.split_at(content.unwrap_or(text.len()));
    if !has_marks(head) {
        return Cow::Borrowed(rest);
    }
    let marks = head.chars().filter(|&c| is_mark_char(c));
    Cow::Owned(marks.chain(rest.chars()).collect())
}

/// Removes trailing whitespace, marks stay.
pub(crate) fn strip_end(text: &str) -> Cow<'_, str> {
    let content = text
        .char_indices()
        .rev()
        .find(|(_, c)| !c.is_whitespace() && !is_mark_char(*c));
    let (rest, end) = text.split_at(content.map_or(0, |(i, c)| i + c.len_utf8()));
    if !has_marks(end) {
        return Cow::Borrowed(rest);
    }
    let marks = end.chars().filter(|&c| is_mark_char(c));
    Cow::Owned(rest.chars().chain(marks).collect())
}

/// Text content of an element, trimmed and without marks. Inline boundaries
/// are not separated, Python's `_elem_text`.
pub(crate) fn element_text(tree: &Tree, id: Id) -> String {
    trim_plain(&tree.text_content(id))
}

/// `" ".join(element.itertext()).strip()`
pub(crate) fn joined_text(tree: &Tree, id: Id) -> String {
    let mut out = String::new();
    for chunk in tree.texts(id).filter(|chunk| filled(Some(chunk))) {
        out.push(' ');
        out.push_str(&without_marks(chunk));
    }
    let end = out.trim_end().len();
    out.truncate(end);
    let start = out.len() - out.trim_start().len();
    out.drain(..start);
    out
}

// ---------------------------------------------------------------------------
// Filters
// ---------------------------------------------------------------------------

/// Lines as in Python's `str.splitlines`.
pub(crate) fn split_lines(text: &str) -> impl Iterator<Item = &str> {
    let is_break = |c: char| {
        matches!(
            c,
            '\n' | '\r' | '\x0b' | '\x0c' | '\u{85}' | '\u{2028}' | '\u{2029}'
        )
    };
    // the empty pieces between \r and \n are harmless: callers skip empty lines
    text.split(is_break)
}

/// Social media and print buttons, after leading punctuation.
static BUTTON_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:Drucken|E-?Mail|Facebook|Flipboard|Google|Instagram|Linkedin|Mail|PDF|Pinterest|Pocket|Print|QQ|Reddit|Twitter|WeChat|WeiBo|Whatsapp|Xing|Mehr zum Thema:?|More on this.{0,8})$",
    )
    .expect("valid regex")
});

fn is_button_line(line: &str) -> bool {
    /// "More on this" and up to eight characters
    const LONGEST: usize = 12 + 8 * 4;
    let label = line.trim_start_matches(|c: char| !c.is_alphanumeric() && c != '_');
    !label.is_empty() && label.len() <= LONGEST && BUTTON_LINE.is_match(label)
}

/// Whether an element's text, or its tail if it has none, is unwanted.
pub(crate) fn is_unwanted(tree: &Tree, id: Id) -> bool {
    let text = tree.text(id);
    let tested = if filled(text) { text } else { tree.tail(id) };
    let Some(tested) = tested else {
        return true;
    };
    let tested = without_marks(tested);
    tested.chars().all(char::is_whitespace) || split_lines(&tested).any(is_button_line)
}

static UNPRINTABLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\p{C}&&[^\s\x{200c}\x{200d}\x01-\x08\x0e-\x1b]]+").expect("valid regex")
});

/// Removes characters that are neither printable nor whitespace, such as soft
/// hyphens. Marks stay.
pub(crate) fn remove_control_characters(text: &str) -> Cow<'_, str> {
    let clean_ascii = text
        .bytes()
        .fold(true, |ok, b| ok & (b < 0x7f) & (b >= 0x20 || b == b'\n'));
    if clean_ascii {
        Cow::Borrowed(text)
    } else {
        UNPRINTABLE.replace_all(text, "")
    }
}

// ---------------------------------------------------------------------------
// Entities
// ---------------------------------------------------------------------------

/// Looks up a named entity, with its semicolon if it has one.
fn named_entity(name: &str) -> Option<String> {
    let &(first, second) = NAMED_ENTITIES.get(name)?;
    // the table also lists prefixes of names, without a character
    let first = char::from_u32(first).filter(|&c| c != '\0')?;
    let second = char::from_u32(second).filter(|&c| c != '\0');
    Some(std::iter::once(first).chain(second).collect())
}

/// Character of a numeric reference as in Python's `html.unescape`.
fn numeric_entity(digits: &str) -> String {
    const WINDOWS_1252: [char; 32] = [
        '\u{20ac}', '\u{81}', '\u{201a}', '\u{192}', '\u{201e}', '\u{2026}', '\u{2020}',
        '\u{2021}', '\u{2c6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8d}', '\u{17d}',
        '\u{8f}', '\u{90}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}',
        '\u{2014}', '\u{2dc}', '\u{2122}', '\u{161}', '\u{203a}', '\u{153}', '\u{9d}', '\u{17e}',
        '\u{178}',
    ];
    let code = match digits.strip_prefix(['x', 'X']) {
        Some(hex) => u32::from_str_radix(hex, 16).ok(),
        None => digits.parse().ok(),
    };
    let is_noncharacter = |c: char| {
        matches!(c as u32 & 0xffff, 0xfffe | 0xffff) || ('\u{fdd0}'..='\u{fdef}').contains(&c)
    };
    match code.filter(|&code| code != 0).and_then(char::from_u32) {
        Some(c @ '\u{80}'..='\u{9f}') => WINDOWS_1252[c as usize - 0x80].to_string(),
        Some(c @ ('\t' | '\n' | '\r' | '\x0c' | ' '..='~' | '\u{a0}'..)) if !is_noncharacter(c) => {
            c.to_string()
        }
        Some(_) => String::new(),
        None => "\u{fffd}".to_string(),
    }
}

/// Decodes all character references, `html.unescape`.
pub(crate) fn unescape(text: &str) -> Cow<'_, str> {
    static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"&(?:#([0-9]+|[xX][0-9a-fA-F]+);?|([^\t\n\x0c <&#;]{1,32};?))")
            .expect("valid regex")
    });
    if !text.contains('&') {
        return Cow::Borrowed(text);
    }
    REFERENCE.replace_all(text, |reference: &Captures| {
        if let Some(digits) = reference.get(1) {
            return numeric_entity(digits.as_str());
        }
        // names without a semicolon may run into the following text
        let name = &reference[2];
        name.char_indices()
            .map(|(i, c)| i + c.len_utf8())
            .rev()
            .filter(|&end| end > 1)
            .find_map(|end| Some(named_entity(&name[..end])? + &name[end..]))
            .unwrap_or_else(|| reference[0].to_string())
    })
}

/// Decodes complete references only, so that "&region=us" stays as it is.
pub(crate) fn unescape_complete(text: &str) -> Cow<'_, str> {
    static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"&(?:#([0-9]+|[xX][0-9a-fA-F]+);|([A-Za-z][A-Za-z0-9]+;))")
            .expect("valid regex")
    });
    if !text.contains('&') {
        return Cow::Borrowed(text);
    }
    REFERENCE.replace_all(text, |reference: &Captures| match reference.get(1) {
        Some(digits) => numeric_entity(digits.as_str()),
        None => named_entity(&reference[2]).unwrap_or_else(|| reference[0].to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bold(text: &str) -> String {
        format!("{}{text}{}", start_mark(Tag::B), end_mark(Tag::B))
    }

    #[test]
    fn marks_round_trip() {
        for tag in MARKED_TAGS {
            assert_eq!(decode_mark(start_mark(tag)), Some(Mark::Start(tag)));
            assert_eq!(decode_mark(end_mark(tag)), Some(Mark::End(tag)));
        }
        for c in ['\t', '\n', '\r', '\x0b', '\x0c', ' ', 'a', '\x1c'] {
            assert_eq!(decode_mark(c), None);
        }
    }

    #[test]
    fn measures_ignore_marks() {
        let text = format!("é {}", bold("bc"));
        assert_eq!(length(&text), 4);
        assert_eq!(trim_plain(&text), "é bc");
        assert!(!is_visible(&bold(" ")));
        assert!(!filled(Some(&bold("").as_str().into())));
    }

    #[test]
    fn trim_keeps_marks_at_the_text_they_enclose() {
        let text = format!(" a {}c ", bold("  b\n "));
        assert_eq!(trim(&text), format!("a {} c", bold("b")));
        assert_eq!(trim(&format!("a {} b", bold(" "))), "a b");
        assert_eq!(trim("a b"), "a b");
        assert_eq!(trim("\u{a0}a\t\tb"), "a b");
        assert_eq!(trim("  "), "");
    }

    #[test]
    fn strips_one_side() {
        let text = bold(" a ");
        assert_eq!(strip_start(&text), bold("a "));
        assert_eq!(strip_end(&text), bold(" a"));
    }

    #[test]
    fn button_lines_are_unwanted() {
        for (html, unwanted) in [
            ("<p>» Facebook</p>", true),
            ("<p>text\nE-Mail</p>", true),
            ("<p>More on this story</p>", true),
            ("<p>More on this long story</p>", false),
            ("<p>Facebook is down</p>", false),
            ("<p> </p>", true),
        ] {
            let tree = Tree::parse(html);
            let p = tree
                .iter(tree.root(), crate::etree::TagSet::of(&[Tag::P]))
                .next()
                .unwrap();
            assert_eq!(is_unwanted(&tree, p), unwanted, "{html}");
        }
    }

    #[test]
    fn invisible_characters_are_removed() {
        assert_eq!(
            remove_control_characters("a\u{ad}b\u{200b}c\u{200d}d\u{a0}e\u{85}f"),
            "abc\u{200d}d\u{a0}e\u{85}f"
        );
    }

    #[test]
    fn entities_decode_like_python() {
        let text = "a &amp; b &ltc &copy2 &nosuch; &#39; &#x27 &#150; &#0; &region=us";
        assert_eq!(
            unescape(text),
            "a & b <c \u{a9}2 &nosuch; ' ' \u{2013} \u{fffd} \u{ae}ion=us"
        );
        assert_eq!(
            unescape_complete("&lt;b&gt; &region=us &copy &#39;"),
            "<b> &region=us &copy '"
        );
    }
}
