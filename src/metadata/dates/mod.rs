//! Publication date of a page, a port of Python's htmldate 1.11 with the
//! settings trafilatura uses: it looks for the original date, not the last
//! change, and only accepts dates up to today.

mod elements;
mod parse;
mod scan;
mod words;

use chrono::{Datelike, NaiveDate};

use self::elements::{abbr_date, date_elements, meta_date, time_elements, title_date, Page};
use self::parse::{date_in_url, parse_ymd, ISO_DATE};
use super::json_ld;
use crate::etree::{Tag, TagSet, Tree};
use crate::xpaths::{attr, regex};

/// Searches the page for its date. An `extensive` search also goes through
/// the whole text and source.
pub(super) fn find_date(tree: &Tree, url: &str, extensive: bool) -> Option<NaiveDate> {
    let range = Range::until_today();
    let canonical = || {
        tree.iter(tree.root(), TagSet::of(&[Tag::Link]))
            .find(|&link| attr(tree, link, "rel") == "canonical")
            .and_then(|link| tree.attr(link, "href"))
    };
    let url = Some(url).filter(|url| !url.is_empty()).or_else(canonical);
    let declared = url
        .and_then(|url| date_in_url(url, range))
        .or_else(|| meta_date(tree, range, extensive))
        .or_else(|| json_date(tree, range))
        .or_else(|| abbr_date(tree, range, extensive));
    if declared.is_some() {
        return declared;
    }
    let page = Page::new(tree);
    let marked = date_elements(&page, range, extensive)
        .or_else(|| title_date(&page, range, extensive))
        .or_else(|| time_elements(&page, range, extensive));
    if marked.is_some() {
        return marked;
    }
    let source = page.source();
    let written = scan::timestamp(&source, range)
        .or_else(|| image_date(tree, range))
        .or_else(|| scan::labeled_date(&source, range));
    if written.is_some() {
        return written;
    }
    if !extensive {
        return scan::iso_date(&page.text(), range);
    }
    page.free_text_date(range)
        .or_else(|| scan::page_date(&source, range))
}

/// Dates that are plausible for a web page.
#[derive(Debug, Clone, Copy)]
struct Range {
    last: NaiveDate,
}

impl Range {
    const FIRST_YEAR: i32 = 1995;

    fn until_today() -> Range {
        #[cfg(not(target_arch = "wasm32"))]
        let last = chrono::Local::now().date_naive();
        // wasm32-unknown-unknown has no clock: asking for the time panics
        #[cfg(target_arch = "wasm32")]
        let last = NaiveDate::from_ymd_opt(2035, 12, 31).expect("valid date");
        Range { last }
    }

    fn has_year(self, year: i32) -> bool {
        (Range::FIRST_YEAR..=self.last.year()).contains(&year)
    }

    fn check(self, date: NaiveDate) -> Option<NaiveDate> {
        (self.has_year(date.year()) && date <= self.last).then_some(date)
    }
}

