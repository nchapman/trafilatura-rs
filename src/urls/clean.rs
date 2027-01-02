//! URL validation and normalization as in Python's courlan.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::bytes::Regex;

use super::hosts::{registrable_domain, unicode_host};
use super::{split, unsplit, without_breaks, Split};

fn is_valid(parts: &Split) -> bool {
    let netloc = parts.netloc;
    let length = netloc.chars().count();
    let has_www = netloc
        .get(..4)
        .is_some_and(|start| start.eq_ignore_ascii_case("www."));
    matches!(parts.scheme.as_str(), "http" | "https")
        && length >= 4
        && !(has_www && length < 8)
        && netloc.contains(['.', ':'])
}

/// Whether this is an absolute web address with a plausible host.
pub(crate) fn is_valid_url(url: &str) -> bool {
    split(&without_breaks(url)).is_some_and(|parts| is_valid(&parts))
}

/// Scheme and host, `get_base_url`.
pub(crate) fn base_url(url: &str) -> Option<String> {
    let url = without_breaks(url);
    let parts = split(&url)?;
    match (parts.scheme.as_str(), parts.netloc) {
        ("", "") => None,
        ("", netloc) => Some(netloc.to_string()),
        (scheme, netloc) => Some(format!("{scheme}://{netloc}")),
    }
}

/// Registrable domain of a URL, `extract_domain`.
pub(crate) fn domain(url: &str) -> Option<String> {
    let url = without_breaks(url);
    let netloc = split(&url)?.netloc;
    let host_and_port = netloc.rsplit('@').next()?;
    let host = match host_and_port.split_once('[') {
        Some((_, bracketed)) => bracketed.split(']').next()?,
        None => host_and_port.split(':').next()?,
    };
    let host = host.strip_suffix('.').unwrap_or(host);
    registrable_domain(&host.to_lowercase())
}

/// Normalized form of a valid URL, `None` for others.
pub(crate) fn normalize_valid(url: &str) -> Option<String> {
    let url = without_breaks(url);
    let parts = split(&url)?;
    if !is_valid(&parts) {
        return None;
    }
    let netloc = normalize_netloc(&parts)?;
    let mut path = normalize_path(parts.path);
    let query = clean_query(parts.query);
    let fragment = normalize_fragment(parts.fragment);
    if !query.is_empty() && path.is_empty() {
        path.push('/');
    } else if path == "/" && query.is_empty() && fragment.is_empty() {
        path.clear();
    }
    Some(unsplit(&parts.scheme, &netloc, &path, &query, &fragment))
}

fn normalize_netloc(parts: &Split) -> Option<String> {
    let (user, host_and_port) = match parts.netloc.rsplit_once('@') {
        Some((user, rest)) => (Some(user), rest.to_lowercase()),
        None => (None, parts.netloc.to_lowercase()),
    };
    let (host, port) = match host_and_port.rsplit_once(':') {
        Some((host, port))
            if (!host.contains(':') || host.ends_with(']'))
                && port.bytes().all(|b| b.is_ascii_digit()) =>
        {
            (host, port)
        }
        _ => (host_and_port.as_str(), ""),
    };
    let mut netloc = String::new();
    if let Some(user) = user.filter(|user| !user.is_empty()) {
        netloc.push_str(user);
        netloc.push('@');
    }
    let host = match host.strip_suffix('.') {
        Some(stripped) if !stripped.ends_with('.') => stripped,
        _ => host,
    };
    netloc.push_str(&unicode_host(host));
    let port = match port.trim_start_matches('0') {
        "" if !port.is_empty() => "0",
        port => port,
    };
    let is_default = matches!(
        (parts.scheme.as_str(), port),
        ("http", "80") | ("https", "443")
    );
    if !port.is_empty() && !is_default {
        netloc.push(':');
        netloc.push_str(port);
    }
    Some(netloc)
}

/// Percent-encodes everything but letters, digits, `_.-~` and the `safe` bytes.
fn quote(bytes: &[u8], safe: &[u8], out: &mut String) {
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || b"_.-~".contains(&byte) || safe.contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
}

fn normalize_part(part: &str) -> String {
    let mut out = String::with_capacity(part.len());
    quote(part.as_bytes(), b"/%!=:,-", &mut out);
    out
}

