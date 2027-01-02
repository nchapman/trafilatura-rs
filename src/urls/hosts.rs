//! Registrable domains, following the ICANN section of the Public Suffix List
//! like courlan, so that `a.wordpress.com` belongs to `wordpress.com`.

use std::cmp::Ordering;
use std::net::IpAddr;

use idna::punycode;

/// Rules of several labels in byte order, one per line. `*.` marks wildcards
/// and `!` exceptions. Under any other ending the last label is the suffix.
static SUFFIXES: &str = include_str!("../metadata/data/public_suffixes.txt");

fn is_rule(prefix: &str, suffix: &str) -> bool {
    let target = || prefix.bytes().chain(suffix.bytes());
    let bytes = SUFFIXES.as_bytes();
    let (mut low, mut high) = (0, bytes.len());
    while low < high {
        let middle = (low + high) / 2;
        let start = bytes[low..middle]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(low, |i| low + i + 1);
        let end = bytes[middle..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(bytes.len(), |i| middle + i);
        match bytes[start..end].iter().copied().cmp(target()) {
            Ordering::Equal => return true,
            Ordering::Less => low = end + 1,
            Ordering::Greater => high = start,
        }
    }
    false
}

fn ascii_label(label: &str) -> String {
    if label.is_ascii() {
        return label.to_lowercase();
    }
    let label = label.to_lowercase();
    punycode::encode_str(&label).map_or(label, |encoded| format!("xn--{encoded}"))
}

/// Decodes a punycode label if that is reversible.
fn unicode_label(label: &str) -> String {
    label
        .strip_prefix("xn--")
        .and_then(punycode::decode_to_string)
        .filter(|decoded| !decoded.chars().any(|c| c.is_control() || c.is_whitespace()))
        .filter(|decoded| ascii_label(decoded) == label)
        .unwrap_or_else(|| label.to_string())
}

pub(super) fn unicode_host(host: &str) -> String {
    if !host.contains("xn--") {
        return host.to_string();
    }
    host.split('.')
        .map(unicode_label)
        .collect::<Vec<_>>()
        .join(".")
}

fn is_numeric(label: &str) -> bool {
    match label
        .strip_prefix("0x")
        .or_else(|| label.strip_prefix("0X"))
    {
        Some(hex) => hex.bytes().all(|b| b.is_ascii_hexdigit()),
        None => label.bytes().all(|b| b.is_ascii_digit()),
    }
}

/// Number of labels in the public suffix of a host in ASCII form.
fn suffix_length(host: &str, label_count: usize) -> usize {
    let mut rest = host;
    for remaining in (1..=label_count).rev() {
        if is_rule("!", rest) {
            return remaining - 1;
        }
        if is_rule("", rest) {
            return remaining;
        }
        if remaining < label_count && is_rule("*.", rest) {
            return remaining + 1;
        }
        rest = rest.split_once('.').map_or("", |(_, parent)| parent);
    }
    1
}

/// Registrable domain of a lowercase host name, or the address if it is one.
pub(super) fn registrable_domain(host: &str) -> Option<String> {
    if let Ok(address) = host.parse::<IpAddr>() {
        return Some(address.to_string());
    }
    if host.is_empty() || host.contains(':') || host.contains("..") {
        return None;
    }
    let labels: Vec<&str> = host.trim_matches('.').split('.').collect();
    if labels.len() < 2 || is_numeric(labels[labels.len() - 1]) {
        return None;
    }
    let ascii: Vec<String> = labels.iter().map(|label| ascii_label(label)).collect();
    let suffix = suffix_length(&ascii.join("."), labels.len());
    // a host that is itself a public suffix is its own domain
    let start = labels.len().saturating_sub(suffix + 1);
    Some(labels[start..].join("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Expected values recorded from courlan 1.5.
    #[test]
    fn finds_registrable_domains() {
        for (host, expected) in [
            ("www.example.org", Some("example.org")),
            ("a.b.example.co.uk", Some("example.co.uk")),
            ("co.uk", Some("co.uk")),
            ("blog.wordpress.com", Some("wordpress.com")),
            ("a.b.ck", Some("a.b.ck")),
            ("x.a.b.ck", Some("a.b.ck")),
            ("www.ck", Some("www.ck")),
            ("x.www.ck", Some("www.ck")),
            ("a.b.city.kobe.jp", Some("city.kobe.jp")),
            ("www.müller.de", Some("müller.de")),
            ("127.0.0.1", Some("127.0.0.1")),
            ("localhost", None),
            ("a..org", None),
            ("example.0x1", None),
        ] {
            assert_eq!(registrable_domain(host).as_deref(), expected, "{host}");
        }
    }

    #[test]
    fn decodes_only_reversible_punycode() {
        assert_eq!(unicode_host("www.xn--mller-kva.de"), "www.müller.de");
        assert_eq!(unicode_host("xn--a.de"), "xn--a.de");
        assert_eq!(unicode_host("xn--wca.de"), "xn--wca.de");
    }
}
