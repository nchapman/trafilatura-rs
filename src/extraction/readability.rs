//! Generic content extraction by scoring paragraphs, ported from the fork of
//! readability-lxml in Python trafilatura 2.4.0 (Apache-2.0).

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;

use super::text::trimmed_length;
use crate::etree::{Id, Tag, TagSet, Tree};

const MIN_TEXT_LENGTH: usize = 25;

static UNLIKELY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("combx|comment|community|disqus|extra|foot|header|menu|remark|rss|shoutbox|sidebar|sponsor|ad-break|agegate|pagination|pager|popup|tweet|twitter").expect("valid regex")
});
static MAYBE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("and|article|body|column|content|main|shadow").expect("valid regex")
});
static POSITIVE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("(?i)article|body|content|entry|hentry|main|page|pagination|post|text|blog|story")
        .expect("valid regex")
});
static NEGATIVE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("(?i)button|combx|comment|com-|contact|figure|foot|footer|footnote|form|input|masthead|media|meta|outbrain|promo|related|scroll|shoutbox|sidebar|sponsor|shopping|tags|tool|widget").expect("valid regex")
});
static VIDEO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)https?://(?:www\.)?(?:youtube|vimeo)\.com").expect("valid regex")
});

/// Tags that keep a `<div>` from being treated as a paragraph. Python tests
/// prefixes, which also catches `<picture>` or `<path>`.
const BLOCKS: TagSet = TagSet::of(&[
    Tag::Address,
    Tag::Article,
    Tag::Aside,
    Tag::Audio,
    Tag::Blockquote,
    Tag::Dl,
    Tag::Div,
    Tag::Img,
    Tag::Ol,
    Tag::P,
    Tag::Param,
    Tag::Picture,
    Tag::Pre,
    Tag::Progress,
    Tag::Table,
    Tag::Ul,
]);

const LINKS: TagSet = TagSet::of(&[Tag::A]);
const DIVS: TagSet = TagSet::of(&[Tag::Div]);

struct Scores {
    /// In order of first appearance.
    elements: Vec<(Id, f64)>,
    index: HashMap<Id, usize>,
}

impl Scores {
    fn get(&self, id: Id) -> Option<f64> {
        self.index.get(&id).map(|&i| self.elements[i].1)
    }
}

fn class_weight(tree: &Tree, id: Id) -> f64 {
    let weight = |value: &str| {
        let negative = if NEGATIVE.is_match(value) { -25.0 } else { 0.0 };
        let positive = if POSITIVE.is_match(value) { 25.0 } else { 0.0 };
        negative + positive
    };
    ["class", "id"]
        .into_iter()
        .filter_map(|name| tree.attr(id, name))
        .filter(|value| !value.is_empty())
        .map(weight)
        .sum()
}

fn tag_score(tag: Tag) -> f64 {
    match tag {
        Tag::Div | Tag::Article => 5.0,
        Tag::Pre | Tag::Td | Tag::Blockquote => 3.0,
        Tag::Address
        | Tag::Ol
        | Tag::Ul
        | Tag::Dl
        | Tag::Dd
        | Tag::Dt
        | Tag::Li
        | Tag::Form
        | Tag::Aside => -3.0,
        Tag::H1
        | Tag::H2
        | Tag::H3
        | Tag::H4
        | Tag::H5
        | Tag::H6
        | Tag::Th
        | Tag::Header
        | Tag::Footer
        | Tag::Nav => -5.0,
        _ => 0.0,
    }
}

fn link_density(tree: &Tree, id: Id) -> f64 {
    let linked: usize = tree
        .descendants(id, LINKS)
        .map(|link| trimmed_length(tree, link))
        .sum();
    if linked == 0 {
        return 0.0;
    }
    linked as f64 / trimmed_length(tree, id).max(1) as f64
}

fn count_commas(tree: &Tree, id: Id) -> usize {
    tree.texts(id)
        .map(|chunk| chunk.bytes().filter(|&b| b == b',').count())
        .sum()
}

fn drop_all(tree: &mut Tree, ids: Vec<Id>) {
    for id in ids {
        tree.delete(id, true);
    }
}

fn is_blank(text: &str) -> bool {
    text.chars().all(char::is_whitespace)
}

