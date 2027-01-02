//! Cleaning, conversion and pruning of pages, ported from
//! `htmlprocessing.py` in Python trafilatura 2.4.0.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use tendril::StrTendril;

use super::text::{
    self, content_length, end_mark, filled, is_unwanted, start_mark, trim_opt, trimmed_length,
    MARKED_TAGS,
};
use crate::etree::{Id, Tag, TagSet, Tree};
use crate::options::{ExtractionFocus, Options};
use crate::urls;
use crate::utils::lru::LruCache;
use crate::xpaths::{self, Rule};

pub(crate) const HEADINGS: TagSet =
    TagSet::of(&[Tag::H1, Tag::H2, Tag::H3, Tag::H4, Tag::H5, Tag::H6]);
pub(crate) const MARKED: TagSet = TagSet::of(&MARKED_TAGS);

/// Inline elements that fold their children into their own text.
pub(crate) const INLINE_CONSUMING: TagSet = TagSet::of(&[Tag::Ref, Tag::Del]);
/// Plus code, which has text of its own but is rendered verbatim.
pub(crate) const INLINE_FORMATTABLE: TagSet = INLINE_CONSUMING.union(TagSet::of(&[Tag::Code]));
/// Plus images, which have no text.
pub(crate) const INLINE_CARRIED: TagSet = INLINE_FORMATTABLE.union(TagSet::of(&[Tag::Graphic]));

/// Element a converted `<pre>` came from, to restore it in HTML output.
pub(crate) const ORIGIN: &str = "origin";

/// Settings and state of one extraction pass.
pub(crate) struct Context<'a> {
    pub opts: &'a Options,
    pub focus: ExtractionFocus,
    /// URL that relative links refer to.
    pub base_url: Option<&'a str>,
    /// Texts seen so far, if repeated ones are to be dropped.
    seen: Option<RefCell<LruCache>>,
}

impl<'a> Context<'a> {
    pub(crate) fn new(opts: &'a Options, base_url: Option<&'a str>) -> Context<'a> {
        Context {
            opts,
            focus: opts.focus,
            base_url,
            seen: opts
                .deduplicate
                .then(|| RefCell::new(LruCache::new(opts.config.cache_size))),
        }
    }

    /// The same settings with another focus and nothing seen yet.
    pub(crate) fn with_focus(&self, focus: ExtractionFocus) -> Context<'a> {
        Context {
            focus,
            ..Context::new(self.opts, self.base_url)
        }
    }

    pub(crate) fn precision(&self) -> bool {
        self.focus == ExtractionFocus::FavorPrecision
    }

    pub(crate) fn recall(&self) -> bool {
        self.focus == ExtractionFocus::FavorRecall
    }

    pub(crate) fn balanced(&self) -> bool {
        self.focus == ExtractionFocus::Balanced
    }

    pub(crate) fn min_extracted_size(&self) -> usize {
        self.opts.config.min_extracted_size
    }

    /// Counts the element's text and tells if it was seen too often before.
    pub(crate) fn is_duplicate(&self, tree: &Tree, id: Id) -> bool {
        let Some(seen) = &self.seen else {
            return false;
        };
        let text = text::trim_plain(&text::joined_text(tree, id));
        if text::length(&text) <= self.opts.config.min_duplicate_check_size {
            return false;
        }
        let mut seen = seen.borrow_mut();
        let count = seen.get(&text).unwrap_or(0);
        seen.put(text, count + 1);
        count > self.opts.config.max_duplicate_count
    }
}

pub(crate) fn concat(parts: &[&str]) -> StrTendril {
    parts.concat().as_str().into()
}

// ---------------------------------------------------------------------------
// Images
// ---------------------------------------------------------------------------

static IMAGE_EXTENSION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\S\.(?:avif|bmp|gif|hei[cf]|jpe?g|png|webp)(?:\b|$)").expect("valid regex")
});

fn is_image_file(src: &str) -> bool {
    const MAX_LENGTH: usize = 8192;
    src.chars().take(MAX_LENGTH + 1).count() <= MAX_LENGTH && IMAGE_EXTENSION.is_match(src)
}

fn is_placeholder(src: &str) -> bool {
    const NAMES: [&str; 7] = [
        "blank",
        "dummy",
        "spacer",
        "placeholder",
        "pixel",
        "1x1",
        "transparent",
    ];
    let path = src.split('?').next().unwrap_or(src);
    let file = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    NAMES.iter().any(|name| file.starts_with(name))
}

