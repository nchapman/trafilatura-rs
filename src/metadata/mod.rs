//! Metadata of a page, a port of `metadata.py` in Python trafilatura 2.4.0.

mod authors;
mod dates;
mod json_ld;
mod meta_tags;
mod rules;
mod text;
mod titles;

use std::collections::HashSet;

use self::authors::{find_author, remove_excluded};
use self::json_ld::read_json_ld;
use self::meta_tags::{declared_language, read_meta_tags};
use self::text::{clean, clean_decoded, is_lowercase, title_case};
use self::titles::{find_title, hostname_in_title, refine_title};
use crate::dom::Document;
use crate::etree::{Id, Tag, TagSet, Tree};
use crate::extraction::baseline::block_text;
use crate::options::{HtmlDateMode, Options};
use crate::result::Metadata;
use crate::urls;
use crate::xpaths::{attr, regex, select, Rule};

/// Extracts all metadata from the document.
pub fn extract_metadata(doc: &Document, opts: &Options) -> Metadata {
    read_metadata(&Tree::from_document(doc), opts)
}

pub(crate) fn read_metadata(tree: &Tree, opts: &Options) -> Metadata {
    let (mut metadata, backup_sitename) = read_meta_tags(tree);
    metadata.language = declared_language(tree).unwrap_or_default();
    // links come before the keywords in JSON-LD
    if metadata.tags.is_empty() {
        metadata.tags = find_tags(tree);
    }
    if !metadata.author.contains(' ') {
        metadata.author.clear();
    }
    read_json_ld(tree, &mut metadata, backup_sitename.as_deref());
    if metadata.sitename.is_empty() {
        metadata.sitename = backup_sitename.unwrap_or_default();
    }
    if metadata.title.is_empty() {
        metadata.title = find_title(tree);
    }

    let excluded = &opts.excluded_authors;
    metadata.author = remove_excluded(&metadata.author, excluded);
    if metadata.author.is_empty() {
        metadata.author = remove_excluded(&find_author(tree), excluded);
    }

    if metadata.url.is_empty() {
        metadata.url = find_url(tree)
            .or_else(|| opts.original_url.as_ref().map(ToString::to_string))
            .unwrap_or_default();
    }
    metadata.hostname = urls::domain(&metadata.url).unwrap_or_default();
    metadata.date = match (opts.html_date_override, opts.html_date_mode) {
        (Some(date), _) => Some(date),
        (None, HtmlDateMode::Disabled) => None,
        (None, mode) => {
            let is_extensive = !matches!(mode, HtmlDateMode::Fast);
            dates::find_date(tree, &metadata.url, is_extensive)
        }
    };
    metadata.sitename = finish_sitename(&metadata, tree);
    if metadata.categories.is_empty() {
        metadata.categories = find_categories(tree);
    }
    metadata.license = find_license(tree);

    clean_fields(&mut metadata);
    if !metadata.title.is_empty() {
        metadata.title = refine_title(
            &metadata.title,
            tree,
            &metadata.sitename,
            &metadata.hostname,
        );
    }
    metadata.image = absolute_image(&metadata);
    metadata
}

/// First two-letter code in a declared language such as "en-US" or "de, en".
fn language_code(value: &str) -> Option<String> {
    value
        .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
        .filter_map(|part| part.split(['-', '_']).next())
        .find(|code| code.len() == 2 && code.bytes().all(|b| b.is_ascii_alphabetic()))
        .map(str::to_ascii_lowercase)
}

// ---------------------------------------------------------------------------
// URL and site
// ---------------------------------------------------------------------------

/// Normalized URL of the page declared in the head.
fn find_url(tree: &Tree) -> Option<String> {
    const LINKS: [Rule; 3] = [
        |tree, id| tree.tag(id) == Tag::Link && attr(tree, id, "rel") == "canonical",
        |tree, id| tree.tag(id) == Tag::Base,
        |tree, id| {
            tree.tag(id) == Tag::Link
                && attr(tree, id, "rel") == "alternate"
                && attr(tree, id, "hreflang") == "x-default"
        },
    ];
    let head = tree.find(tree.root(), Tag::Head)?;
    let href = LINKS.iter().find_map(|&rule| {
        let href = tree.attr(select(tree, head, rule).next()?, "href")?;
        (!href.is_empty()).then_some(href)
    })?;
    let url = if href.starts_with("//") {
        format!("https:{href}")
    } else if href.starts_with('/') {
        // the host is that of a URL in the meta elements
        let base = tree
            .descendants(head, TagSet::of(&[Tag::Meta]))
            .filter(|&meta| {
                let name = Some(attr(tree, meta, "name")).filter(|name| !name.is_empty());
                let name = name.unwrap_or_else(|| attr(tree, meta, "property"));
                name.starts_with("og:") || name.starts_with("twitter:")
            })
            .find_map(|meta| urls::base_url(tree.attr(meta, "content")?));
        base.unwrap_or_default() + href
    } else {
        href.to_string()
    };
    urls::normalize_valid(&url)
}

