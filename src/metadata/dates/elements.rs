//! Dates in elements of the page that are likely to hold them.

use chrono::{DateTime, NaiveDate};

use super::parse::{date_in_url, parse_date, MAX_LENGTH};
use super::Range;
use crate::etree::{Id, Tag, TagSet, Tree};
use crate::metadata::text::excerpt;
use crate::xpaths::{attr, regex};

/// Texts have to be longer than this.
const MIN_LENGTH: usize = 6;
/// Pages with more elements of a kind are listings.
const MAX_CANDIDATES: usize = 1000;

// ---------------------------------------------------------------------------
// Meta elements
// ---------------------------------------------------------------------------

fn is_original(name: &str) -> bool {
    matches!(
        name,
        "analyticsattributes.articledate"
            | "article.created"
            | "article_date_original"
            | "article:post_date"
            | "article.published"
            | "article:published"
            | "article:published_date"
            | "article:published_time"
            | "article:publicationdate"
            | "bt:pubdate"
            | "citation_date"
            | "citation_publication_date"
            | "content_create_date"
            | "created"
            | "cxenseparse:recs:publishtime"
            | "date"
            | "date_created"
            | "date_published"
            | "datecreated"
            | "dateposted"
            | "datepublished"
            | "dc.date"
            | "dc.created"
            | "dc.date.created"
            | "dc.date.issued"
            | "dc.date.publication"
            | "dcsext.articlefirstpublished"
            | "dcterms.created"
            | "dcterms.date"
            | "dcterms.issued"
            | "dc:created"
            | "dc:date"
            | "displaydate"
            | "doc_date"
            | "field-name-post-date"
            | "gentime"
            | "mediator_published_time"
            | "meta"
            | "og:article:published"
            | "og:article:published_time"
            | "og:datepublished"
            | "og:pubdate"
            | "og:publish_date"
            | "og:published_time"
            | "og:question:published_time"
            | "og:regdate"
            | "originalpublicationdate"
            | "parsely-pub-date"
            | "pdate"
            | "ptime"
            | "pubdate"
            | "publishdate"
            | "publish_date"
            | "publish_time"
            | "publish-date"
            | "published-date"
            | "published_date"
            | "published_time"
            | "publisheddate"
            | "publication_date"
            | "rbpubdate"
            | "release_date"
            | "rnews:datepublished"
            | "sailthru.date"
            | "shareaholic:article_published_time"
            | "timestamp"
            | "twt-published-at"
            | "video:release_date"
            | "vr:published_time"
    )
}

fn is_modified_name(name: &str) -> bool {
    matches!(
        name,
        "lastdate" | "lastmod" | "lastmodified" | "last-modified" | "modified" | "utime"
    )
}

fn is_modified_property(property: &str) -> bool {
    matches!(
        property,
        "article:modified"
            | "article:modified_date"
            | "article:modified_time"
            | "article:post_modified"
            | "bt:moddate"
            | "datemodified"
            | "dc.modified"
            | "dcterms.modified"
            | "lastmodified"
            | "modified_time"
            | "modificationdate"
            | "og:article:modified_time"
            | "og:modified_time"
            | "og:updated_time"
            | "revision_date"
            | "updated_time"
    )
}

enum MetaDate {
    Original(NaiveDate),
    /// Used if there is nothing better.
    Reserve(NaiveDate),
}