fn remove_unlikely(tree: &mut Tree) {
    let unlikely = tree
        .descendants(
            tree.root(),
            TagSet::ALL.without(TagSet::of(&[Tag::Body, Tag::Html])),
        )
        .filter(|&id| {
            let values = ["class", "id"].map(|name| tree.attr(id, name).unwrap_or(""));
            let attributes = match values {
                ["", ""] => return false,
                [value, ""] | ["", value] => value.to_lowercase(),
                [class, id] => format!("{class} {id}").to_lowercase(),
            };
            attributes.len() >= 2 && UNLIKELY.is_match(&attributes) && !MAYBE.is_match(&attributes)
        })
        .collect();
    drop_all(tree, unlikely);
}

fn holds_blocks(tree: &Tree, id: Id) -> bool {
    const PREFIXES: [&str; 12] = [
        "address",
        "article",
        "aside",
        "audio",
        "blockquote",
        "dl",
        "div",
        "img",
        "ol",
        "p",
        "table",
        "ul",
    ];
    tree.descendants(id, BLOCKS.union(TagSet::of(&[Tag::Other])))
        .any(|inner| {
            tree.tag(inner) != Tag::Other
                || PREFIXES.iter().any(|p| tree.name(inner).starts_with(p))
        })
}

/// Turns containers of loose text into paragraphs.
fn paragraphs_from_divs(tree: &mut Tree) {
    let root = tree.root();
    let divs: Vec<Id> = tree.descendants(root, DIVS).collect();
    for div in divs {
        let has_loose_text = || {
            let tails = tree.children(div).filter_map(|child| tree.tail(child));
            tree.text(div)
                .into_iter()
                .chain(tails)
                .any(|t| !is_blank(t))
        };
        if !holds_blocks(tree, div) && (tree.find(div, Tag::A).is_none() || has_loose_text()) {
            tree.set_tag(div, Tag::P);
        }
    }
    let divs: Vec<Id> = tree.descendants(root, DIVS).collect();
    for div in divs {
        let children: Vec<Id> = tree.children(div).collect();
        if let Some(text) = tree.text(div).filter(|text| !is_blank(text)).cloned() {
            let paragraph = tree.element(Tag::P);
            tree.set_text(paragraph, Some(text));
            tree.set_text(div, None);
            tree.insert_first(div, paragraph);
        }
        for child in children.into_iter().rev() {
            if let Some(tail) = tree.tail(child).filter(|tail| !is_blank(tail)).cloned() {
                let paragraph = tree.element(Tag::P);
                tree.set_text(paragraph, Some(tail));
                tree.set_tail(child, None);
                tree.insert_after(child, paragraph);
            }
            if tree.tag(child) == Tag::Br {
                tree.delete(child, true);
            }
        }
    }
}

fn score_paragraphs(tree: &Tree) -> Scores {
    let mut scores = Scores {
        elements: Vec::new(),
        index: HashMap::new(),
    };
    for id in tree.iter(tree.root(), TagSet::of(&[Tag::P, Tag::Pre, Tag::Td])) {
        let Some(parent) = tree.parent(id) else {
            continue;
        };
        let length = trimmed_length(tree, id);
        if length < MIN_TEXT_LENGTH {
            continue;
        }
        let commas = count_commas(tree, id) as f64;
        let score = 1.0 + (commas + 1.0) + (length as f64 / 100.0).min(3.0);
        let credited = [(Some(parent), score), (tree.parent(parent), score / 2.0)];
        for (element, credit) in credited {
            let Some(element) = element else {
                continue;
            };
            let position = *scores.index.entry(element).or_insert_with(|| {
                let initial = class_weight(tree, element) + tag_score(tree.tag(element));
                scores.elements.push((element, initial));
                scores.elements.len() - 1
            });
            scores.elements[position].1 += credit;
        }
    }
    for (element, score) in &mut scores.elements {
        *score *= 1.0 - link_density(tree, *element);
    }
    scores
}

/// Gathers the best candidate and the siblings related to it.
fn collect_article(tree: &mut Tree, scores: &Scores, best: Id, best_score: f64) -> Id {
    let threshold = (best_score * 0.2).max(10.0);
    let siblings: Vec<Id> = match tree.parent(best) {
        Some(parent) => tree.children(parent).collect(),
        None => vec![best],
    };
    let article = tree.element(Tag::Div);
    for sibling in siblings {
        let is_related = sibling == best
            || scores.get(sibling).is_some_and(|score| score >= threshold)
            || (tree.tag(sibling) == Tag::P && {
                let content = tree.text(sibling).map_or("", |text| &**text);
                let density = link_density(tree, sibling);
                if content.chars().count() > 80 {
                    density < 0.25
                } else {
                    let ends = content.ends_with('.') || content.ends_with(".\n");
                    density == 0.0 && (ends || content.contains(". "))
                }
            });
        if is_related {
            tree.append(article, sibling);
        }
    }
    article
}

