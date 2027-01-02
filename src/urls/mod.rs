//! Link resolution with the semantics of Python's `urllib.parse`, which
//! unlike the `url` crate leaves the spelling of URLs alone.

mod clean;
mod hosts;

pub(crate) use clean::{base_url, domain, is_valid_url, normalize_valid};

use crate::etree::{Tag, TagSet, Tree};

#[derive(Debug, Clone, Default)]
struct Split<'a> {
    scheme: String,
    netloc: &'a str,
    path: &'a str,
    query: &'a str,
    fragment: &'a str,
}

/// `urlsplit`, `None` if malformed. Expects input without tabs or newlines.
fn split(url: &str) -> Option<Split<'_>> {
    let mut parts = Split::default();
    let mut rest = url;
    if let Some((scheme, after)) = url.split_once(':') {
        let valid = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b));
        if valid {
            parts.scheme = scheme.to_ascii_lowercase();
            rest = after;
        }
    }
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        (parts.netloc, rest) = after.split_at(end);
        if parts.netloc.contains('[') != parts.netloc.contains(']') {
            return None;
        }
    }
    (rest, parts.fragment) = rest.split_once('#').unwrap_or((rest, ""));
    (parts.path, parts.query) = rest.split_once('?').unwrap_or((rest, ""));
    Some(parts)
}

fn unsplit(scheme: &str, netloc: &str, path: &str, query: &str, fragment: &str) -> String {
    let mut url = String::new();
    if !scheme.is_empty() {
        url.push_str(scheme);
        url.push(':');
    }
    if !netloc.is_empty() {
        url.push_str("//");
        url.push_str(netloc);
        if !path.is_empty() && !path.starts_with('/') {
            url.push('/');
        }
    }
    url.push_str(path);
    for (separator, part) in [('?', query), ('#', fragment)] {
        if !part.is_empty() {
            url.push(separator);
            url.push_str(part);
        }
    }
    url
}

fn without_breaks(url: &str) -> String {
    url.trim_start_matches(|c: char| c <= ' ')
        .replace(['\t', '\r', '\n'], "")
}

/// `urljoin`, `None` if malformed.
pub(crate) fn join(base: &str, url: &str) -> Option<String> {
    if base.is_empty() {
        return Some(url.to_string());
    }
    if url.is_empty() {
        return Some(base.to_string());
    }
    let (clean_base, clean_url) = (without_breaks(base), without_breaks(url));
    let (base, parts) = (split(&clean_base)?, split(&clean_url)?);
    let same_scheme = parts.scheme.is_empty() || parts.scheme == base.scheme;
    if !same_scheme || !matches!(base.scheme.as_str(), "" | "http" | "https" | "ftp" | "file") {
        return Some(url.to_string());
    }
    let scheme = &base.scheme;
    if !parts.netloc.is_empty() {
        return Some(unsplit(
            scheme,
            parts.netloc,
            parts.path,
            parts.query,
            parts.fragment,
        ));
    }
    if parts.path.is_empty() {
        let query = if parts.query.is_empty() {
            base.query
        } else {
            parts.query
        };
        return Some(unsplit(
            scheme,
            base.netloc,
            base.path,
            query,
            parts.fragment,
        ));
    }
    let path = resolve_path(base.path, parts.path);
    Some(unsplit(
        scheme,
        base.netloc,
        &path,
        parts.query,
        parts.fragment,
    ))
}

fn resolve_path(base: &str, path: &str) -> String {
    let mut segments: Vec<&str> = Vec::new();
    if path.starts_with('/') {
        segments.extend(path.split('/'));
    } else {
        segments.extend(base.split('/'));
        if segments.last().is_some_and(|last| !last.is_empty()) {
            segments.pop();
        }
        segments.extend(path.split('/'));
        let last = segments.len() - 1;
        let mut index = 0;
        segments.retain(|segment| {
            index += 1;
            index == 1 || index > last || !segment.is_empty()
        });
    }
    let mut resolved: Vec<&str> = Vec::new();
    for segment in &segments {
        match *segment {
            ".." => {
                resolved.pop();
            }
            "." => {}
            other => resolved.push(other),
        }
    }
    if matches!(segments.last(), Some(&"." | &"..")) {
        resolved.push("");
    }
    let path = resolved.join("/");
    if path.is_empty() {
        "/".to_string()
    } else {
        path
    }
}