fn read_meta(tree: &Tree, meta: Id, range: Range, extensive: bool) -> Option<MetaDate> {
    let content = tree.attr(meta, "content");
    let parse = || parse_date(content?, range, extensive);
    let value = |name| tree.attr(meta, name).map(str::to_lowercase);
    if let Some(name) = value("name") {
        return match name.as_str() {
            "og:url" => date_in_url(content?, range).map(MetaDate::Reserve),
            name if is_original(name) => parse().map(MetaDate::Original),
            name if is_modified_name(name) => parse().map(MetaDate::Reserve),
            _ => None,
        };
    }
    if let Some(property) = value("property") {
        return match property.as_str() {
            name if is_original(name) => parse().map(MetaDate::Original),
            name if is_modified_property(name) => parse().map(MetaDate::Reserve),
            _ => None,
        };
    }
    if let Some(itemprop) = value("itemprop") {
        return match itemprop.as_str() {
            "datecreated" | "datepublished" | "pubyear" => {
                let datetime = tree.attr(meta, "datetime").filter(|text| !text.is_empty());
                parse_date(datetime.or(content)?, range, extensive).map(MetaDate::Original)
            }
            "copyrightyear" => {
                let first_day = NaiveDate::from_ymd_opt(content?.parse().ok()?, 1, 1)?;
                range.check(first_day).map(MetaDate::Reserve)
            }
            _ => None,
        };
    }
    if let Some(pubdate) = value("pubdate") {
        return parse()
            .filter(|_| pubdate == "pubdate")
            .map(MetaDate::Original);
    }
    match value("http-equiv")?.as_str() {
        "date" => parse().map(MetaDate::Original),
        "last-modified" => parse().map(MetaDate::Reserve),
        _ => None,
    }
}

pub(super) fn meta_date(tree: &Tree, range: Range, extensive: bool) -> Option<NaiveDate> {
    let mut reserve = None;
    for meta in tree.descendants(tree.root(), TagSet::of(&[Tag::Meta])) {
        match read_meta(tree, meta, range, extensive) {
            Some(MetaDate::Original(date)) => return Some(date),
            Some(MetaDate::Reserve(date)) => reserve = Some(date),
            None => {}
        }
    }
    reserve
}

// ---------------------------------------------------------------------------
// Abbreviations
// ---------------------------------------------------------------------------

fn older(reference: Option<NaiveDate>, date: Option<NaiveDate>) -> Option<NaiveDate> {
    reference.into_iter().chain(date).min()
}

fn is_plausible_count(count: usize) -> bool {
    (1..=MAX_CANDIDATES).contains(&count)
}

/// Dates in `<abbr>` elements, as used by Facebook and some blogs.
pub(super) fn abbr_date(tree: &Tree, range: Range, extensive: bool) -> Option<NaiveDate> {
    let elements: Vec<Id> = tree
        .descendants(tree.root(), TagSet::of(&[Tag::Abbr]))
        .collect();
    if !is_plausible_count(elements.len()) {
        return None;
    }
    let mut reference = None;
    for &id in &elements {
        if let Some(seconds) = tree.attr(id, "data-utime") {
            let time = seconds.trim().parse().ok();
            let time = time.and_then(|seconds| DateTime::from_timestamp(seconds, 0));
            reference = older(reference, time.map(|time| time.date_naive()));
        } else if matches!(
            attr(tree, id, "class"),
            "date-published" | "published" | "time published"
        ) {
            if let Some(title) = tree.attr(id, "title") {
                if let Some(date) = parse_date(title, range, extensive) {
                    return Some(date);
                }
            } else if let Some(text) = tree.text(id) {
                // dates are longer than times of the day
                if text.chars().count() > 10 {
                    reference = older(reference, parse_date(text, range, extensive));
                }
            }
        }
    }
    reference.and_then(|date| range.check(date)).or_else(|| {
        let text = |id| excerpt(tree, id, MAX_LENGTH, "", &|_| false);
        first_date(tree, &elements, text, range, extensive)
    })
}