/// Whether a container looks like boilerplate by what it holds.
fn is_cluttered(tree: &Tree, id: Id, weight: f64) -> bool {
    let count = |tag| tree.descendants(id, TagSet::of(&[tag])).count() as f64;
    let (paragraphs, images, embeds) = (count(Tag::P), count(Tag::Img), count(Tag::Embed));
    let items = count(Tag::Li) - 100.0;
    let inputs = tree
        .descendants(id, TagSet::of(&[Tag::Input]))
        .filter(|&input| tree.attr(input, "type") != Some("hidden"))
        .count() as f64;
    if (paragraphs > 0.0 && images > 1.0 + paragraphs * 1.3)
        || (items > paragraphs && !matches!(tree.tag(id), Tag::Ol | Tag::Ul))
        || inputs > paragraphs / 3.0
    {
        return true;
    }
    let length = trimmed_length(tree, id);
    if length < MIN_TEXT_LENGTH && (images == 0.0 || images > 2.0) {
        return true;
    }
    let max_density = if weight >= 25.0 { 0.5 } else { 0.2 };
    if link_density(tree, id) > max_density || (embeds == 1.0 && length < 75) || embeds > 1.0 {
        return true;
    }
    if length > 0 {
        return false;
    }
    // an image between long neighbours stays
    let nearest = |step: fn(&Tree, Id) -> Option<Id>| {
        std::iter::successors(step(tree, id), |&sibling| step(tree, sibling))
            .map(|sibling| trimmed_length(tree, sibling))
            .find(|&length| length > 0)
            .unwrap_or(0)
    };
    nearest(Tree::next) + nearest(Tree::prev) <= 1000
}

/// Cleans the article. False if nothing of it should be kept.
fn clean_article(tree: &mut Tree, article: Id, scores: &Scores) -> bool {
    let headers = tree
        .iter(article, super::processing::HEADINGS)
        .filter(|&id| class_weight(tree, id) < 0.0 || link_density(tree, id) > 0.33)
        .collect();
    drop_all(tree, headers);
    let forms = tree
        .iter(article, TagSet::of(&[Tag::Form, Tag::Textarea]))
        .collect();
    drop_all(tree, forms);
    let frames: Vec<Id> = tree.iter(article, TagSet::of(&[Tag::Iframe])).collect();
    for frame in frames {
        if tree
            .attr(frame, "src")
            .is_some_and(|src| VIDEO.is_match(src))
        {
            tree.set_text(frame, Some("VIDEO".into()));
        } else {
            tree.delete(frame, true);
        }
    }
    let containers: Vec<Id> = tree
        .iter(
            article,
            TagSet::of(&[
                Tag::Table,
                Tag::Ul,
                Tag::Div,
                Tag::Aside,
                Tag::Header,
                Tag::Footer,
                Tag::Section,
            ]),
        )
        .collect();
    for id in containers.into_iter().rev() {
        let weight = class_weight(tree, id);
        let is_unwanted = weight + scores.get(id).unwrap_or(0.0) < 0.0
            || (count_commas(tree, id) < 10 && is_cluttered(tree, id, weight));
        if is_unwanted {
            if id == article {
                return false;
            }
            tree.delete(id, true);
        }
    }
    true
}

/// Extracts the article of a page as a new tree, `None` if there is none.
pub(crate) fn extract(mut tree: Tree) -> Option<Tree> {
    let root = tree.root();
    let hidden = tree
        .iter(
            root,
            TagSet::of(&[Tag::Script, Tag::Style, Tag::Fencedframe]),
        )
        .collect();
    drop_all(&mut tree, hidden);
    remove_unlikely(&mut tree);
    paragraphs_from_divs(&mut tree);
    let scores = score_paragraphs(&tree);
    let best = scores
        .elements
        .iter()
        .copied()
        .reduce(|best, other| if other.1 > best.1 { other } else { best });
    let article = match best {
        Some((best, score)) => collect_article(&mut tree, &scores, best, score),
        None => tree
            .children(root)
            .find(|&id| tree.tag(id) == Tag::Body)
            .unwrap_or(root),
    };
    clean_article(&mut tree, article, &scores).then(|| reparse(&tree, article))
}