fn normalize_path(path: &str) -> String {
    let mut collapsed = String::with_capacity(path.len());
    for c in path.chars() {
        if c != '/' || !collapsed.ends_with('/') {
            collapsed.push(c);
        }
    }
    let mut rest = collapsed.as_str();
    while let Some(after) = rest
        .strip_prefix("/..")
        .filter(|after| after.is_empty() || after.starts_with('/'))
    {
        rest = after;
    }
    normalize_part(rest)
}

fn is_tracker(name: &[u8]) -> bool {
    static TRACKERS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?:dc|fbc|gc|twc|yc|ysc)lid|",
            r"^(?:click|gbra|msclk|igsh|partner|wbra)id|",
            r"^(?:ads?|mc|ga|gs|itm|mkt|ml|mtm|oly|pk|utm|vero)_|",
            r"(?:\b|_)(?:aff|affi|affiliate|campaign|cl?id|eid|ga|gl|",
            r"kwd|keyword|medium|ref|referr?er|session|source|uid|xtor)",
        ))
        .expect("valid regex")
    });
    TRACKERS.is_match(&name.to_ascii_lowercase())
}

fn decode_query_part(part: &str) -> Vec<u8> {
    let bytes = part.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |index: usize| bytes.get(index).and_then(|&b| (b as char).to_digit(16));
        match (bytes[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                i += 2;
            }
            (b'+', ..) => out.push(b' '),
            (byte, ..) => out.push(byte),
        }
        i += 1;
    }
    out
}

/// Sorts the parameters, leaving out trackers and those with an empty value.
fn clean_query(query: &str) -> String {
    let mut params: BTreeMap<Vec<u8>, Vec<Vec<u8>>> = BTreeMap::new();
    for segment in query.split('&').filter(|segment| !segment.is_empty()) {
        let (name, value) = match segment.split_once('=') {
            Some((_, "")) => continue,
            Some((name, value)) => (name, value),
            None => (segment, ""),
        };
        params
            .entry(decode_query_part(name))
            .or_default()
            .push(decode_query_part(value));
    }
    let mut out = String::with_capacity(query.len());
    let encode = |bytes: &[u8], out: &mut String| {
        for (i, word) in bytes.split(|&b| b == b' ').enumerate() {
            if i > 0 {
                out.push('+');
            }
            quote(word, b"", out);
        }
    };
    for (name, values) in params.iter().filter(|(name, _)| !is_tracker(name)) {
        for value in values {
            if !out.is_empty() {
                out.push('&');
            }
            encode(name, &mut out);
            if !value.is_empty() {
                out.push('=');
                encode(value, &mut out);
            }
        }
    }
    out
}

fn normalize_fragment(fragment: &str) -> String {
    if !fragment.contains('=') {
        normalize_part(fragment)
    } else if fragment.contains('&') {
        normalize_part(&clean_query(fragment))
    } else if is_tracker(fragment.as_bytes()) {
        String::new()
    } else {
        normalize_part(fragment)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Expected values recorded from courlan 1.5.
    #[test]
    fn normalizes_urls() {
        for (url, expected) in [
            ("https://Example.org/", Some("https://example.org")),
            ("HTTP://a.org:80/b//c/", Some("http://a.org/b/c/")),
            ("https://a.org:0443/../../x y", Some("https://a.org/x%20y")),
            (
                "https://a.org?b=2&a=1&utm_source=x&c=",
                Some("https://a.org/?a=1&b=2"),
            ),
            (
                "https://a.org/é?q=ü+x&bare",
                Some("https://a.org/%C3%A9?bare&q=%C3%BC+x"),
            ),
            ("https://a.org/#top", Some("https://a.org/#top")),
            ("https://a.org/p#utm_source=x", Some("https://a.org/p")),
            ("https://u:p@A.org./p", Some("https://u:p@a.org/p")),
            (
                "https://web.archive.org/web/1/http://b.org/",
                Some("https://web.archive.org/web/1/http:/b.org/"),
            ),
            ("https://xn--mller-kva.de/a", Some("https://müller.de/a")),
            ("ftp://a.org/", None),
            ("https://localhost/", None),
            ("/relative", None),
        ] {
            assert_eq!(normalize_valid(url).as_deref(), expected, "{url}");
        }
    }

    #[test]
    fn domain_of_a_url() {
        for (url, expected) in [
            (
                "https://user@www.Example.co.uk:8080/x",
                Some("example.co.uk"),
            ),
            ("http://[::1]:80/", Some("::1")),
            ("https://example.org./", Some("example.org")),
            ("mailto:a@b.org", None),
        ] {
            assert_eq!(domain(url).as_deref(), expected, "{url}");
        }
    }
}