/// Resolves a link like courlan's `fix_relative_urls`, `None` if malformed.
pub(crate) fn fix_relative(base: &str, url: &str) -> Option<String> {
    if url.starts_with('{') {
        return Some(url.to_string());
    }
    let (clean_base, clean_url) = (without_breaks(base), without_breaks(url));
    let (base_parts, parts) = (split(&clean_base)?, split(&clean_url)?);
    if parts.netloc.is_empty() || parts.netloc == base_parts.netloc {
        return join(base, url);
    }
    if !parts.scheme.is_empty() {
        return Some(url.to_string());
    }
    let scheme = if base_parts.scheme.is_empty() {
        "http"
    } else {
        &base_parts.scheme
    };
    Some(unsplit(
        scheme,
        parts.netloc,
        parts.path,
        parts.query,
        parts.fragment,
    ))
}

/// URL that relative links refer to: the first `<base href>` joined with the
/// page URL, else the page URL.
pub(crate) fn document_base(tree: &Tree, url: Option<&str>) -> Option<String> {
    let page_url = || url.map(str::to_string);
    let Some(href) = tree
        .iter(tree.root(), TagSet::of(&[Tag::Base]))
        .find_map(|base| tree.attr(base, "href"))
    else {
        return page_url();
    };
    let base = match url {
        Some(url) => fix_relative(url, href.trim()).unwrap_or_default(),
        None => href.trim().to_string(),
    };
    let is_absolute = split(&base).is_some_and(|parts| {
        matches!(parts.scheme.as_str(), "http" | "https") && !parts.netloc.is_empty()
    });
    if is_absolute {
        Some(base)
    } else {
        page_url()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Expected values recorded from Python 3.12 and courlan.
    #[test]
    fn joins_like_urllib() {
        let base = "https://a.org/b/c/d?q=1";
        for (url, expected) in [
            ("g", "https://a.org/b/c/g"),
            ("../g", "https://a.org/b/g"),
            ("../../../g", "https://a.org/g"),
            ("./", "https://a.org/b/c/"),
            ("..", "https://a.org/b/"),
            ("/g//h", "https://a.org/g//h"),
            ("?x=2", "https://a.org/b/c/d?x=2"),
            ("#f", "https://a.org/b/c/d?q=1#f"),
            ("//b.org/x y", "https://b.org/x y"),
            ("mailto:a@b.org", "mailto:a@b.org"),
            ("", "https://a.org/b/c/d?q=1"),
        ] {
            assert_eq!(join(base, url).as_deref(), Some(expected), "{url}");
        }
        assert_eq!(
            join("https://a.org", "g").as_deref(),
            Some("https://a.org/g")
        );
    }

    #[test]
    fn links_to_other_hosts_stay() {
        let base = "https://a.org/";
        assert_eq!(
            fix_relative(base, "HTTP://B.org/É").as_deref(),
            Some("HTTP://B.org/É")
        );
        assert_eq!(fix_relative(base, "{url}").as_deref(), Some("{url}"));
        assert_eq!(fix_relative(base, "http://[bad/"), None);
    }

    #[test]
    fn base_element_overrides_the_page_url() {
        let tree = Tree::parse("<base href='/sub/'><p>x</p>");
        assert_eq!(
            document_base(&tree, Some("https://a.org/page")).as_deref(),
            Some("https://a.org/sub/")
        );
        assert_eq!(document_base(&tree, None), None);
    }
}