fn finish_sitename(metadata: &Metadata, tree: &Tree) -> String {
    regex!(HOST, r"^https?://(?:www\.|w[0-9]+\.)?([^/]+)");
    let lowercase = metadata.sitename.to_lowercase();
    let is_url = ["http://", "https://", "www."]
        .iter()
        .any(|prefix| lowercase.starts_with(prefix));
    let sitename = if metadata.sitename.is_empty() || is_url {
        hostname_in_title(tree).unwrap_or_default()
    } else {
        metadata.sitename.clone()
    };
    if sitename.is_empty() {
        return HOST
            .captures(&metadata.url)
            .map(|host| host[1].to_string())
            .unwrap_or_default();
    }
    let sitename = sitename.trim_start_matches('@');
    if !sitename.contains('.') && is_lowercase(sitename) {
        title_case(sitename)
    } else {
        sitename.to_string()
    }
}

fn absolute_image(metadata: &Metadata) -> String {
    let image = &metadata.image;
    let is_absolute = image.starts_with("http://") || image.starts_with("https://");
    // a dot in the first segment means a host or junk, as in "cdn.org/i.jpg"
    let first_segment = image.split('/').next().unwrap_or_default();
    let has_host = first_segment.trim_matches('.').contains('.');
    if image.is_empty() || metadata.url.is_empty() || is_absolute || has_host {
        return image.clone();
    }
    urls::join(&metadata.url, image).unwrap_or_else(|| image.clone())
}

// ---------------------------------------------------------------------------
// Categories and tags
// ---------------------------------------------------------------------------

fn links(tree: &Tree, top: Id) -> impl Iterator<Item = (Id, &str)> {
    tree.descendants(top, TagSet::of(&[Tag::A]))
        .filter_map(|id| Some((id, tree.attr(id, "href")?)))
}

/// Links in blocks found by the rules, the first that finds any counts.
fn links_by_rules(tree: &Tree, rules: &[Rule], is_target: impl Fn(&str) -> bool) -> Vec<String> {
    for &rule in rules {
        let (mut seen, mut found) = (HashSet::new(), Vec::new());
        for block in select(tree, tree.root(), rule) {
            for (link, href) in links(tree, block) {
                // blocks may be nested
                if is_target(href) && seen.insert(link) {
                    found.push(block_text(tree, link));
                }
            }
        }
        if !found.is_empty() {
            return found;
        }
    }
    Vec::new()
}

/// Links whose `rel` names the kind.
fn links_by_rel(tree: &Tree, kind: &str) -> Vec<String> {
    links(tree, tree.root())
        .filter(|&(link, _)| {
            let rel = attr(tree, link, "rel").to_lowercase();
            let has = |name| rel.split_whitespace().any(|word| word == name);
            // WordPress marks categories as "category tag"
            has(kind) && (kind == "category" || !has("category"))
        })
        .map(|(link, _)| block_text(tree, link))
        .filter(|text| !text.is_empty())
        .collect()
}

fn find_tags(tree: &Tree) -> Vec<String> {
    regex!(TAG_LINK, "/tag(?:y|ies|s)?/");
    let found = links_by_rules(tree, &rules::TAGS, |href| TAG_LINK.is_match(href));
    if found.is_empty() {
        links_by_rel(tree, "tag")
    } else {
        found
    }
}

fn find_categories(tree: &Tree) -> Vec<String> {
    regex!(CATEGORY_LINK, "/categor(?:y|ies|s)?/");
    let found = links_by_rules(tree, &rules::CATEGORIES, |href| {
        CATEGORY_LINK.is_match(href)
    });
    if !found.is_empty() {
        return found;
    }
    let head = tree.find(tree.root(), Tag::Head);
    let sections: Vec<String> = head
        .into_iter()
        .flat_map(|head| tree.descendants(head, TagSet::of(&[Tag::Meta])))
        .filter(|&meta| {
            attr(tree, meta, "property") == "article:section"
                || attr(tree, meta, "name").contains("subject")
        })
        .filter_map(|meta| tree.attr(meta, "content").map(String::from))
        .collect();
    if sections.is_empty() {
        links_by_rel(tree, "category")
    } else {
        sections
    }
}

// ---------------------------------------------------------------------------
// License
// ---------------------------------------------------------------------------

