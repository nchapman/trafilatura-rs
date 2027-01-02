//! Metadata in JSON-LD, from `json_metadata.py` in Python trafilatura 2.4.0.

use std::collections::HashMap;

use regex::{Captures, Regex};
use serde_json::{Map, Value};

use super::authors::{decode_escapes, normalize_authors};
use super::language_code;
use super::text::strip_markup;
use crate::etree::{Tag, TagSet, Tree};
use crate::extraction::baseline::{as_list, parse_json};
use crate::extraction::text::{length, trim_plain, unescape};
use crate::result::Metadata;
use crate::xpaths::regex;

type Object = Map<String, Value>;

const ARTICLE_TYPES: [&str; 18] = [
    "advertisercontentarticle",
    "analysisnewsarticle",
    "article",
    "askpublicnewsarticle",
    "backgroundnewsarticle",
    "blogposting",
    "discussionforumposting",
    "liveblogposting",
    "medicalscholarlyarticle",
    "newsarticle",
    "opinionnewsarticle",
    "report",
    "reportagenewsarticle",
    "reviewnewsarticle",
    "satiricalarticle",
    "scholarlyarticle",
    "socialmediaposting",
    "techarticle",
];

/// Types that describe a page, besides the articles.
const PAGE_TYPES: [&str; 15] = [
    "aboutpage",
    "blog",
    "checkoutpage",
    "collectionpage",
    "contactpage",
    "faqpage",
    "itempage",
    "jobposting",
    "medicalwebpage",
    "profilepage",
    "qapage",
    "realestatelisting",
    "searchresultspage",
    "webpage",
    "website",
];

const PUBLISHER_TYPES: [&str; 8] = [
    "educationalorganization",
    "governmentorganization",
    "newsmediaorganization",
    "ngo",
    "organization",
    "researchorganization",
    "webpage",
    "website",
];

fn is_article(kind: &str) -> bool {
    ARTICLE_TYPES.contains(&kind)
}

fn is_page(kind: &str) -> bool {
    is_article(kind) || PAGE_TYPES.contains(&kind)
}

fn is_known(kind: &str) -> bool {
    is_page(kind) || PUBLISHER_TYPES.contains(&kind) || kind == "person"
}

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

/// Clean text of a string value: escaped angle brackets stay as text.
fn text(value: &Value) -> Option<String> {
    let text = value.as_str()?;
    Some(trim_plain(&unescape(&strip_markup(text))))
}

fn text_at(item: &Object, key: &str) -> Option<String> {
    item.get(key).and_then(text).filter(|text| !text.is_empty())
}

fn texts(value: Option<&Value>) -> impl Iterator<Item = String> + '_ {
    as_list(value)
        .iter()
        .filter_map(text)
        .filter(|text| !text.is_empty())
}

fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(item) => !item.is_empty(),
    }
}

/// Lowercase types of an item.
fn types(item: &Object) -> impl Iterator<Item = String> + '_ {
    texts(item.get("@type")).map(|kind| kind.to_lowercase())
}

/// Cleans JSON source, or a part of it, that cannot be parsed.
fn clean_source(source: &str) -> String {
    if !source.contains('\\') {
        return trim_plain(&strip_markup(source));
    }
    let source = source
        .replace("\\n", "")
        .replace("\\r", "")
        .replace("\\t", "");
    trim_plain(&strip_markup(&unescape(&decode_escapes(&source))))
}