/// First date in the texts or link titles of elements.
fn first_date(
    tree: &Tree,
    elements: &[Id],
    text: impl Fn(Id) -> String,
    range: Range,
    extensive: bool,
) -> Option<NaiveDate> {
    if !is_plausible_count(elements.len()) {
        return None;
    }
    let parse = |text: &str| {
        let end = text.rfind(|c: char| c.is_ascii_digit())? + 1;
        parse_date(&text[..end], range, extensive)
    };
    let is_long = |text: &str| text.chars().nth(MIN_LENGTH).is_some();
    for &id in elements {
        let text = text(id);
        if is_long(&text) {
            if let Some(date) = parse(&text) {
                return Some(date);
            }
        }
        if let Some(title) = tree.attr(id, "title") {
            let title = crate::extraction::text::trim_plain(title);
            if is_long(&title) {
                let title: String = title.chars().take(MAX_LENGTH).collect();
                if let Some(date) = parse(&title) {
                    return Some(date);
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// The page without embedded content
// ---------------------------------------------------------------------------

const TEXT_TAGS: TagSet = TagSet::of(&[
    Tag::Div,
    Tag::H2,
    Tag::H3,
    Tag::H4,
    Tag::Li,
    Tag::P,
    Tag::Span,
    Tag::Time,
    Tag::Ul,
]);

/// View of a page that leaves out embedded content and the archive.org banner.
pub(super) struct Page<'a> {
    tree: &'a Tree,
    /// Remaining elements without the root, in document order.
    elements: Vec<Id>,
}

fn is_left_out(tree: &Tree, id: Id) -> bool {
    const EMBEDDED: TagSet = TagSet::of(&[
        Tag::Applet,
        Tag::Audio,
        Tag::Canvas,
        Tag::Datalist,
        Tag::Embed,
        Tag::Frame,
        Tag::Frameset,
        Tag::Iframe,
        Tag::Label,
        Tag::Map,
        Tag::Math,
        Tag::Noframes,
        Tag::Object,
        Tag::Picture,
        Tag::Svg,
        Tag::Track,
        Tag::Video,
    ]);
    match tree.tag(id) {
        Tag::Div => matches!(attr(tree, id, "id"), "wm-ipp-base" | "wm-ipp"),
        Tag::Other => tree.name(id) == "rdf",
        tag => EMBEDDED.contains(tag),
    }
}

impl<'a> Page<'a> {
    pub(super) fn new(tree: &'a Tree) -> Page<'a> {
        let mut elements = Vec::new();
        let mut next = tree.first_child(tree.root());
        while let Some(id) = next {
            next = if is_left_out(tree, id) {
                tree.after(id)
            } else {
                elements.push(id);
                tree.first_child(id).or_else(|| tree.after(id))
            };
        }
        Page { tree, elements }
    }

    fn select(&self, is_wanted: impl Fn(Id) -> bool) -> Vec<Id> {
        let elements = self.elements.iter().copied();
        elements.filter(|&id| is_wanted(id)).collect()
    }

    fn first_date(&self, elements: &[Id], range: Range, extensive: bool) -> Option<NaiveDate> {
        let skip = |id| is_left_out(self.tree, id);
        let text = |id| excerpt(self.tree, id, MAX_LENGTH, "", &skip);
        first_date(self.tree, elements, text, range, extensive)
    }

    /// Oldest date among the texts of common elements.
    pub(super) fn free_text_date(&self, range: Range) -> Option<NaiveDate> {
        let mut oldest = None;
        let mut read = |text: &str| {
            let text = text.trim();
            let length = text.chars().take(MAX_LENGTH).count();
            if length > MIN_LENGTH && length < MAX_LENGTH {
                oldest = older(oldest, parse_date(text, range, true));
            }
        };
        let tree = self.tree;
        for &id in &self.elements {
            if !TEXT_TAGS.contains(tree.tag(id)) {
                continue;
            }
            let mut text = tree.text(id).map(|text| text.to_string());
            for child in tree.children(id) {
                let tail = tree.tail(child);
                if is_left_out(tree, child) {
                    // the text around it is connected
                    if let Some(tail) = tail {
                        text.get_or_insert_default().push_str(tail);
                    }
                } else {
                    read(&text.take().unwrap_or_default());
                    text = tail.map(|tail| tail.to_string());
                }
            }
            read(&text.unwrap_or_default());
        }
        oldest
    }

    /// Text without scripts and styles.
    pub(super) fn text(&self) -> String {
        let skip = |id| {
            matches!(self.tree.tag(id), Tag::Script | Tag::Style) || is_left_out(self.tree, id)
        };
        excerpt(self.tree, self.tree.root(), usize::MAX, " ", &skip)
    }

    /// HTML source of the remaining page. Only digits and what is next to
    /// them matter, so special characters are not escaped.
    pub(super) fn source(&self) -> String {
        let mut out = String::new();
        write_source(self.tree, self.tree.root(), &mut out);
        out
    }
}

fn write_source(tree: &Tree, id: Id, out: &mut String) {
    let name = tree.name(id);
    out.push('<');
    out.push_str(name);
    for (key, value) in tree.attrs(id) {
        out.push(' ');
        out.push_str(key);
        out.push_str("=\"");
        if matches!(key, "href" | "src" | "action") {
            // lxml writes spaces as in "%20"
            out.push_str(&value.replace(' ', "%20"));
        } else {
            out.push_str(value);
        }
        out.push('"');
    }
    out.push('>');
    if let Some(text) = tree.text(id) {
        out.push_str(text);
    }
    for child in tree.children(id) {
        if !is_left_out(tree, child) {
            write_source(tree, child, out);
        }
        if let Some(tail) = tree.tail(child) {
            out.push_str(tail);
        }
    }
    out.push_str("</");
    out.push_str(name);
    out.push('>');
}

// ---------------------------------------------------------------------------
// Elements marked as dates
// ---------------------------------------------------------------------------

/// Of `id` and `class` only the one that comes first in the source is fully
/// tested.
fn is_date_element(tree: &Tree, id: Id) -> bool {
    regex!(DATE_CUE, "[Dd]ate|[Dd]atum|[Mm]eta|time|publish|footer");
    regex!(ITEMPROP_CUE, "[Dd]ate|[Dd]atum");
    regex!(
        CLASS_CUE,
        "info|post_detail|block-content|byline|subline|posted|submitted|created-post|",
        "publication|author|autor|field-content|fa-clock-o|fa-calendar|fecha|parution",
    );
    let (mut first, mut itemprop) = (None, None);
    for (name, value) in tree.attrs(id) {
        match name {
            "itemprop" => itemprop = Some(value),
            "id" | "class" if first.is_none() => first = Some(value),
            _ => {}
        }
    }
    itemprop.is_some_and(|value| ITEMPROP_CUE.is_match(value))
        || first.is_some_and(|value| {
            DATE_CUE.is_match(value)
                || CLASS_CUE.is_match(attr(tree, id, "class"))
                || attr(tree, id, "id").contains("footer-info-lastmod")
        })
}

pub(super) fn date_elements(page: &Page, range: Range, extensive: bool) -> Option<NaiveDate> {
    let elements = page.select(|id| match page.tree.tag(id) {
        Tag::Footer | Tag::Small => true,
        tag => (extensive || TEXT_TAGS.contains(tag)) && is_date_element(page.tree, id),
    });
    page.first_date(&elements, range, extensive)
}

pub(super) fn title_date(page: &Page, range: Range, extensive: bool) -> Option<NaiveDate> {
    let elements = page.select(|id| matches!(page.tree.tag(id), Tag::Title | Tag::H1));
    page.first_date(&elements, range, extensive)
}

/// Oldest date in `<time>` elements, unless one is marked as publication date.
pub(super) fn time_elements(page: &Page, range: Range, extensive: bool) -> Option<NaiveDate> {
    let tree = page.tree;
    let elements = page.select(|id| tree.tag(id) == Tag::Time);
    if !is_plausible_count(elements.len()) {
        return None;
    }
    let is_long = |text: &str| text.chars().nth(MIN_LENGTH).is_some();
    let mut oldest = None;
    for id in elements {
        let datetime = attr(tree, id, "datetime");
        if is_long(datetime) {
            let date = parse_date(datetime, range, extensive);
            let class = attr(tree, id, "class");
            let is_publication = attr(tree, id, "pubdate") == "pubdate"
                || class.starts_with("entry-date")
                || class.starts_with("entry-time");
            if is_publication && date.is_some() {
                return date;
            }
            if !is_publication {
                oldest = older(oldest, date);
            }
        } else if let Some(text) = tree.text(id).filter(|text| is_long(text)) {
            oldest = older(oldest, parse_date(text, range, extensive));
        }
    }
    oldest
}
