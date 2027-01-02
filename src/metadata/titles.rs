//! Page titles, from `metadata.py` in Python trafilatura 2.4.0.

use super::rules::TITLE;
use super::text::excerpt;
use crate::etree::{Id, Tag, TagSet, Tree};
use crate::extraction::baseline::block_text;
use crate::extraction::text::{length, trim_plain, unescape};
use crate::urls;
use crate::xpaths::{regex, select};

regex!(SEPARATOR, r"(?:\s+[–•·—|⁄*⋆~‹«<›»>:-])+\s+");
regex!(AFTER_HEADLINE, r"^\s*(?:[|–—•·~»›«‹-]|\s:)(?:\s+|$)");
regex!(BEFORE_HEADLINE, r"(?:\s[|–—•·~:»›/-]|:)\s*$");

/// Splits a title before its last separators, as in "Article | Site".
fn split_title(title: &str) -> Option<(&str, &str)> {
    let last = SEPARATOR.find_iter(title).last()?;
    (last.end() < title.len()).then(|| (&title[..last.start()], &title[last.end()..]))
}

fn title_element(tree: &Tree) -> Option<String> {
    let head = tree.find(tree.root(), Tag::Head)?;
    Some(trim_plain(&tree.text_content(tree.find(head, Tag::Title)?)))
}

/// Part of the `<title>` that is the host name of the site.
pub(super) fn hostname_in_title(tree: &Tree) -> Option<String> {
    regex!(HOSTNAME, r"^(?:[\w-]+\.)+(?:\p{L}{2,}|xn--[a-z\d-]+)$");
    let title = title_element(tree)?;
    let (first, second) = split_title(&title)?;
    let parts = [first, second];
    let found = parts.into_iter().find(|part| HOSTNAME.is_match(part));
    found.map(String::from)
}

fn title_by_rules(tree: &Tree) -> Option<String> {
    const MAX_LENGTH: usize = 200;
    TITLE.iter().find_map(|&rule| {
        select(tree, tree.root(), rule)
            .map(|id| excerpt(tree, id, MAX_LENGTH, " ", &|_| false))
            .find(|text| (3..MAX_LENGTH).contains(&length(text)))
    })
}

/// Title in the page's text or its `<title>`.
pub(super) fn find_title(tree: &Tree) -> String {
    let headings: Vec<Id> = tree
        .descendants(tree.root(), TagSet::of(&[Tag::H1]))
        .collect();
    let heading_text = || {
        let texts = headings.iter().map(|&id| block_text(tree, id));
        texts.into_iter().find(|text| !text.is_empty())
    };
    if headings.len() == 1 {
        if let Some(title) = heading_text() {
            return title;
        }
    }
    if let Some(title) = title_by_rules(tree) {
        return title;
    }
    let title = title_element(tree).unwrap_or_default();
    let parts = split_title(&title).map(|(first, second)| [first, second, &title]);
    let parts = parts.unwrap_or([&title, "", ""]);
    if let Some(part) = parts
        .into_iter()
        .find(|part| !part.is_empty() && !part.contains('.'))
    {
        return part.to_string();
    }
    heading_text()
        .or_else(|| Some(block_text(tree, tree.find(tree.root(), Tag::H2)?)))
        .unwrap_or(title)
}

/// Letters and digits only, for comparing names.
fn squash(text: &str) -> String {
    let lowercase = text.to_lowercase();
    lowercase
        .chars()
        .filter(|&c| c.is_alphanumeric() || c == '_')
        .collect()
}

/// Reads typographic and plain quotes and dashes alike.
fn fold_typography(text: &str) -> String {
    let fold = |c| match c {
        '„' | '“' | '”' | '«' | '»' => Some('"'),
        '‘' | '’' | '‚' => Some('\''),
        '–' | '—' => Some('-'),
        '\u{ad}' => None,
        c => Some(c),
    };
    text.chars().filter_map(fold).collect()
}

/// Headings and `itemprop="headline"` texts of the page, the longest first.
fn headlines(tree: &Tree, sitename: &str) -> Vec<String> {
    const MIN_LENGTH: usize = 10;
    let mut found: Vec<String> = Vec::new();
    for id in tree.iter(tree.root(), TagSet::ALL) {
        if tree.tag(id) == Tag::H1 {
            found.push(block_text(tree, id));
        }
        if let Some(content) = tree.attr(id, "content") {
            if tree.attr(id, "itemprop") == Some("headline") {
                found.push(trim_plain(content));
            }
        }
    }
    let site = squash(sitename);
    // a heading that is the site name is a logo
    found.retain(|text| length(text) >= MIN_LENGTH && squash(text) != site);
    found.sort_by_key(|text| std::cmp::Reverse(length(text)));
    found
}