// ---------------------------------------------------------------------------
// Parsing the result again
// ---------------------------------------------------------------------------

/// Whether a start tag ends the open element, as observed in libxml2 2.14.
fn closes(open: Tag, new: Tag) -> bool {
    const TABLE_PARTS: TagSet = TagSet::of(&[Tag::Tbody, Tag::Tfoot, Tag::Tr, Tag::Td, Tag::Th]);
    const ROW_GROUPS: TagSet = TagSet::of(&[Tag::Tbody, Tag::Tfoot]);
    const DEFINITIONS: TagSet = TagSet::of(&[Tag::Dd, Tag::Dl, Tag::Dt, Tag::Form, Tag::Ul]);
    const PARAGRAPH_ENDS: TagSet = TABLE_PARTS
        .union(DEFINITIONS)
        .union(super::processing::HEADINGS)
        .union(TagSet::of(&[
            Tag::Address,
            Tag::Blockquote,
            Tag::Caption,
            Tag::Center,
            Tag::Col,
            Tag::Colgroup,
            Tag::Dir,
            Tag::Div,
            Tag::Fieldset,
            Tag::Hr,
            Tag::Li,
            Tag::Menu,
            Tag::Ol,
            Tag::P,
            Tag::Pre,
            Tag::Table,
        ]));
    let ends: TagSet = match open {
        Tag::P => PARAGRAPH_ENDS,
        Tag::A => TagSet::of(&[Tag::A, Tag::Fieldset, Tag::Table, Tag::Td, Tag::Th]),
        Tag::B | Tag::I => TagSet::of(&[Tag::Center, Tag::P, Tag::Td, Tag::Th]),
        Tag::Font => TagSet::of(&[Tag::Center, Tag::Td, Tag::Th]),
        Tag::U => TagSet::of(&[Tag::P, Tag::Td, Tag::Th]),
        Tag::Span => TagSet::of(&[Tag::Td, Tag::Th]),
        Tag::Big | Tag::S | Tag::Small | Tag::Strike | Tag::Tt => TagSet::of(&[Tag::P]),
        Tag::H1 | Tag::H2 | Tag::H3 | Tag::H4 | Tag::H5 | Tag::H6 => {
            TagSet::of(&[Tag::Fieldset, Tag::Form, Tag::Li, Tag::P, Tag::Table])
        }
        Tag::Li => TagSet::of(&[Tag::Li]),
        Tag::Address => DEFINITIONS.union(TagSet::of(&[Tag::Li])),
        Tag::Menu | Tag::Dir => DEFINITIONS,
        Tag::Pre => DEFINITIONS.union(TagSet::of(&[Tag::Fieldset, Tag::Li, Tag::Table])),
        Tag::Ul => TagSet::of(&[Tag::Address, Tag::Form, Tag::Menu, Tag::Pre]),
        Tag::Ol | Tag::Form => TagSet::of(&[Tag::Form]),
        Tag::Dl => TagSet::of(&[Tag::Form, Tag::Li]),
        Tag::Dt => TagSet::of(&[Tag::Dd, Tag::Dl]),
        Tag::Dd => TagSet::of(&[Tag::Dt]),
        Tag::Legend => TagSet::of(&[Tag::Fieldset]),
        Tag::Option => TagSet::of(&[Tag::Optgroup, Tag::Option]),
        Tag::Caption | Tag::Colgroup => {
            const ENDS: TagSet =
                TagSet::of(&[Tag::Colgroup, Tag::Tbody, Tag::Tfoot, Tag::Thead, Tag::Tr]);
            if open == Tag::Caption && new == Tag::Col {
                return true;
            }
            ENDS
        }
        Tag::Td | Tag::Th => TABLE_PARTS,
        Tag::Tr => ROW_GROUPS.union(TagSet::of(&[Tag::Tr])),
        Tag::Thead | Tag::Tbody => ROW_GROUPS,
        Tag::Tfoot => TagSet::of(&[Tag::Tbody]),
        _ => return false,
    };
    ends.contains(new)
}

