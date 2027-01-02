//! Basic extraction used when everything else falls short, ported from
//! `baseline.py` in Python trafilatura 2.4.0.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use super::text::{length, remove_control_characters, trim_plain, unescape};
use super::Extracted;
use crate::etree::{Id, Tag, TagSet, Tree};
use crate::settings::{DEDUPE_SCAN_CAP, MIN_DUPLICATE_LENGTH};
use crate::xpaths;

/// Text a strategy has to yield to be accepted.
const MIN_CONTENT_LENGTH: usize = 100;

/// Elements whose boundaries separate text.
const BLOCKS: TagSet = TagSet::of(&[
    Tag::Address,
    Tag::Article,
    Tag::Aside,
    Tag::Blockquote,
    Tag::Br,
    Tag::Dd,
    Tag::Div,
    Tag::Dl,
    Tag::Dt,
    Tag::Figcaption,
    Tag::Figure,
    Tag::Footer,
    Tag::Form,
    Tag::H1,
    Tag::H2,
    Tag::H3,
    Tag::H4,
    Tag::H5,
    Tag::H6,
    Tag::Header,
    Tag::Hr,
    Tag::Li,
    Tag::Main,
    Tag::Nav,
    Tag::Ol,
    Tag::P,
    Tag::Pre,
    Tag::Section,
    Tag::Summary,
    Tag::Table,
    Tag::Td,
    Tag::Th,
    Tag::Tr,
    Tag::Ul,
]);

static JSON_HOOKS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"articleBody|reviewBody|recipeInstructions|acceptedAnswer|"(?:Product|VideoObject|HowTo)""#)
        .expect("valid regex")
});

/// Real tags, as opposed to comparisons such as "i<b and c>d".
static MARKUP: LazyLock<Regex> = LazyLock::new(|| {
    const NAMES: &str = "a|abbr|address|article|aside|b|blockquote|body|br|caption|cite|code|dd|del|div|dl|dt|em|figcaption|figure|footer|h[1-6]|head|header|hr|html|i|img|ins|kbd|li|main|mark|nav|ol|p|pre|q|quote|s|section|small|span|strong|sub|summary|sup|table|tbody|td|tfoot|th|thead|time|title|tr|u|ul";
    Regex::new(&format!(
        r"(?i)</(?:{NAMES})>|<(?:{NAMES})(?:/?>|\s[^<>=]*=[^<>]*>)"
    ))
    .expect("valid regex")
});

// ---------------------------------------------------------------------------
// Text with spaces between blocks
// ---------------------------------------------------------------------------

/// Trimmed text of an element with spaces at block boundaries, leaving out
/// the descendants to be skipped.
fn spaced_text(tree: &Tree, top: Id, skip: &dyn Fn(Id) -> bool) -> String {
    let mut out = String::new();
    append_spaced(tree, top, skip, &mut out);
    trim_plain(&out)
}

/// Text of an element with spaces at block boundaries.
pub(crate) fn block_text(tree: &Tree, id: Id) -> String {
    spaced_text(tree, id, &|_| false)
}

fn append_spaced(tree: &Tree, id: Id, skip: &dyn Fn(Id) -> bool, out: &mut String) {
    let is_block = BLOCKS.contains(tree.tag(id));
    if is_block {
        out.push(' ');
    }
    if let Some(text) = tree.text(id) {
        out.push_str(&remove_control_characters(text));
    }
    for child in tree.children(id) {
        if !skip(child) {
            append_spaced(tree, child, skip, out);
        }
        if let Some(tail) = tree.tail(child) {
            out.push_str(&remove_control_characters(tail));
        }
    }
    if is_block {
        out.push(' ');
    }
}

/// Text of the page without the most obvious boilerplate.
pub(crate) fn page_text(tree: &Tree) -> String {
    let body = tree.find(tree.root(), Tag::Body).unwrap_or(tree.root());
    spaced_text(tree, body, &|id| xpaths::basic_clean(tree, id))
}