/// Date in the first JSON-LD script that has one.
fn json_date(tree: &Tree, range: Range) -> Option<NaiveDate> {
    regex!(PUBLISHED, r#"(?i)"datePublished": ?"("#, ISO_DATE!(), ")");
    json_ld::scripts(tree)
        .filter(|source| source.contains("\"date"))
        .find_map(|source| range.check(parse_ymd(&PUBLISHED.captures(source)?[1])?))
}

fn image_date(tree: &Tree, range: Range) -> Option<NaiveDate> {
    let image = tree
        .descendants(tree.root(), TagSet::of(&[Tag::Meta]))
        .filter(|&meta| attr(tree, meta, "property") == "og:image")
        .find_map(|meta| tree.attr(meta, "content"))?;
    date_in_url(image, range)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(html: &str) -> Option<String> {
        find_date(&Tree::parse(html), "", true).map(|date| date.to_string())
    }

    fn find_fast(html: &str) -> Option<String> {
        find_date(&Tree::parse(html), "", false).map(|date| date.to_string())
    }

    /// Cases from htmldate's `unit_tests.py` with `original_date=True`,
    /// expected values recorded from htmldate 1.11.
    #[test]
    fn finds_dates() {
        for (html, expected) in [
            ("<meta property='dc:created' content='2017-09-01'>", Some("2017-09-01")),
            ("<meta property='og:published_time' content='2017-09-01'>", Some("2017-09-01")),
            ("<meta name='last-modified' content='2017-09-01'>", Some("2017-09-01")),
            ("<meta name='last-modified' content='2018-09-01'><meta name='date' content='2017-09-01'>", Some("2017-09-01")),
            ("<meta itemprop='copyrightYear' content='2017'>", Some("2017-01-01")),
            ("<meta http-equiv='date' content='2017-09-01'>", Some("2017-09-01")),
            ("<abbr class='published' title='2016-11-12'>x</abbr>", Some("2016-11-12")),
            ("<abbr data-utime='1438091078'>x</abbr>", Some("2015-07-28")),
            ("<time datetime='2011-09-28' class='entry-date'></time>", Some("2011-09-28")),
            ("<time datetime='2017-09-01'></time><time datetime='2016-09-01'></time>", Some("2016-09-01")),
            ("<time>2011-09-27</time>", Some("2011-09-27")),
            ("<div class='postdate'>12. Mai 2019</div>", Some("2019-05-12")),
            ("<footer>Stand: 7. 8. 2015</footer>", Some("2015-01-01")),
            ("<h1>Report of 2018-04-05</h1>", Some("2018-04-05")),
            ("<p>It could be 2015-04-30 or 2003-11-24.</p>", Some("2015-04-30")),
            ("<p>Published on 12/11/2017 by x</p>", Some("2017-11-12")),
            ("<p>Datum: 10.11.2017</p>", Some("2017-11-10")),
            ("<p>© 2017 Company</p>", Some("2017-01-01")),
            ("<p>&copy; 2005-2017 Company</p>", Some("2017-01-01")),
            ("<p>Number 1234567</p>", None),
            ("<p>nothing</p>", None),
        ] {
            assert_eq!(find(html).as_deref(), expected, "{html}");
        }
    }

    #[test]
    fn url_comes_first() {
        let tree = Tree::parse("<meta name='date' content='2017-09-01'>");
        let date = find_date(&tree, "https://a.org/2016/07/12/x.html", true);
        assert_eq!(date, NaiveDate::from_ymd_opt(2016, 7, 12));
    }

    #[test]
    fn canonical_link_outside_the_head_stands_in_for_the_url() {
        let html = "<p>2017-09-01</p><link rel=canonical href='https://a.org/2016/07/12/x'>";
        assert_eq!(find(html).as_deref(), Some("2016-07-12"));
    }

    #[test]
    fn json_ld_gives_the_publication_date() {
        let html = r#"<script type="application/ld+json">{"dateModified":"2019-02-03",
                      "datePublished": "2018-02-03T10:00:00+01:00"}</script>"#;
        assert_eq!(find(html).as_deref(), Some("2018-02-03"));
    }

    #[test]
    fn dates_in_the_future_are_not_accepted() {
        // not tomorrow, whose year may be taken for a date of its own
        let next_year = Range::until_today().last.year() + 1;
        let html = format!("<meta name='date' content='{next_year}-01-01'>");
        assert_eq!(find(&html), None);
    }

    #[test]
    fn fast_mode_only_takes_iso_dates_from_the_text() {
        assert_eq!(
            find_fast("<p>on 2015-04-30.</p>").as_deref(),
            Some("2015-04-30")
        );
        assert_eq!(find_fast("<p data-x='2015-04-30'>x</p>"), None);
        assert_eq!(find_fast("<p>© 2017 Company</p>"), None);
    }

    #[test]
    fn embedded_content_is_ignored() {
        assert_eq!(find("<svg><title>2015-04-30</title></svg>"), None);
        assert_eq!(find("<div id='wm-ipp'><p>2015-04-30</p></div>"), None);
    }
}