/// Source of an image: lazy-loading attributes, `src`, then the first image of
/// a `srcset`. Placeholders only count if there is nothing else.
pub(crate) fn image_src(tree: &Tree, id: Id) -> Option<String> {
    let mut placeholder = None;
    for name in ["data-src", "data-lazy-src", "data-original", "src"] {
        let src = tree.attr(id, name).unwrap_or("").trim();
        if is_image_file(src) {
            if name == "src" && is_placeholder(src) {
                placeholder = Some(src.to_string());
                continue;
            }
            return Some(src.to_string());
        }
    }
    let data_srcs = tree
        .attrs(id)
        .filter(|(name, _)| name.starts_with("data-src") && !name.contains("srcset"))
        .map(|(_, value)| value);
    let main_srcsets = ["data-srcset", "srcset"]
        .into_iter()
        .filter_map(|name| tree.attr(id, name));
    let other_srcsets = tree
        .attrs(id)
        .filter(|(name, _)| name.contains("srcset") && !matches!(*name, "data-srcset" | "srcset"))
        .map(|(_, value)| value);
    let srcset_urls = main_srcsets
        .chain(other_srcsets)
        .flat_map(str::split_whitespace)
        .map(|url| url.trim_end_matches(','));
    data_srcs
        .chain(srcset_urls)
        .find(|src| is_image_file(src))
        .map(str::to_string)
        .or(placeholder)
}

/// Attributes of an image in the output, `None` if it has no usable source.
pub(crate) fn image_attributes(
    tree: &Tree,
    id: Id,
    ctx: &Context,
) -> Option<Vec<(&'static str, String)>> {
    let mut src = image_src(tree, id)?;
    if !src.starts_with("http") {
        src = match ctx.base_url {
            Some(base) => urls::join(base, &src).unwrap_or(src),
            None if src.starts_with("//") => format!("http:{src}"),
            None => src,
        };
    }
    let mut attributes = vec![("src", src)];
    for name in ["alt", "title"] {
        if let Some(value) = tree.attr(id, name).filter(|value| !value.is_empty()) {
            attributes.push((name, value.to_string()));
        }
    }
    Some(attributes)
}