/// An end tag only closes elements of up to its own priority.
fn end_priority(tag: Tag) -> u8 {
    match tag {
        Tag::Div => 150,
        Tag::Td | Tag::Th => 160,
        Tag::Tr => 170,
        Tag::Thead | Tag::Tbody | Tag::Tfoot => 180,
        Tag::Table => 190,
        _ => 100,
    }
}

/// Copies the article the way Python passes it on: written as XML and parsed
/// again as HTML, which splits elements such as nested paragraphs.
fn reparse(source: &Tree, article: Id) -> Tree {
    let mut result = Tree::new(Tag::Body);
    let mut open = vec![result.root()];
    let text = source.text(article).cloned();
    result.append_text(open[0], text);
    for child in source.children(article) {
        replay(source, child, &mut result, &mut open);
    }
    result
}

fn replay(source: &Tree, id: Id, result: &mut Tree, open: &mut Vec<Id>) {
    const VOID: TagSet = TagSet::of(&[
        Tag::Area,
        Tag::Base,
        Tag::Br,
        Tag::Col,
        Tag::Embed,
        Tag::Frame,
        Tag::Hr,
        Tag::Img,
        Tag::Input,
        Tag::Link,
        Tag::Meta,
        Tag::Param,
    ]);
    let tag = source.tag(id);
    while open.len() > 1 && closes(result.tag(open[open.len() - 1]), tag) {
        open.pop();
    }
    let copy = result.copy_element(source, id);
    result.append(open[open.len() - 1], copy);
    open.push(copy);
    result.set_text(copy, source.text(id).cloned());
    for child in source.children(id) {
        replay(source, child, result, open);
    }
    if VOID.contains(tag) {
        open.truncate(open.iter().position(|&o| o == copy).unwrap_or(open.len()));
    } else {
        end_tag(result, open, source.name(id), tag);
    }
    let tail = source.tail(id).cloned();
    result.append_text(open[open.len() - 1], tail);
}

fn end_tag(result: &Tree, open: &mut Vec<Id>, name: &str, tag: Tag) {
    for position in (1..open.len()).rev() {
        let candidate = open[position];
        if result.name(candidate) == name {
            open.truncate(position);
            return;
        }
        if end_priority(result.tag(candidate)) > end_priority(tag) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(tree: &Tree, id: Id) -> String {
        let text = |text: Option<&tendril::StrTendril>| text.map_or("", |t| &**t).to_string();
        let inner: String = tree
            .children(id)
            .map(|child| show(tree, child) + &text(tree.tail(child)))
            .collect();
        format!("<{0}>{1}{inner}</{0}>", tree.name(id), text(tree.text(id)))
    }

    /// Expected values recorded from lxml with libxml2 2.14.6.
    #[test]
    fn reparsing_closes_elements_like_libxml2() {
        let mut source = Tree::new(Tag::Body);
        let root = source.root();
        let p = source.sub_element(root, Tag::P);
        source.set_text(p, Some("a".into()));
        source.set_tail(p, Some("t".into()));
        let heading = source.sub_element(p, Tag::H2);
        source.set_text(heading, Some("b".into()));
        source.set_tail(heading, Some("c".into()));
        let result = reparse(&source, root);
        assert_eq!(
            show(&result, result.root()),
            "<body><p>a</p><h2>b</h2>ct</body>"
        );

        // not as a child of an inline element
        let span = source.sub_element(p, Tag::Span);
        source.append(span, heading);
        let result = reparse(&source, root);
        assert_eq!(
            show(&result, result.root()),
            "<body><p>a<span><h2>b</h2>c</span></p>t</body>"
        );
    }

    #[test]
    fn article_is_found_among_boilerplate() {
        let text = "Some text, with commas, long enough to count as a paragraph. ".repeat(3);
        let html = format!(
            "<div class=sidebar><p>{text}</p></div><div><div class=post><p>{text}</p><p>{text}</p></div>\
             <ul><li><a href=x>link</a></li></ul></div>"
        );
        let article = extract(Tree::parse(&html)).unwrap();
        let content = article.text_content(article.root());
        assert_eq!(content.matches("Some text").count(), 6);
        assert!(!content.contains("link"));
    }

    #[test]
    fn page_of_links_has_no_article() {
        let html = "<div><p><a href=x>A link with more than twenty-five characters</a></p></div>";
        assert!(extract(Tree::parse(html)).is_none());
    }
}