/// Reads the license a link leads to, or its text. In `strict` mode the text
/// has to name a Creative Commons license.
fn parse_license(tree: &Tree, link: Id, strict: bool) -> Option<String> {
    regex!(
        LINKED,
        r"/(by-nc-nd|by-nc-sa|by-nc|by-nd|by-sa|by|zero)/([1-9]\.[0-9])"
    );
    regex!(
        NAMED,
        r"(?i)(?:cc|creative commons) (?:by-nc-nd|by-nc-sa|by-nc|by-nd|by-sa|by|zero) ?",
        r"(?:[1-9]\.[0-9])?",
    );
    if let Some(license) = LINKED.captures(attr(tree, link, "href")) {
        return Some(format!("CC {} {}", license[1].to_uppercase(), &license[2]));
    }
    let text = block_text(tree, link);
    if strict {
        NAMED.find(&text).map(|name| name.as_str().to_string())
    } else {
        Some(text).filter(|text| !text.is_empty())
    }
}

fn find_license(tree: &Tree) -> String {
    let is_labeled = |link| {
        let rel = attr(tree, link, "rel").to_lowercase();
        rel.split_whitespace().any(|word| word == "license")
    };
    let labeled = links(tree, tree.root())
        .filter(|&(link, _)| is_labeled(link))
        .find_map(|(link, _)| parse_license(tree, link, false));
    if let Some(license) = labeled {
        return license;
    }
    let is_footer: Rule = |tree, id| match tree.tag(id) {
        Tag::Footer => true,
        Tag::Div => ["class", "id"]
            .iter()
            .any(|name| attr(tree, id, name).contains("footer")),
        _ => false,
    };
    let mut outer = None;
    for footer in select(tree, tree.root(), is_footer) {
        // its links have been probed along with those around it
        if outer.is_some_and(|outer| tree.ancestors(footer).any(|id| id == outer)) {
            continue;
        }
        outer = Some(footer);
        let found = links(tree, footer).find_map(|(link, _)| parse_license(tree, link, true));
        if let Some(license) = found {
            return license;
        }
    }
    String::new()
}

// ---------------------------------------------------------------------------
// Cleaning
// ---------------------------------------------------------------------------

/// Cleans the items and drops those that differ only in case from others.
fn clean_list(items: &mut Vec<String>) {
    let mut seen = HashSet::new();
    *items = items
        .iter()
        .map(|item| clean(item))
        .filter(|item| !item.is_empty() && seen.insert(item.to_lowercase()))
        .collect();
}

fn clean_fields(metadata: &mut Metadata) {
    for field in [
        &mut metadata.title,
        &mut metadata.author,
        &mut metadata.description,
        &mut metadata.sitename,
        &mut metadata.license,
        &mut metadata.page_type,
    ] {
        *field = clean(field);
    }
    for field in [&mut metadata.url, &mut metadata.image] {
        *field = clean_decoded(field);
    }
    clean_list(&mut metadata.categories);
    clean_list(&mut metadata.tags);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(html: &str) -> Metadata {
        read_metadata(&Tree::parse(html), &Options::default())
    }

    #[test]
    fn language_codes() {
        for (value, expected) in [
            ("en-US", Some("en")),
            ("fr_FR", Some("fr")),
            ("utf-8, DE", Some("de")),
            ("eng", None),
        ] {
            assert_eq!(language_code(value).as_deref(), expected, "{value}");
        }
    }

    #[test]
    fn relative_canonical_link_takes_the_host_of_meta_urls() {
        let html = "<head><link rel=canonical href='/a//b/'>\
                    <meta property='og:image' content='https://a.org/i.png'></head>";
        assert_eq!(read(html).url, "https://a.org/a/b/");
    }

    #[test]
    fn images_become_absolute_unless_they_name_a_host() {
        let page = |image: &str| {
            let html = format!(
                "<head><link rel=canonical href='https://a.org/b/c'>\
                 <meta property='og:image' content='{image}'></head>"
            );
            read(&html).image
        };
        assert_eq!(page("../i.png"), "https://a.org/i.png");
        assert_eq!(page("cdn.org/i.png"), "cdn.org/i.png");
    }

    #[test]
    fn repeated_tags_are_dropped_regardless_of_case() {
        let html = "<head><meta name=keywords content='Rust, rust, web'></head>";
        assert_eq!(read(html).tags, ["Rust", "web"]);
    }

    #[test]
    fn sitename_falls_back_to_title_and_url() {
        let html = "<head><title>Article - example.org</title></head>";
        assert_eq!(read(html).sitename, "example.org");
        let html = "<head><link rel=canonical href='https://www.b.org/x'></head>";
        assert_eq!(read(html).sitename, "b.org");
    }

    #[test]
    fn license_in_the_footer_has_to_be_creative_commons() {
        let footer = |link: &str| read(&format!("<footer><div class=footer>{link}</div></footer>"));
        let link = "<a href='https://creativecommons.org/licenses/by-sa/4.0/'>x</a>";
        assert_eq!(footer(link).license, "CC BY-SA 4.0");
        assert_eq!(
            footer("<a href='/terms'>CC BY 3.0 x</a>").license,
            "CC BY 3.0"
        );
        assert_eq!(footer("<a href='/terms'>Terms</a>").license, "");
    }
}