/// The page's own headline if the title is that and more, such as a site name.
fn title_from_headline(title: &str, tree: &Tree, sitename: &str) -> Option<String> {
    let normalized = trim_plain(&unescape(title));
    let headlines = headlines(tree, sitename);
    if headlines.is_empty() || headlines.contains(&normalized) {
        return None;
    }
    let folded = fold_typography(&normalized);
    headlines.into_iter().find(|headline| {
        let is_followed = normalized
            .strip_prefix(headline.as_str())
            .is_some_and(|rest| AFTER_HEADLINE.is_match(rest));
        let is_preceded = normalized
            .strip_suffix(headline.as_str())
            .is_some_and(|rest| {
                BEFORE_HEADLINE.is_match(rest) && length(rest.trim()) < length(headline)
            });
        is_followed || is_preceded || fold_typography(headline) == folded
    })
}

fn names_site(name: &str, segment: &str, max_extra: usize) -> bool {
    let name = squash(name);
    if name.is_empty() || segment.is_empty() {
        return false;
    }
    let (name_length, segment_length) = (length(&name), length(segment));
    segment == name
        || (name_length > 3
            && ((segment_length > 3 && name.contains(segment))
                || (segment.contains(&name) && segment_length <= name_length + max_extra)))
}

fn strip_site_suffix<'a>(title: &'a str, sitename: &str, hostname: &str) -> &'a str {
    const GENERIC_LABELS: [&str; 9] = [
        "blog", "blogs", "home", "info", "news", "online", "shop", "store", "web",
    ];
    let Some((article, last)) = split_title(title) else {
        return title;
    };
    let last = squash(last);
    let first_label = |host: &str| host.split('.').next().unwrap_or_default().to_string();
    let host = hostname.to_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let domain = urls::domain(&format!("http://{host}")).unwrap_or_default();
    let labels = [
        Some(first_label(host)).filter(|label| !GENERIC_LABELS.contains(&label.as_str())),
        Some(first_label(&domain)),
    ];
    // a site name may have a short extra word, host labels match at any length
    let is_site = names_site(sitename, &last, 4)
        || labels
            .iter()
            .flatten()
            .any(|label| names_site(label, &last, length(&last)));
    if is_site {
        article
    } else {
        title
    }
}

/// Title without the site name and other additions.
pub(super) fn refine_title(title: &str, tree: &Tree, sitename: &str, hostname: &str) -> String {
    title_from_headline(title, tree, sitename)
        .unwrap_or_else(|| strip_site_suffix(title, sitename, hostname).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refine(title: &str, body: &str, sitename: &str, hostname: &str) -> String {
        refine_title(title, &Tree::parse(body), sitename, hostname)
    }

    #[test]
    fn strips_names_of_the_site() {
        for (title, sitename, hostname, expected) in [
            ("Article | Site", "Site", "", "Article"),
            ("Article - Site Blog", "Site", "", "Article"),
            ("Article - Other words", "Site", "", "Article - Other words"),
            ("Article | CNN", "", "edition.cnn.com", "Article"),
            ("Article | News", "", "news.example.org", "Article | News"),
            ("A: B", "B", "", "A: B"),
        ] {
            assert_eq!(refine(title, "", sitename, hostname), expected, "{title}");
        }
    }

    #[test]
    fn prefers_the_headline_of_the_page() {
        let h1 = "<h1>The page headline</h1>";
        for (title, expected) in [
            ("The page headline | Section | Site", "The page headline"),
            ("Kicker: The page headline", "The page headline"),
            ("The page headline goes on", "The page headline goes on"),
        ] {
            assert_eq!(refine(title, h1, "", ""), expected);
        }
        assert_eq!(
            refine("\"Quoted\" – title", "<h1>„Quoted“ - title</h1>", "", ""),
            "„Quoted“ - title"
        );
        assert_eq!(
            refine(
                "Site Name Long - x",
                "<h1>Site Name Long</h1>",
                "Site Name Long",
                ""
            ),
            "Site Name Long - x"
        );
    }
}
