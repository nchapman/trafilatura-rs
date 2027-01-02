//! Metadata in `<meta>` elements, from `metadata.py` in Python trafilatura
//! 2.4.0.

use super::authors::{invert_citation_name, normalize_authors};
use super::language_code;
use super::text::strip_markup;
use crate::etree::{Id, Tag, TagSet, Tree};
use crate::extraction::text::{trim_plain, unescape};
use crate::result::Metadata;
use crate::urls::is_valid_url;
use crate::xpaths::attr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Author,
    Backup,
    Description,
    Image,
    Sitename,
    Tags,
    Title,
    Url,
}

fn field_by_property(key: &str) -> Option<Field> {
    Some(match key {
        "article:tag" => Field::Tags,
        "article:publisher" => Field::Sitename,
        "author" | "article:author" => Field::Author,
        "image" | "twitter:image" | "twitter:image:src" => Field::Image,
        _ => return None,
    })
}

fn field_by_name(key: &str) -> Option<Field> {
    Some(match key {
        "article:author"
        | "atc-metaauthor"
        | "author"
        | "authors"
        | "byl"
        | "citation_author"
        | "creator"
        | "dc.creator"
        | "dc.creator.aut"
        | "dc:creator"
        | "dcterms.creator"
        | "dcterms.creator.aut"
        | "dcsext.author"
        | "parsely-author"
        | "rbauthors"
        | "sailthru.author"
        | "shareaholic:article_author_name" => Field::Author,
        "citation_title" | "dc.title" | "dcterms.title" | "fb_title" | "headline"
        | "parsely-title" | "sailthru.title" | "shareaholic:title" | "rbtitle" | "title"
        | "twitter:title" => Field::Title,
        "dc.description"
        | "dc:description"
        | "dcterms.abstract"
        | "dcterms.description"
        | "description"
        | "sailthru.description"
        | "twitter:description" => Field::Description,
        "article:publisher"
        | "citation_journal_title"
        | "copyright"
        | "dc.publisher"
        | "dc:publisher"
        | "dcterms.publisher"
        | "publisher"
        | "sailthru.publisher"
        | "rbpubname" => Field::Sitename,
        "image"
        | "og:image"
        | "og:image:url"
        | "og:image:secure_url"
        | "twitter:image"
        | "twitter:image:src" => Field::Image,
        "citation_keywords"
        | "dcterms.subject"
        | "keywords"
        | "parsely-tags"
        | "shareaholic:keywords"
        | "tags" => Field::Tags,
        "twitter:url" => Field::Url,
        "twitter:site" | "application-name" => Field::Backup,
        key if key.contains("twitter:app:name") => Field::Backup,
        _ => return None,
    })
}

fn field_by_itemprop(key: &str) -> Option<Field> {
    Some(match key {
        "author" => Field::Author,
        "description" => Field::Description,
        "headline" => Field::Title,
        _ => return None,
    })
}

/// `<meta>` elements directly in the head.
fn head_metas(tree: &Tree) -> impl Iterator<Item = Id> + '_ {
    tree.iter(tree.root(), TagSet::of(&[Tag::Head]))
        .flat_map(|head| tree.children(head))
        .filter(|&id| tree.tag(id) == Tag::Meta)
}

/// See <https://ogp.me/>. Of repeated properties the last one counts.
fn read_opengraph(tree: &Tree, metadata: &mut Metadata) {
    for meta in head_metas(tree) {
        let (property, content) = (attr(tree, meta, "property"), attr(tree, meta, "content"));
        if !property.starts_with("og:") || content.trim().is_empty() {
            continue;
        }
        let content_owned = || content.to_string();
        match property {
            "og:type" => metadata.page_type = content.to_lowercase(),
            "og:title" => metadata.title = content_owned(),
            "og:site_name" => metadata.sitename = content_owned(),
            "og:description" => metadata.description = strip_markup(content).into_owned(),
            "og:image" | "og:image:url" | "og:image:secure_url" => {
                metadata.image = content_owned();
            }
            "og:url" if metadata.url.is_empty() && is_valid_url(content) => {
                metadata.url = content_owned();
            }
            "og:author" | "og:article:author" => {
                metadata.author = normalize_authors("", content);
            }
            _ => {}
        }
    }
}