fn minify(source: &str) -> String {
    regex!(SPACE, r#"("(?:\\.|[^"\\])*")|\s"#);
    SPACE
        .replace_all(source, |found: &Captures| {
            found
                .get(1)
                .map_or("", |string| string.as_str())
                .to_string()
        })
        .into_owned()
}

fn without_wrapper(source: &str) -> &str {
    regex!(
        OPENING,
        r"^\s*(?:(?://|/\*)\s*)?(?:<!\[CDATA\[|<!--)(?:\s*\*/)?"
    );
    regex!(CLOSING, r"(?:(?://|/\*)\s*)?(?:\]\]>|--!?>)(?:\s*\*/)?\s*$");
    let source = OPENING.find(source).map_or(source, |m| &source[m.end()..]);
    if source.contains("]>") || source.contains("->") || source.contains("!>") {
        CLOSING
            .find(source)
            .map_or(source, |m| &source[..m.start()])
    } else {
        source
    }
}

// ---------------------------------------------------------------------------
// Items
// ---------------------------------------------------------------------------

fn is_schema_org(context: Option<&Value>) -> bool {
    regex!(SCHEMA_ORG, r"(?i)^https?://(?:www\.)?schema\.org");
    match context {
        Some(Value::String(context)) => SCHEMA_ORG.is_match(context.trim_start()),
        Some(Value::Object(context)) => is_schema_org(context.get("@vocab")),
        Some(Value::Array(contexts)) => contexts.iter().any(|item| is_schema_org(Some(item))),
        _ => false,
    }
}

/// Items of all schema.org objects, of a live blog the updates.
fn collect_items(schema: &Value) -> Vec<&Object> {
    let mut items = Vec::new();
    for parent in as_list(Some(schema)).iter().filter_map(Value::as_object) {
        if !is_schema_org(parent.get("@context")) {
            continue;
        }
        let is_live_blog = || {
            let kind = parent.get("@type").and_then(Value::as_str);
            kind.is_some_and(|kind| kind.to_lowercase().contains("liveblogposting"))
        };
        let children = parent
            .get("@graph")
            .or_else(|| parent.get("liveBlogUpdate").filter(|_| is_live_blog()));
        match children {
            Some(children) => {
                items.extend(as_list(Some(children)).iter().filter_map(Value::as_object));
            }
            None => items.push(parent),
        }
    }
    items
}

/// Image of the first article that has one.
fn find_image(items: &[&Object]) -> Option<String> {
    let id = |item: &Object| item.get("@id").and_then(text);
    let references: HashMap<String, &Object> = items
        .iter()
        .filter_map(|&item| Some((id(item)?, item)))
        .collect();
    let url = |item: &Object| text_at(item, "url").or_else(|| text_at(item, "contentUrl"));
    let image = |value: &Value| match value {
        Value::Object(item) => url(item).or_else(|| url(references.get(&id(item)?)?)),
        value => text(value).filter(|text| !text.is_empty()),
    };
    items
        .iter()
        .filter(|item| types(item).any(|kind| is_article(&kind)))
        .find_map(|item| as_list(item.get("image")).iter().find_map(image))
}

fn is_plausible_sitename(current: &str, candidate: &str, is_webpage: bool) -> bool {
    !candidate.is_empty()
        && (current.is_empty()
            || (!is_webpage && length(current) < length(candidate))
            || (current.starts_with("http") && !candidate.starts_with("http")))
}

fn author_name(author: &Value) -> Option<String> {
    let Value::Object(author) = author else {
        return text(author);
    };
    if author.contains_key("@type") && !types(author).any(|kind| kind == "person") {
        return None;
    }
    match author.get("name") {
        Some(Value::Array(names)) => {
            let names: Vec<String> = names.iter().filter_map(text).collect();
            Some(names.join("; ").trim_matches([';', ' ']).to_string())
        }
        Some(Value::Object(name)) => name.get("name").and_then(text),
        Some(name) => text(name),
        None if author.contains_key("givenName") && author.contains_key("familyName") => {
            let parts = ["givenName", "additionalName", "familyName"];
            let parts: Vec<String> = parts
                .iter()
                .filter_map(|&part| author.get(part).and_then(text))
                .collect();
            Some(parts.join(" "))
        }
        None => None,
    }
}

fn keywords(value: Option<&Value>) -> Vec<String> {
    /// Longer lists are rather the article text.
    const MAX_KEYWORDS: usize = 50;
    let items: Vec<String> = match value.and_then(text) {
        Some(list) => list
            .split(',')
            .map(|item| item.trim().to_string())
            .collect(),
        None => texts(value).collect(),
    };
    let is_url = |item: &str| item.starts_with("http://") || item.starts_with("https://");
    let keywords: Vec<String> = items
        .into_iter()
        .filter(|item| !item.is_empty() && !is_url(item))
        .collect();
    if keywords.len() <= MAX_KEYWORDS {
        keywords
    } else {
        Vec::new()
    }
}

fn read_article(item: &Object, kind: &str, metadata: &mut Metadata) {
    // a string may hold a serialized object
    let parsed = text_at(item, "author").and_then(|author| parse_json(&author));
    for author in as_list(parsed.as_ref().or_else(|| item.get("author"))) {
        if let Some(name) = author_name(author) {
            metadata.author = normalize_authors(&metadata.author, &name);
        }
    }
    if metadata.categories.is_empty() {
        metadata.categories = texts(item.get("articleSection")).collect();
    }
    // the last source of tags, some sites list unrelated ones
    if metadata.tags.is_empty() {
        metadata.tags = keywords(item.get("keywords"));
    }
    if metadata.title.is_empty() {
        let key = if kind == "article" && item.contains_key("name") {
            "name"
        } else {
            "headline"
        };
        metadata.title = texts(item.get(key)).next().unwrap_or_default();
    }
}

fn read_items(items: &[&Object], metadata: &mut Metadata, backup_sitename: Option<&str>) {
    let mut webpage_name: Option<String> = None;
    for &item in items {
        let publisher = item.get("publisher").and_then(Value::as_object);
        if let Some(name) = publisher.and_then(|publisher| text_at(publisher, "name")) {
            if is_plausible_sitename(&metadata.sitename, &name, false) {
                metadata.sitename = name;
            }
        }
        // the language declared in the markup comes first
        if metadata.language.is_empty() {
            let language = item.get("inLanguage").and_then(Value::as_str);
            metadata.language = language.and_then(language_code).unwrap_or_default();
        }
        let Some(kind) = types(item)
            .find(|kind| is_known(kind))
            .or_else(|| types(item).next())
        else {
            continue;
        };
        if is_page(&kind) && metadata.page_type.is_empty() {
            metadata.page_type.clone_from(&kind);
        }
        if PUBLISHER_TYPES.contains(&kind.as_str()) {
            let name = ["name", "legalName", "alternateName"]
                .iter()
                .filter_map(|&key| item.get(key))
                .find(|name| is_truthy(name))
                .and_then(text);
            if kind == "webpage" {
                // usually the page title: last resort only
                webpage_name = webpage_name.or(name);
            } else if let Some(name) = name {
                if is_plausible_sitename(&metadata.sitename, &name, false) {
                    metadata.sitename = name;
                }
            }
        } else if kind == "person" {
            if let Some(name) = text_at(item, "name").filter(|name| !name.starts_with("http")) {
                metadata.author = normalize_authors(&metadata.author, &name);
            }
        } else if is_article(&kind) {
            read_article(item, &kind, metadata);
        }
    }
    if let (None, Some(name)) = (backup_sitename, webpage_name) {
        if is_plausible_sitename(&metadata.sitename, &name, true) {
            metadata.sitename = name;
        }
    }
}

// ---------------------------------------------------------------------------
// Invalid JSON
// ---------------------------------------------------------------------------

fn authors_by_pattern(source: &str, pattern: &Regex) -> String {
    let (mut source, mut authors) = (source.to_string(), String::new());
    loop {
        let Some(found) = pattern.captures(&source) else {
            return authors;
        };
        let name = found.iter().skip(1).flatten().next();
        let Some(name) = name.filter(|name| name.as_str().contains(' ')) else {
            return authors;
        };
        authors = normalize_authors(&authors, name.as_str());
        let range = found.get(0).expect("whole match").range();
        source.replace_range(range, "");
    }
}

/// Values of a pattern whose first group is a string and the second a list.
fn string_or_list(found: &Captures) -> Vec<String> {
    regex!(STRING, r#""([^"\\]+)""#);
    match (found.get(1), found.get(2)) {
        (Some(value), _) => vec![value.as_str().to_string()],
        (_, Some(list)) => STRING
            .captures_iter(list.as_str())
            .map(|value| value[1].to_string())
            .collect(),
        _ => Vec::new(),
    }
}

/// Reads what can be recognized in a source that is not valid JSON.
fn read_invalid(source: &str, metadata: &mut Metadata) {
    regex!(
        OTHER_ITEMS,
        r#",?(?:"\w+":?[:|,\[])?\{?"@type":"(?:[Ii]mageObject|[Oo]rganization|[Ww]eb[Pp]age)","#,
        r"[^}\[]+\}[\]|}]?",
    );
    regex!(
        AUTHOR,
        r#"(?s)"author":[^}\[]+?"name?\\?": ?\\?"([^"\\]+)|"author"[^}\[]+?"names?".+?"([^"]+)"#
    );
    regex!(PERSON, r#"(?s)"[Pp]erson"[^}]+?"names?".+?"([^"]+)"#);
    regex!(TYPE, r#""@type"\s*:\s*(?:"([^"]*)"|\[([^\]]*)\])"#);
    regex!(PUBLISHER, r#""publisher":[^}]+?"name?\\?": ?\\?"([^"\\]+)"#);
    regex!(
        CATEGORY,
        r#""articleSection"\s*:\s*(?:"([^"\\]+)|\[([^\]]*)\])"#
    );
    regex!(NAME, r#""@type":"[Aa]rticle", ?"name": ?"([^"\\]+)"#);
    regex!(HEADLINE, r#""headline": ?"([^"\\]+)"#);

    let without_others = OTHER_ITEMS.replace_all(source, "");
    let author = [&AUTHOR, &PERSON]
        .iter()
        .map(|pattern| authors_by_pattern(&without_others, pattern))
        .find(|author| !author.is_empty());
    if let Some(author) = author {
        metadata.author = author;
    }
    // later types may be nested
    let types = TYPE.captures(source).map(|found| string_or_list(&found));
    if let Some(kind) = types
        .iter()
        .flatten()
        .map(|kind| clean_source(&kind.to_lowercase()))
        .find(|kind| is_page(kind))
    {
        metadata.page_type = kind;
    }
    if let Some(found) = PUBLISHER.captures(source) {
        let name = clean_source(&found[1]);
        if !name.contains(',') && is_plausible_sitename(&metadata.sitename, &name, false) {
            metadata.sitename = name;
        }
    }
    let categories = CATEGORY
        .captures(source)
        .map(|found| string_or_list(&found));
    if let Some(categories) = categories.filter(|categories| !categories.is_empty()) {
        metadata.categories = categories.iter().map(|name| clean_source(name)).collect();
    }
    if metadata.title.is_empty() {
        if let Some(found) = [&NAME, &HEADLINE]
            .iter()
            .find_map(|pattern| pattern.captures(source))
        {
            metadata.title = clean_source(&found[1]);
        }
    }
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// Sources of JSON-LD and of Drupal settings.
pub(super) fn scripts(tree: &Tree) -> impl Iterator<Item = &str> {
    let is_json = |kind: &str| matches!(kind, "application/ld+json" | "application/settings+json");
    tree.iter(tree.root(), TagSet::of(&[Tag::Script]))
        .filter(move |&id| tree.attr(id, "type").is_some_and(is_json))
        .filter_map(|id| tree.text(id).map(|text| &**text))
}

/// Completes the metadata from the page's JSON-LD. `backup_sitename` is a
/// name better than that of a `WebPage`.
pub(super) fn read_json_ld(tree: &Tree, metadata: &mut Metadata, backup_sitename: Option<&str>) {
    for source in scripts(tree) {
        let source = without_wrapper(source);
        let schema = parse_json(source).or_else(|| {
            let minified = minify(source);
            parse_json(&minified).or_else(|| {
                let cleaned = clean_source(&minified);
                let schema = parse_json(&cleaned);
                if schema.is_none() {
                    read_invalid(&cleaned, metadata);
                }
                schema
            })
        });
        let Some(schema) = schema else {
            continue;
        };
        let items = collect_items(&schema);
        if metadata.image.is_empty() {
            metadata.image = find_image(&items).unwrap_or_default();
        }
        read_items(&items, metadata, backup_sitename);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(source: &str) -> Metadata {
        let html = format!("<script type='application/ld+json'>{source}</script>");
        let mut metadata = Metadata::default();
        read_json_ld(&Tree::parse(&html), &mut metadata, None);
        metadata
    }

    fn read_object(fields: &str) -> Metadata {
        read(&format!(r#"{{"@context":"https://schema.org",{fields}}}"#))
    }

    #[test]
    fn reads_an_article() {
        let metadata = read_object(
            r#""@type":"NewsArticle","headline":"A &amp; <b>B</b>","articleSection":["X","Y"],
               "keywords":"k1, k2,https://a.org","publisher":{"name":"The Paper"},
               "image":{"@type":"ImageObject","url":"https://a.org/i.png"},
               "author":[{"@type":"Person","name":"Jane Doe"},{"@type":"Organization","name":"Org"}]"#,
        );
        assert_eq!(metadata.title, "A & B");
        assert_eq!(metadata.author, "Jane Doe");
        assert_eq!(metadata.categories, ["X", "Y"]);
        assert_eq!(metadata.tags, ["k1", "k2"]);
        assert_eq!(metadata.sitename, "The Paper");
        assert_eq!(metadata.image, "https://a.org/i.png");
        assert_eq!(metadata.page_type, "newsarticle");
    }

    #[test]
    fn author_forms() {
        for (author, expected) in [
            (r#""Jane Doe""#, "Jane Doe"),
            (r#"{"givenName":"Jane","familyName":"Doe"}"#, "Jane Doe"),
            (r#"{"name":["Jane Doe","John Roe"]}"#, "Jane Doe; John Roe"),
            (r#"{"name":{"name":"Jane Doe"}}"#, "Jane Doe"),
            (r#""{\"name\":\"Jane Doe\"}""#, "Jane Doe"),
            (r#"{"@type":"Organization","name":"Org"}"#, ""),
        ] {
            let metadata = read_object(&format!(r#""@type":"Article","author":{author}"#));
            assert_eq!(metadata.author, expected, "{author}");
        }
    }

    #[test]
    fn images_follow_references() {
        let metadata = read_object(
            r##""@graph":[{"@type":"Article","image":{"@id":"#i"}},
                {"@type":"ImageObject","@id":"#i","contentUrl":"https://a.org/i.png"}]"##,
        );
        assert_eq!(metadata.image, "https://a.org/i.png");
    }

    #[test]
    fn webpage_name_is_the_last_resort() {
        let metadata = read_object(
            r#""@graph":[{"@type":"WebPage","name":"A long page title"},{"@type":"WebSite","name":"Site"}]"#,
        );
        assert_eq!(metadata.sitename, "Site");
        let metadata = read_object(r#""@type":"WebPage","name":"Title""#);
        assert_eq!(metadata.sitename, "Title");
    }

    #[test]
    fn other_vocabularies_are_ignored() {
        let metadata =
            read(r#"{"@context":"https://example.org","@type":"Article","headline":"T"}"#);
        assert_eq!(metadata.title, "");
    }

    #[test]
    fn wrappers_and_raw_line_breaks_are_accepted() {
        let source =
            "{\"@context\":\"http://schema.org\",\"@type\":\"Article\",\"headline\":\"A\nB\"}";
        for wrapped in [
            format!("//<![CDATA[\n{source}\n//]]>"),
            format!("<!-- {source} -->"),
            format!("/*<![CDATA[*/{source}/*]]>*/"),
        ] {
            assert_eq!(read(&wrapped).title, "A B", "{wrapped}");
        }
    }

    #[test]
    fn invalid_json_is_searched() {
        let metadata = read(
            r#"{"@context":"https://schema.org","@type":"NewsArticle","headline":"Title",,
               "author":{"@type":"Person","name":"Jane Doe"},"articleSection":["X","Y"],
               "publisher":{"@type":"Organization","name":"Paper"}}"#,
        );
        assert_eq!(metadata.title, "Title");
        assert_eq!(metadata.author, "Jane Doe");
        assert_eq!(metadata.categories, ["X", "Y"]);
        assert_eq!(metadata.sitename, "Paper");
        assert_eq!(metadata.page_type, "newsarticle");
    }
}