pub(crate) fn replace_attributes(tree: &mut Tree, id: Id, attributes: &[(&'static str, String)]) {
    tree.clear_attrs(id);
    for (name, value) in attributes {
        tree.set_attr(id, name, value);
    }
}

// ---------------------------------------------------------------------------
// Cleaning
// ---------------------------------------------------------------------------

/// Removed with their content; forms are handled separately.
const CLEANED: TagSet = TagSet::of(&[
    Tag::Aside,
    Tag::Embed,
    Tag::Fencedframe,
    Tag::Footer,
    Tag::Head,
    Tag::Iframe,
    Tag::Menu,
    Tag::Object,
    Tag::Script,
    Tag::Applet,
    Tag::Audio,
    Tag::Canvas,
    Tag::Figure,
    Tag::Map,
    Tag::Picture,
    Tag::Svg,
    Tag::Video,
    Tag::Area,
    Tag::Blink,
    Tag::Button,
    Tag::Datalist,
    Tag::Dialog,
    Tag::Frame,
    Tag::Frameset,
    Tag::Fieldset,
    Tag::Link,
    Tag::Input,
    Tag::Label,
    Tag::Legend,
    Tag::Marquee,
    Tag::Math,
    Tag::Menuitem,
    Tag::Nav,
    Tag::Noindex,
    Tag::Noscript,
    Tag::Optgroup,
    Tag::Option,
    Tag::Output,
    Tag::Param,
    Tag::Progress,
    Tag::Rp,
    Tag::Rt,
    Tag::Rtc,
    Tag::Select,
    Tag::Source,
    Tag::Style,
    Tag::Track,
    Tag::Textarea,
    Tag::Time,
    Tag::Use,
]);

/// Replaced with their content.
const STRIPPED: TagSet = TagSet::of(&[
    Tag::Abbr,
    Tag::Acronym,
    Tag::Address,
    Tag::Bdi,
    Tag::Bdo,
    Tag::Big,
    Tag::Cite,
    Tag::Data,
    Tag::Dfn,
    Tag::Font,
    Tag::Hgroup,
    Tag::Img,
    Tag::Ins,
    Tag::Mark,
    Tag::Meta,
    Tag::Nobr,
    Tag::Ruby,
    Tag::Small,
    Tag::Tbody,
    Tag::Template,
    Tag::Tfoot,
    Tag::Thead,
    Tag::Wbr,
]);

const CUT_IF_EMPTY: TagSet = HEADINGS.union(TagSet::of(&[
    Tag::Article,
    Tag::B,
    Tag::Blockquote,
    Tag::Dd,
    Tag::Div,
    Tag::Dt,
    Tag::Em,
    Tag::I,
    Tag::Li,
    Tag::Main,
    Tag::P,
    Tag::Pre,
    Tag::Q,
    Tag::Section,
    Tag::Span,
    Tag::Strong,
]));

const TABLE_TAGS: TagSet = TagSet::of(&[Tag::Table, Tag::Td, Tag::Th, Tag::Tr]);
const IMAGE_CONTAINERS: TagSet = TagSet::of(&[Tag::Figure, Tag::Picture, Tag::Source]);

/// Keeps formulas as LaTeX source in the tail of `<math>`, which is removed
/// later on.
fn recover_math(tree: &mut Tree) {
    let formulas: Vec<Id> = tree.iter(tree.root(), TagSet::of(&[Tag::Math])).collect();
    for math in formulas {
        let annotation = tree.descendants(math, TagSet::ALL).find(|&id| {
            tree.name(id) == "annotation" && tree.attr(id, "encoding") == Some("application/x-tex")
        });
        let source = match annotation {
            Some(annotation) => tree.text(annotation).map_or("", |text| &**text),
            None => tree.attr(math, "alttext").unwrap_or(""),
        };
        let latex = text::trim_plain(source);
        if latex.is_empty() {
            continue;
        }
        let (open, close) = match tree.attr(math, "display") {
            Some("block") => ("\\[", "\\]"),
            _ => ("\\(", "\\)"),
        };
        let tail = tree.tail(math).cloned().unwrap_or_default();
        tree.set_tail(math, Some(concat(&[open, &latex, close, &tail])));
    }
}

/// Turns tables used for layout into plain containers and prepares the rest.
fn prepare_tables(tree: &mut Tree) {
    let root = tree.root();
    let candidates: Vec<Id> = tree
        .iter(root, TagSet::of(&[Tag::Figure, Tag::Table]))
        .collect();
    for id in candidates {
        let is_layout = if tree.tag(id) == Tag::Figure {
            tree.find(id, Tag::Table).is_some()
        } else {
            matches!(tree.attr(id, "role"), Some("presentation" | "none"))
        };
        if is_layout {
            tree.set_tag(id, Tag::Div);
        }
    }
    // a footer may precede the body in the source but is shown below it
    let footers: Vec<Id> = tree.iter(root, TagSet::of(&[Tag::Tfoot])).collect();
    for footer in footers {
        if let Some(table) = tree.parent(footer) {
            if tree.tag(table) == Tag::Table {
                tree.append(table, footer);
            }
        }
    }
    let header_cells: Vec<Id> = tree
        .iter(root, TagSet::of(&[Tag::Td]))
        .filter(|&cell| {
            let mut ancestors = tree.ancestors(cell).map(|id| tree.tag(id));
            ancestors.next() == Some(Tag::Tr) && ancestors.next() == Some(Tag::Thead)
        })
        .collect();
    for cell in header_cells {
        tree.set_tag(cell, Tag::Th);
    }
}

/// Moves images out of `<noscript>`, where lazy loading keeps its fallback,
/// unless they are tracking pixels or already present.
fn rescue_noscript_images(tree: &mut Tree) {
    const IMG: TagSet = TagSet::of(&[Tag::Img]);
    let mut seen: HashMap<Id, HashSet<String>> = HashMap::new();
    let fallbacks: Vec<Id> = tree
        .iter(tree.root(), TagSet::of(&[Tag::Noscript]))
        .collect();
    for noscript in fallbacks {
        let Some(parent) = tree.parent(noscript) else {
            continue;
        };
        let present = seen.entry(parent).or_insert_with(|| {
            tree.iter(parent, IMG)
                .filter(|&img| !tree.ancestors(img).any(|a| tree.tag(a) == Tag::Noscript))
                .filter_map(|img| image_src(tree, img))
                .collect()
        });
        let images: Vec<Id> = tree.iter(noscript, IMG).collect();
        for img in images {
            let Some(src) = image_src(tree, img) else {
                continue;
            };
            if !present.contains(&src) && tree.attr(img, "width") != Some("1") {
                tree.set_tail(img, None);
                tree.insert_before(noscript, img);
                present.insert(src);
            }
        }
    }
}

/// Removes forms, except those wrapping most of the page's text.
fn handle_forms(tree: &mut Tree) {
    let forms: Vec<Id> = tree.iter(tree.root(), TagSet::of(&[Tag::Form])).collect();
    if forms.is_empty() {
        return;
    }
    let total = content_length(tree, tree.root());
    for form in forms {
        if total > 0 && content_length(tree, form) * 2 > total {
            tree.set_tag(form, Tag::Div);
        } else {
            tree.delete(form, true);
        }
    }
}

/// Whether removing the tags would take every paragraph of the page along.
fn loses_all_paragraphs(tree: &Tree, cleaned: TagSet) -> bool {
    const ALTERNATE: TagSet = TagSet::of(&[Tag::Noscript, Tag::Fencedframe]);
    let inside = |id, tags: TagSet| tree.ancestors(id).any(|a| tags.contains(tree.tag(a)));
    let mut any = false;
    for p in tree.iter(tree.root(), TagSet::of(&[Tag::P])) {
        if inside(p, ALTERNATE) {
            continue;
        }
        if !inside(p, cleaned) {
            return false;
        }
        any = true;
    }
    any
}

fn has_fewer_words(tree: &Tree, limit: usize) -> bool {
    let words = tree
        .texts(tree.root())
        .flat_map(|chunk| chunk.split_whitespace());
    words.take(limit).count() < limit
}

/// Removes elements that never hold content.
pub(crate) fn clean(tree: &mut Tree, ctx: &Context) {
    const UNDO_MAX_WORDS: usize = 50;
    let root = tree.root();
    recover_math(tree);

    let (mut cleaned, mut stripped) = (CLEANED, STRIPPED);
    if ctx.opts.exclude_tables {
        cleaned = cleaned.union(TABLE_TAGS);
    } else {
        prepare_tables(tree);
    }
    if ctx.opts.include_images {
        cleaned = cleaned.without(IMAGE_CONTAINERS);
        stripped = stripped.without(TagSet::of(&[Tag::Img]));
        rescue_noscript_images(tree);
    }

    // templates are never shown, except for declarative shadow roots
    let templates: Vec<Id> = tree
        .iter(root, TagSet::of(&[Tag::Template]))
        .filter(|&id| {
            tree.attr(id, "shadowrootmode").is_none() && tree.attr(id, "shadowroot").is_none()
        })
        .collect();
    for template in templates {
        tree.delete(template, true);
    }

    tree.strip_tags(root, stripped);

    // undo the removal if it swallows the page, e.g. after an unclosed <aside>
    let backup = loses_all_paragraphs(tree, cleaned).then(|| tree.clone());
    tree.strip_elements(root, cleaned, false);
    if let Some(backup) = backup {
        if ctx.recall() || has_fewer_words(tree, UNDO_MAX_WORDS) {
            *tree = backup;
            if ctx.opts.exclude_tables && !ctx.recall() {
                tree.strip_tags(root, TABLE_TAGS);
            }
        }
    }

    // prefixed tags like Word's <o:p>
    let prefixed: Vec<Id> = tree
        .descendants(root, TagSet::of(&[Tag::Other]))
        .filter(|&id| tree.name(id).contains(':'))
        .collect();
    for id in prefixed {
        tree.unwrap(id);
    }

    handle_forms(tree);

    let empty: Vec<Id> = tree
        .descendants(root, CUT_IF_EMPTY)
        .filter(|&id| !tree.has_children(id) && !filled(tree.text(id)))
        .collect();
    for id in empty {
        tree.delete(id, !ctx.precision());
    }
}

// ---------------------------------------------------------------------------
// Conversion
// ---------------------------------------------------------------------------

/// Removes the permalink anchors of documentation pages from headings.
fn remove_permalinks(tree: &mut Tree) {
    let links: Vec<(Id, Id)> = tree
        .iter(tree.root(), HEADINGS)
        .flat_map(|heading| {
            tree.descendants(heading, TagSet::of(&[Tag::A]))
                .map(move |link| (heading, link))
        })
        .filter(|&(_, link)| {
            let target = tree.attr(link, "href").unwrap_or("");
            let mut classes = tree.attr(link, "class").unwrap_or("").split_whitespace();
            target.starts_with('#')
                && target.len() > 1
                && classes.any(|class| matches!(class, "headerlink" | "doc-anchor"))
        })
        .collect();
    for (heading, link) in links {
        let mut parent = tree.parent(link);
        tree.delete(link, true);
        // an emptied wrapper must not swallow the text behind it
        while let Some(wrapper) = parent {
            if wrapper == heading || filled(tree.text(wrapper)) || tree.has_children(wrapper) {
                break;
            }
            parent = tree.parent(wrapper);
            tree.delete(wrapper, true);
        }
    }
}

fn convert_links(tree: &mut Tree, ctx: &Context) {
    const LINK: TagSet = TagSet::of(&[Tag::A]);
    let root = tree.root();
    let links: Vec<Id> = tree.iter(root, LINK).collect();
    if ctx.opts.include_links {
        for link in links {
            let target = tree.attr(link, "href").filter(|href| !href.is_empty());
            let target = target.map(|href| {
                ctx.base_url
                    .and_then(|base| urls::fix_relative(base, href))
                    .filter(|url| !url.is_empty())
                    .unwrap_or_else(|| href.to_string())
            });
            tree.set_tag(link, Tag::Ref);
            tree.clear_attrs(link);
            if let Some(target) = target {
                tree.set_attr(link, "target", &target);
            }
        }
        return;
    }
    // links in blocks are needed to measure link density
    let mut containers = TagSet::of(&[Tag::Div, Tag::Li, Tag::P]);
    if !ctx.opts.exclude_tables {
        containers = containers.union(TagSet::of(&[Tag::Table]));
    }
    for link in links {
        let container = tree
            .ancestors(link)
            .find(|&a| containers.contains(tree.tag(a)));
        if container.is_some_and(|container| container != root) {
            tree.set_tag(link, Tag::Ref);
        }
    }
    tree.strip_tags(root, LINK);
}

/// Unwraps formatting tags like Python, leaving marks to restore them.
fn mark_formatting(tree: &mut Tree) {
    let elements: Vec<Id> = tree.descendants(tree.root(), MARKED).collect();
    for id in elements {
        let tag = tree.tag(id);
        let content = tree.text(id).cloned().unwrap_or_default();
        let mut buffer = [0; 4];
        let marked = concat(&[start_mark(tag).encode_utf8(&mut buffer), &content]);
        tree.set_text(id, Some(marked));
        let end = end_mark(tag).encode_utf8(&mut buffer);
        tree.append_text(id, Some((&*end).into()));
        tree.unwrap(id);
    }
}

fn convert_list(tree: &mut Tree, list: Id) {
    let kind = tree.name(list).to_string();
    tree.set_attr(list, "rend", &kind);
    tree.set_tag(list, Tag::List);
    let items: Vec<Id> = tree
        .iter(list, TagSet::of(&[Tag::Dd, Tag::Dt, Tag::Li]))
        .collect();
    let mut number = 1;
    for item in items {
        let tag = tree.tag(item);
        if tag != Tag::Li {
            let rend = format!("{}-{number}", tree.name(item));
            tree.set_attr(item, "rend", &rend);
            number += usize::from(tag == Tag::Dd);
        }
        tree.set_tag(item, Tag::Item);
    }
}

/// Converts `<blockquote>` and `<pre>`; the latter is code if it looks like it.
fn convert_quote(tree: &mut Tree, id: Id) {
    const CODE_INDICATORS: [&str; 4] = ["{", "(\"", "('", "\n    "];
    if tree.tag(id) == Tag::Blockquote {
        // the language of a quotation, not of code
        tree.remove_attr(id, "lang");
        tree.set_tag(id, Tag::Quote);
        return;
    }
    let highlighted: Vec<Id> = tree
        .descendants(id, TagSet::of(&[Tag::Span]))
        .filter(|&span| {
            tree.attr(span, "class")
                .is_some_and(|class| class.starts_with("hljs"))
        })
        .collect();
    for &span in &highlighted {
        tree.clear_attrs(span);
    }
    let first = tree.first_child(id);
    let wraps_span =
        first.is_some_and(|first| tree.tag(first) == Tag::Span && tree.next(first).is_none());
    let looks_like_code = || {
        let text = tree.text(id).map_or("", |text| &**text);
        CODE_INDICATORS.iter().any(|token| text.contains(token))
    };
    if wraps_span || !highlighted.is_empty() || looks_like_code() {
        tree.set_attr(id, ORIGIN, "pre");
        tree.set_tag(id, Tag::Code);
    } else {
        tree.set_attr(id, "rend", "pre");
        tree.set_tag(id, Tag::Quote);
    }
}

fn convert_images(tree: &mut Tree, ctx: &Context) {
    const SOURCE: Tag = Tag::Source;
    let images: Vec<Id> = tree.iter(tree.root(), TagSet::of(&[Tag::Img])).collect();
    for img in images {
        if image_src(tree, img).is_none() {
            let preceding = std::iter::successors(tree.prev(img), |&id| tree.prev(id));
            let source = tree
                .ancestors(img)
                .chain(preceding)
                .find(|&id| tree.tag(id) == SOURCE);
            for name in ["srcset", "data-srcset"] {
                let value = source.and_then(|source| tree.attr(source, name));
                if let Some(value) = value.filter(|v| !v.is_empty()).map(str::to_string) {
                    tree.set_attr(img, name, &value);
                }
            }
        }
        tree.set_tag(img, Tag::Graphic);
    }
    if !ctx.opts.include_links {
        return;
    }
    // move images out of links
    let links: Vec<Id> = tree.iter(tree.root(), TagSet::of(&[Tag::Ref])).collect();
    for link in links {
        let images: Vec<Id> = tree.iter(link, TagSet::of(&[Tag::Graphic])).collect();
        for &image in &images {
            let tail = tree.tail(image).cloned();
            if let (Some(tail), Some(parent)) = (tail, tree.parent(image)) {
                match tree.prev(image) {
                    Some(prev) => {
                        let before = tree.tail(prev).cloned().unwrap_or_default();
                        tree.set_tail(prev, Some(concat(&[&before, &tail])));
                    }
                    None => {
                        let before = tree.text(parent).cloned().unwrap_or_default();
                        tree.set_text(parent, Some(concat(&[&before, &tail])));
                    }
                }
                tree.set_tail(image, None);
            }
            tree.insert_before(link, image);
        }
        if !images.is_empty() && trimmed_length(tree, link) == 0 {
            tree.delete(link, true);
        }
    }
}

/// Converts HTML to the tags the extraction works with.
pub(crate) fn convert_tags(tree: &mut Tree, ctx: &Context) {
    let root = tree.root();
    remove_permalinks(tree);
    convert_links(tree, ctx);

    // question headers of FAQ blocks are bold but act as titles
    let questions: Vec<Id> = tree
        .iter(root, TagSet::of(&[Tag::Strong]))
        .filter(|&id| {
            tree.attr(id, "class")
                .is_some_and(|class| class.contains("schema-faq-question"))
        })
        .collect();
    for id in questions {
        tree.clear_attrs(id);
        tree.set_attr(id, "rend", "h3");
        tree.set_tag(id, Tag::Head);
    }

    let mut scripts = tree.walk(root, TagSet::of(&[Tag::Sub, Tag::Sup]));
    while let Some(id) = scripts.next(tree) {
        if !filled(tree.text(id)) && !tree.has_children(id) {
            tree.delete(id, true);
        }
    }
    mark_formatting(tree);
    tree.strip_tags(root, TagSet::of(&[Tag::Q]));

    let converted = HEADINGS.union(TagSet::of(&[
        Tag::Dl,
        Tag::Ol,
        Tag::Ul,
        Tag::Br,
        Tag::Hr,
        Tag::Blockquote,
        Tag::Pre,
        Tag::Del,
        Tag::S,
        Tag::Strike,
        Tag::Details,
    ]));
    let elements: Vec<Id> = tree.iter(root, converted).collect();
    for id in elements {
        match tree.tag(id) {
            Tag::Dl | Tag::Ol | Tag::Ul => convert_list(tree, id),
            Tag::Br | Tag::Hr => tree.set_tag(id, Tag::Lb),
            Tag::Blockquote | Tag::Pre => convert_quote(tree, id),
            Tag::Del | Tag::S | Tag::Strike => tree.set_tag(id, Tag::Del),
            Tag::Details => {
                tree.set_tag(id, Tag::Div);
                let summaries: Vec<Id> = tree.iter(id, TagSet::of(&[Tag::Summary])).collect();
                for summary in summaries {
                    tree.set_tag(summary, Tag::Head);
                }
            }
            _ => {
                let level = tree.name(id).to_string();
                tree.clear_attrs(id);
                tree.set_attr(id, "rend", &level);
                tree.set_tag(id, Tag::Head);
            }
        }
    }
    if ctx.opts.include_images {
        convert_images(tree, ctx);
    }
}

// ---------------------------------------------------------------------------
// Pruning
// ---------------------------------------------------------------------------

/// Deletes the elements below `top` that match a rule, one pass per rule.
pub(crate) fn prune(tree: &mut Tree, top: Id, rules: &[Rule]) {
    for &rule in rules {
        let matches: Vec<Id> = xpaths::select(tree, top, rule).collect();
        for id in matches {
            tree.delete(id, true);
        }
    }
}

/// Like [`prune`], but deletes nothing if little text would be left.
pub(crate) fn prune_guarded(tree: &mut Tree, top: Id, rules: &[Rule]) {
    let mut matches: HashSet<Id> = HashSet::new();
    let mut outer: Vec<Id> = Vec::new();
    for &rule in rules {
        let selected = xpaths::select(tree, top, rule).filter(|&id| matches.insert(id));
        outer.extend(selected);
    }
    if outer.is_empty() {
        return;
    }
    outer.retain(|&id| !tree.ancestors(id).any(|a| matches.contains(&a)));
    let total = content_length(tree, top);
    let removed: usize = outer.iter().map(|&id| content_length(tree, id)).sum();
    if (total - removed) * 7 > total {
        for id in outer {
            tree.delete(id, true);
        }
    }
}

struct LinkInfo {
    /// Characters in links with text.
    length: usize,
    /// Links with text.
    count: usize,
    /// Links with fewer than ten characters.
    short: usize,
}

fn collect_link_info(tree: &Tree, links: &[Id]) -> LinkInfo {
    let mut info = LinkInfo {
        length: 0,
        count: 0,
        short: 0,
    };
    for &link in links {
        let length = trimmed_length(tree, link);
        if length > 0 {
            info.length += length;
            info.count += 1;
            info.short += usize::from(length < 10);
        }
    }
    info
}

fn links_below(tree: &Tree, id: Id) -> Vec<Id> {
    tree.descendants(id, TagSet::of(&[Tag::Ref])).collect()
}

/// Whether every link is alone in its paragraph, as in a list of documents.
fn is_paragraph_listing(tree: &Tree, links: &[Id]) -> bool {
    links.iter().all(|&link| {
        tree.parent(link).is_some_and(|parent| {
            tree.tag(parent) == Tag::P
                && tree
                    .descendants(parent, TagSet::of(&[Tag::Ref]))
                    .nth(1)
                    .is_none()
        })
    })
}

enum LinkDensity {
    Low,
    /// Short and with links, but not dominated by them.
    ShortWithLinks,
    High,
}

fn link_density(tree: &Tree, id: Id, precision: bool) -> LinkDensity {
    const LINK_FARM_RATIO: f64 = 0.9;
    let links = links_below(tree, id);
    if links.is_empty() || tree.find(id, Tag::Graphic).is_some() {
        return LinkDensity::Low;
    }
    let length = trimmed_length(tree, id);
    if let [link] = links[..] {
        let threshold = if precision { 10 } else { 100 };
        let link_length = trimmed_length(tree, link);
        if link_length > threshold && link_length as f64 > length as f64 * 0.9 {
            return LinkDensity::High;
        }
    }
    let limit = match (tree.tag(id) == Tag::P, tree.next(id).is_none()) {
        (true, true) => 60,
        (true, false) => 30,
        (false, true) => 300,
        (false, false) => 100,
    };
    if length < limit {
        let info = collect_link_info(tree, &links);
        let (linked, all) = (info.length as f64, length as f64);
        let mostly_short = info.count > 1 && info.short as f64 / info.count as f64 > 0.8;
        if info.count == 0 || linked > all * 0.8 || (mostly_short && linked > all * 0.02) {
            return LinkDensity::High;
        }
        return LinkDensity::ShortWithLinks;
    }
    // larger collections of links, unless they are long enough for a catalog
    if links.len() > 4 {
        let info = collect_link_info(tree, &links);
        if info.length as f64 > length as f64 * LINK_FARM_RATIO
            && info.length < 100 * info.count
            && !is_paragraph_listing(tree, &links)
        {
            return LinkDensity::High;
        }
    }
    LinkDensity::Low
}

pub(crate) fn is_link_table(tree: &Tree, table: Id) -> bool {
    let links = links_below(tree, table);
    if links.is_empty() {
        return false;
    }
    let length = trimmed_length(tree, table);
    if length < 200 {
        return false;
    }
    let linked = collect_link_info(tree, &links).length as f64;
    let ratio = if length < 1000 { 0.8 } else { 0.5 };
    linked > ratio * length as f64
}

/// Deletes elements made up mostly of links.
pub(crate) fn delete_by_link_density(
    tree: &mut Tree,
    top: Id,
    tag: Tag,
    backtracking: bool,
    precision: bool,
) {
    let max_length = if precision { 200 } else { 100 };
    let min_children = if precision { 1 } else { 3 };
    let deletions: Vec<Id> = tree
        .iter(top, TagSet::of(&[tag]))
        .filter(|&id| match link_density(tree, id, precision) {
            LinkDensity::High => true,
            LinkDensity::ShortWithLinks => {
                backtracking
                    && tree.children(id).nth(min_children - 1).is_some()
                    && trimmed_length(tree, id) < max_length
            }
            LinkDensity::Low => false,
        })
        .filter(|&id| {
            // the content of a list item or cell: the list is checked as a whole
            let parent = tree.parent(id).map(|parent| tree.tag(parent));
            !(tag == Tag::P && matches!(parent, Some(Tag::Item | Tag::Td | Tag::Th)))
        })
        .collect();
    for id in deletions {
        tree.delete(id, true);
    }
}

// ---------------------------------------------------------------------------
// Text nodes
// ---------------------------------------------------------------------------

/// Whether the element is a line break right before inline content.
pub(crate) fn separates_inline(tree: &Tree, id: Id) -> bool {
    tree.tag(id) == Tag::Lb
        && tree
            .next(id)
            .is_some_and(|next| INLINE_CARRIED.contains(tree.tag(next)))
}

/// Cleans an element's text and tail. False if it is to be discarded.
pub(crate) fn handle_textnode(
    tree: &mut Tree,
    id: Id,
    ctx: &Context,
    comments_fix: bool,
    preserve_spaces: bool,
) -> bool {
    let tag = tree.tag(id);
    if tag == Tag::Graphic && image_src(tree, id).is_some() {
        return true;
    }
    let childless = !tree.has_children(id);
    if tag == Tag::Done
        || (childless
            && !filled(tree.text(id))
            && !filled(tree.tail(id))
            && (comments_fix || !separates_inline(tree, id)))
    {
        return false;
    }
    if !comments_fix && tag == Tag::Lb {
        if !preserve_spaces {
            tree.set_tail(id, trim_opt(tree.tail(id)));
        }
        return true;
    }
    if childless && !filled(tree.text(id)) {
        let tail = tree.tail(id).cloned();
        tree.set_text(id, tail);
        tree.set_tail(id, None);
        if comments_fix && tag == Tag::Lb {
            tree.set_tag(id, Tag::P);
        }
    }
    if !preserve_spaces {
        tree.set_text(id, trim_opt(tree.text(id)));
        tree.set_tail(id, trim_opt(tree.tail(id)));
    }
    !(!filled(tree.text(id)) && is_unwanted(tree, id)) && !ctx.is_duplicate(tree, id)
}

/// Lighter variant of [`handle_textnode`].
pub(crate) fn process_node(tree: &mut Tree, id: Id, ctx: &Context) -> bool {
    let childless = !tree.has_children(id);
    if tree.tag(id) == Tag::Done || (childless && !filled(tree.text(id)) && !filled(tree.tail(id)))
    {
        return false;
    }
    tree.set_text(id, trim_opt(tree.text(id)));
    tree.set_tail(id, trim_opt(tree.tail(id)));
    if tree.tag(id) != Tag::Lb && childless && !filled(tree.text(id)) && filled(tree.tail(id)) {
        let tail = tree.tail(id).cloned();
        tree.set_text(id, tail);
        tree.set_tail(id, None);
    }
    let has_text = filled(tree.text(id)) || filled(tree.tail(id));
    !(has_text && (is_unwanted(tree, id) || ctx.is_duplicate(tree, id)))
}