fn normalize_tags(tags: &str) -> String {
    trim_plain(&unescape(tags)).replace(['"', '\''], "")
}

/// Tags from keyword lists, which hold several, and `article:tag` elements,
/// which hold one each.
#[derive(Default)]
struct Tags {
    found: Vec<String>,
    /// Positions of those from `article:tag`.
    single: Vec<usize>,
}

impl Tags {
    fn finish(mut self) -> Vec<String> {
        // the only article:tag may hold the whole list; two parts can be a name
        if let [position] = self.single[..] {
            let tag = self.found[position].clone();
            if tag.matches(',').count() > 1 {
                let parts = tag.split(',').map(String::from);
                self.found.splice(position..=position, parts);
            }
        }
        self.found.retain(|tag| !tag.trim().is_empty());
        self.found
    }
}

/// Reads the meta elements of the head. Also returns a name to use if there
/// is no better one for the site.
pub(super) fn read_meta_tags(tree: &Tree) -> (Metadata, Option<String>) {
    let mut metadata = Metadata::default();
    read_opengraph(tree, &mut metadata);
    let mut tags = Tags::default();
    let mut backups: Vec<(String, String)> = Vec::new();

    for meta in head_metas(tree) {
        let content = strip_markup(attr(tree, meta, "content"));
        let content = content.trim();
        let name = ["property", "name", "itemprop"]
            .into_iter()
            .find_map(|name| Some((name, tree.attr(meta, name)?)));
        let (Some((name, key)), false) = (name, content.is_empty()) else {
            continue;
        };
        let key = key.to_lowercase();
        let field = match name {
            "property" => field_by_property(&key),
            "name" => field_by_name(&key),
            _ => field_by_itemprop(&key),
        };
        let slot = match field {
            Some(Field::Author) => {
                let author = if key == "citation_author" {
                    invert_citation_name(content)
                } else {
                    content.to_string()
                };
                metadata.author = normalize_authors(&metadata.author, &author);
                continue;
            }
            Some(Field::Tags) => {
                let content = normalize_tags(content);
                if name == "name" {
                    tags.found.extend(content.split(',').map(String::from));
                } else {
                    tags.single.push(tags.found.len());
                    tags.found.push(content);
                }
                continue;
            }
            Some(Field::Backup) => {
                backups.push((key, content.to_string()));
                continue;
            }
            Some(Field::Url) if !is_valid_url(content) => continue,
            Some(Field::Description) => &mut metadata.description,
            Some(Field::Image) => &mut metadata.image,
            Some(Field::Sitename) => &mut metadata.sitename,
            Some(Field::Title) => &mut metadata.title,
            Some(Field::Url) => &mut metadata.url,
            None => continue,
        };
        if slot.is_empty() {
            *slot = content.to_string();
        }
    }
    metadata.tags = tags.finish();

    // names of apps come last
    let backup = ["application-name", "twitter:site"]
        .iter()
        .find_map(|name| backups.iter().position(|(key, _)| key == name))
        .or(if backups.is_empty() { None } else { Some(0) })
        .map(|position| backups.swap_remove(position).1);
    (metadata, backup)
}

/// Language declared in the markup.
pub(super) fn declared_language(tree: &Tree) -> Option<String> {
    let elements = |tag| tree.iter(tree.root(), TagSet::of(&[tag]));
    let by_meta = |name: &'static str, value: &'static str| {
        elements(Tag::Meta)
            .filter(move |&meta| attr(tree, meta, name).eq_ignore_ascii_case(value))
            .filter_map(|meta| tree.attr(meta, "content"))
    };
    elements(Tag::Html)
        .filter_map(|html| tree.attr(html, "lang"))
        .chain(by_meta("http-equiv", "content-language"))
        .chain(by_meta("property", "og:locale"))
        .find_map(language_code)
}