/// Basic text dump of an HTML page. Input that is not an HTML document, such
/// as a feed, yields an empty string.
pub fn html2txt(html: &str) -> String {
    if starts_as_page(html) {
        page_text(&Tree::parse(html))
    } else {
        String::new()
    }
}

/// Whether the first start tag is `<html>`, `<head>` or `<body>`.
fn starts_as_page(html: &str) -> bool {
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        rest = &rest[start + 1..];
        let end = match rest.as_bytes().first() {
            Some(b'!') if rest.starts_with("!--") => rest.find("-->"),
            Some(b'!' | b'?' | b'/') => rest.find('>'),
            Some(c) if c.is_ascii_alphabetic() => {
                let end = rest.find(|c: char| !c.is_ascii_alphanumeric());
                let name = rest[..end.unwrap_or(rest.len())].to_ascii_lowercase();
                return matches!(name.as_str(), "html" | "head" | "body");
            }
            _ => Some(0),
        };
        match end {
            Some(end) => rest = &rest[end..],
            None => return false,
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Embedded JSON
// ---------------------------------------------------------------------------

/// Items of an array, or the value itself.
pub(crate) fn as_list(value: Option<&Value>) -> &[Value] {
    match value {
        None | Some(Value::Null) => &[],
        Some(Value::Array(items)) => items,
        Some(value) => std::slice::from_ref(value),
    }
}

/// Parses JSON that may have raw control characters in its strings.
pub(crate) fn parse_json(source: &str) -> Option<Value> {
    if let Ok(value) = serde_json::from_str(source) {
        return Some(value);
    }
    let mut repaired = String::with_capacity(source.len());
    let (mut in_string, mut escaped) = (false, false);
    for c in source.chars() {
        if in_string && !escaped && c < ' ' {
            repaired.push_str(&format!("\\u{:04x}", c as u32));
            continue;
        }
        repaired.push(c);
        if escaped {
            escaped = false;
        } else if in_string && c == '\\' {
            escaped = true;
        } else if c == '"' {
            in_string = !in_string;
        }
    }
    serde_json::from_str(&repaired).ok()
}

fn is_described_type(item: &Map<String, Value>) -> bool {
    as_list(item.get("@type"))
        .iter()
        .filter_map(Value::as_str)
        .any(|kind| kind.contains("Product") || kind.contains("VideoObject"))
}

/// Collects schema.org texts, and descriptions that only summarize.
fn walk_json(node: Option<&Value>, bodies: &mut Vec<String>, teasers: &mut Vec<String>) {
    let string = |item: &Map<String, Value>, key: &str| {
        item.get(key).and_then(Value::as_str).map(str::to_string)
    };
    for item in as_list(node).iter().filter_map(Value::as_object) {
        let texts = ["articleBody", "reviewBody"].map(|key| string(item, key));
        bodies.extend(texts.into_iter().flatten().filter(|text| !text.is_empty()));
        for key in ["recipeInstructions", "step"] {
            for step in as_list(item.get(key)) {
                bodies.extend(step.as_str().map(str::to_string));
                let Some(object) = step.as_object() else {
                    continue;
                };
                let parts = as_list(object.get("itemListElement"))
                    .iter()
                    .filter_map(Value::as_object);
                let texts = std::iter::once(object).chain(parts);
                bodies.extend(texts.filter_map(|part| string(part, "text")));
            }
        }
        let answer = item.get("acceptedAnswer").and_then(Value::as_object);
        bodies.extend(answer.and_then(|answer| string(answer, "text")));
        if is_described_type(item) {
            teasers.extend(string(item, "description"));
        }
        for key in ["@graph", "mainEntity"] {
            walk_json(item.get(key), bodies, teasers);
        }
    }
}

/// Posts that Discourse forums embed in an attribute of an empty page.
fn discourse_posts(tree: &Tree) -> Vec<String> {
    let preloaded = tree
        .iter(tree.root(), TagSet::of(&[Tag::Div]))
        .find(|&id| tree.attr(id, "id") == Some("data-preloaded"))
        .and_then(|id| tree.attr(id, "data-preloaded"))
        .and_then(|data| serde_json::from_str::<Value>(data).ok());
    let Some(Value::Object(preloaded)) = preloaded else {
        return Vec::new();
    };
    preloaded
        .iter()
        .filter(|(key, _)| key.starts_with("topic_"))
        .filter_map(|(_, value)| serde_json::from_str::<Value>(value.as_str()?).ok())
        .flat_map(|topic| match topic.pointer("/post_stream/posts") {
            Some(Value::Array(posts)) => posts.clone(),
            _ => Vec::new(),
        })
        .filter_map(|post| Some(post.get("cooked")?.as_str()?.to_string()))
        .collect()
}

fn embedded_texts(tree: &Tree) -> (Vec<String>, Vec<String>) {
    let (mut bodies, mut teasers) = (Vec::new(), Vec::new());
    for script in json_ld_scripts(tree) {
        if JSON_HOOKS.is_match(script) {
            if let Some(json) = parse_json(script) {
                walk_json(Some(&json), &mut bodies, &mut teasers);
            }
        }
    }
    bodies.extend(discourse_posts(tree));
    (bodies, teasers)
}

pub(crate) fn json_ld_scripts(tree: &Tree) -> impl Iterator<Item = &str> {
    tree.iter(tree.root(), TagSet::of(&[Tag::Script]))
        .filter(|&id| tree.attr(id, "type") == Some("application/ld+json"))
        .filter_map(|id| tree.text(id).map(|text| &**text))
}

/// Clean text of a JSON value, which may hold (escaped) markup.
fn render(raw: &str) -> String {
    let raw = unescape(raw);
    let raw = remove_control_characters(&raw);
    if MARKUP.is_match(&raw) {
        let tree = Tree::parse(&format!("<body><div>{raw}</div>"));
        spaced_text(&tree, tree.root(), &|_| false)
    } else {
        trim_plain(&raw)
    }
}

// ---------------------------------------------------------------------------
// Strategies
// ---------------------------------------------------------------------------

/// A body with one paragraph per text, optionally without repeated content.
fn build(texts: impl IntoIterator<Item = String>, dedupe: bool) -> Extracted {
    let mut tree = Tree::new(Tag::Body);
    let body = tree.root();
    let (mut joined, mut joined_length) = (String::new(), 0);
    for text in texts {
        let text_length = length(&text);
        let is_repeated = dedupe
            && text_length > MIN_DUPLICATE_LENGTH
            && joined_length <= DEDUPE_SCAN_CAP
            && joined.contains(&text);
        if text.is_empty() || is_repeated {
            continue;
        }
        let paragraph = tree.sub_element(body, Tag::P);
        tree.set_text(paragraph, Some(text.as_str().into()));
        if !joined.is_empty() {
            joined.push('\n');
            joined_length += 1;
        }
        joined.push_str(&text);
        joined_length += text_length;
    }
    Extracted {
        tree,
        body,
        text: joined,
    }
}

fn attempt(texts: impl IntoIterator<Item = String>, dedupe: bool) -> Option<Extracted> {
    Some(build(texts, dedupe)).filter(|result| length(&result.text) > MIN_CONTENT_LENGTH)
}

/// Takes the first source that yields enough text: embedded JSON, articles,
/// paragraphs, embedded summaries, and finally everything on the page.
pub(crate) fn baseline(tree: &Tree) -> Extracted {
    const ARTICLE: TagSet = TagSet::of(&[Tag::Article]);
    const PARAGRAPHS: TagSet = TagSet::of(&[
        Tag::Blockquote,
        Tag::Code,
        Tag::P,
        Tag::Pre,
        Tag::Q,
        Tag::Quote,
    ]);
    let (bodies, teasers) = embedded_texts(tree);
    if let Some(result) = attempt(bodies.iter().map(|text| render(text)), true) {
        return result;
    }

    let root = tree.root();
    let skip = |id| xpaths::basic_clean(tree, id);
    // elements with the tags that are neither removed nor inside another one
    let outermost = |tags: TagSet| {
        tree.descendants(root, tags).filter(move |&id| {
            !skip(id)
                && !tree
                    .ancestors(id)
                    .any(|a| tags.contains(tree.tag(a)) || (a != root && skip(a)))
        })
    };
    let mut articles: Vec<String> = outermost(ARTICLE)
        .map(|id| spaced_text(tree, id, &skip))
        .filter(|text| length(text) > MIN_CONTENT_LENGTH)
        .collect();
    if let Some(longest) = articles.iter().map(|text| length(text)).max() {
        // much smaller ones are teasers
        articles.retain(|text| length(text) * 5 >= longest);
        return build(articles, false);
    }
    let paragraphs = outermost(PARAGRAPHS).map(|id| spaced_text(tree, id, &skip));
    if let Some(result) = attempt(paragraphs, true) {
        return result;
    }

    let teaser = attempt(teasers.iter().map(|text| render(text)), true);
    let mut lines = Vec::new();
    if let Some(body) = tree.find(root, Tag::Body) {
        collect_lines(tree, body, &skip, &mut lines);
    }
    let dump = build([lines.join("\n")], false);
    teaser
        .filter(|teaser| length(&teaser.text) > length(&dump.text))
        .unwrap_or(dump)
}

fn collect_lines(tree: &Tree, id: Id, skip: &dyn Fn(Id) -> bool, lines: &mut Vec<String>) {
    let add = |lines: &mut Vec<String>, text: Option<&tendril::StrTendril>| {
        let text = text.map_or(String::new(), |t| trim_plain(&remove_control_characters(t)));
        if !text.is_empty() {
            lines.push(text);
        }
    };
    // text around a skipped element is joined
    let mut pending = tree.text(id).cloned();
    for child in tree.children(id) {
        if !skip(child) {
            add(lines, pending.take().as_ref());
            collect_lines(tree, child, skip, lines);
        }
        if let Some(tail) = tree.tail(child) {
            pending.get_or_insert_default().push_tendril(tail);
        }
    }
    add(lines, pending.as_ref());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn baseline_text(html: &str) -> String {
        baseline(&Tree::parse(html)).text
    }

    #[test]
    fn embedded_json_comes_first() {
        let text = "All the text there is. ".repeat(6);
        let html = format!(
            "<script type='application/ld+json'>{{\"@graph\": [{{\"articleBody\": \"&lt;p&gt;{text}\n&lt;/p&gt;\"}}]}}</script><p>{text} x</p>"
        );
        assert_eq!(baseline_text(&html), text.trim());
    }

    #[test]
    fn small_articles_next_to_a_long_one_are_dropped() {
        let html = format!(
            "<article>{}</article><article>{}</article>",
            "long ".repeat(200),
            "short ".repeat(20)
        );
        assert!(!baseline_text(&html).contains("short"));
    }

    #[test]
    fn nested_paragraphs_are_taken_once() {
        let text = "Some words in a quote. ".repeat(6);
        let html = format!("<blockquote><p>{text}</p></blockquote>");
        assert_eq!(baseline_text(&html), text.trim());
    }

    #[test]
    fn last_resort_is_the_whole_body() {
        let html = "<title>t</title><div>a<footer>f</footer>b<i>c</i></div><script>s</script>";
        assert_eq!(baseline_text(html), "ab\nc");
    }

    #[test]
    fn html2txt_separates_blocks_and_rejects_feeds() {
        let html =
            "<!-- <p> --><html><body><p>a</p><p>b<i>c</i></p><footer>f</footer></body></html>";
        assert_eq!(html2txt(html), "a bc");
        assert_eq!(
            html2txt("<?xml version='1.0'?><rss><title>x</title></rss>"),
            ""
        );
    }
}
