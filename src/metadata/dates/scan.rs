//! Dates found by searching the source of a page for common patterns.

use std::collections::HashMap;
use std::sync::LazyLock;

use chrono::NaiveDate;
use regex::bytes;

use super::parse::{from_dmy, full_year, parse_long, parse_ymd, DAY, ISO_DATE, MONTH, YEAR};
use super::Range;
use crate::xpaths::regex;

/// Pattern for single bytes, which is enough to find digits.
macro_rules! byte_regex {
    ($name:ident, $($part:expr),+ $(,)?) => {
        static $name: LazyLock<bytes::Regex> = LazyLock::new(|| {
            bytes::Regex::new(concat!("(?-u)", $($part),+)).expect("valid regex")
        });
    };
}

// ---------------------------------------------------------------------------
// Precise patterns
// ---------------------------------------------------------------------------

/// First date with a time of the day.
pub(super) fn timestamp(source: &str, range: Range) -> Option<NaiveDate> {
    regex!(
        TIMESTAMP,
        "(",
        ISO_DATE!(),
        ")[T ][0-9]{2}:[0-9]{2}:[0-9]{2}"
    );
    range.check(parse_ymd(&TIMESTAMP.captures(source)?[1])?)
}

pub(super) fn iso_date(text: &str, range: Range) -> Option<NaiveDate> {
    regex!(DATE, ISO_DATE!());
    range.check(parse_ymd(DATE.find(text)?.as_str())?)
}

/// Date after words such as "published" in English, German or Turkish.
pub(super) fn labeled_date(source: &str, range: Range) -> Option<NaiveDate> {
    /// Bytes around the numbers that can belong to the pattern.
    const WINDOW: usize = 120;
    byte_regex!(NUMBERS, r"[0-9]{1,4}[./][0-9]{1,2}[./][0-9]{2,4}");
    regex!(
        LABELED,
        r#"(?i)(?:date[^0-9"]{0,20}|updated|last-modified|published|posted|on)[ :]{0,9}?"#,
        "([0-9]{1,4})[./]([0-9]{1,2})[./]([0-9]{2,4})|",
        r"(?:Datum|Stand|Veröffentlicht am):? ?([0-9]{1,2})\.([0-9]{1,2})\.([0-9]{2,4})|",
        "(?:güncellen?me|yayı(?:m|n)lan?ma) {0,9}?(?:tarihi)? {0,9}?:? {0,9}?",
        "([0-9]{1,2})[./]([0-9]{1,2})[./]([0-9]{2,4})|",
        "([0-9]{1,2})[./]([0-9]{1,2})[./]([0-9]{2,4}) {0,9}?",
        "(?:['’](?:de|da|te|ta)|tarihinde) {0,9}(?:güncellendi|yayı(?:m|n)landı)",
    );
    let found = NUMBERS.find_iter(source.as_bytes()).find_map(|numbers| {
        let mut start = numbers.start().saturating_sub(WINDOW);
        while !source.is_char_boundary(start) {
            start += 1;
        }
        let mut end = (numbers.end() + WINDOW).min(source.len());
        while !source.is_char_boundary(end) {
            end -= 1;
        }
        LABELED.captures(&source[start..end])
    })?;
    let mut parts = found.iter().skip(1).flatten().map(|part| part.as_str());
    let (first, second, third) = (parts.next()?, parts.next()?, parts.next()?);
    let date = if first.len() == 4 {
        NaiveDate::from_ymd_opt(
            first.parse().ok()?,
            second.parse().ok()?,
            third.parse().ok()?,
        )
    } else {
        from_dmy(
            first.parse().ok()?,
            second.parse().ok()?,
            third.parse().ok()?,
        )
    };
    range.check(date?)
}

// ---------------------------------------------------------------------------
// Frequent patterns
// ---------------------------------------------------------------------------

/// Year, month and day, which may be invalid.
type Parts = (i32, u32, u32);

struct Candidate {
    /// Text that is counted and compared.
    key: Vec<u8>,
    parts: Parts,
    count: usize,
}

/// Distinct candidates with a plausible year, in order of appearance.
struct Candidates {
    range: Range,
    found: Vec<Candidate>,
    positions: HashMap<Vec<u8>, usize>,
}

impl Candidates {
    fn new(range: Range) -> Candidates {
        Candidates {
            range,
            found: Vec::new(),
            positions: HashMap::new(),
        }
    }

    fn add(&mut self, key: &[u8], parts: Parts) {
        if !self.range.has_year(parts.0) {
            return;
        }
        if let Some(&position) = self.positions.get(key) {
            self.found[position].count += 1;
            return;
        }
        self.positions.insert(key.to_vec(), self.found.len());
        self.found.push(Candidate {
            key: key.to_vec(),
            parts,
            count: 1,
        });
    }

    /// Adds a candidate by its date, however that was written.
    fn add_normalized(&mut self, (year, month, day): Parts) {
        let key = format!("{year}-{month:02}-{day:02}");
        self.add(key.as_bytes(), (year, month, day));
    }

    /// The oldest of the ten most frequent candidates, or the next one if it
    /// is from another year and more than half as frequent.
    fn select(mut self) -> Option<Parts> {
        const MAX_CANDIDATES: usize = 1000;
        if self.found.len() > MAX_CANDIDATES {
            return None;
        }
        self.found
            .sort_by_key(|candidate| std::cmp::Reverse(candidate.count));
        self.found.truncate(10);
        self.found.sort_by(|a, b| a.key.cmp(&b.key));
        let first = self.found.first()?;
        let second = self.found.get(1).filter(|second| {
            second.count != first.count
                && second.parts.0 != first.parts.0
                && 2 * second.count > first.count
        });
        Some(second.unwrap_or(first).parts)
    }
}

/// Adds a match, given as its text and the numbers in it.
type AddMatch<'a> = &'a dyn Fn(&mut Candidates, &[u8], &[u32]);

/// Number of up to eight digits.
fn to_number(digits: &[u8]) -> u32 {
    digits
        .iter()
        .fold(0, |number, &digit| number * 10 + u32::from(digit - b'0'))
}

/// Numbers in a match.
fn numbers(text: &[u8]) -> Vec<u32> {
    text.split(|byte| !byte.is_ascii_digit())
        .filter(|digits| !digits.is_empty())
        .map(to_number)
        .collect()
}

fn find_all<'a>(
    pattern: &'a bytes::Regex,
    source: &'a str,
) -> impl Iterator<Item = (&'a [u8], Vec<u32>)> {
    pattern.captures_iter(source.as_bytes()).map(|found| {
        let text = found.get(1).expect("group takes part").as_bytes();
        (text, numbers(text))
    })
}

/// The latest year in a copyright notice, 0 if there is none.
fn copyright_year(source: &str, range: Range) -> i32 {
    /// Characters between the sign and the year.
    const MAX_GAP: usize = 99;
    regex!(SIGN, r"©|&copy;|Copyright|\(c\)");
    regex!(NOTICE, "^(?:", YEAR!(), ")?-?(", YEAR!(), r")\D");
    let mut candidates = Candidates::new(range);
    let mut position = 0;
    while let Some(sign) = SIGN.find_at(source, position) {
        position = sign.end();
        let rest = &source[position..];
        let Some((gap, _)) = rest
            .char_indices()
            .take(MAX_GAP + 1)
            .find(|(_, c)| c.is_ascii_digit())
        else {
            continue;
        };
        if let Some(notice) = NOTICE.captures(&rest[gap..]) {
            let year = notice[1].parse().unwrap_or_default();
            candidates.add(notice[1].as_bytes(), (year, 1, 1));
            position += gap + notice[0].len();
        }
    }
    candidates.select().map_or(0, |(year, ..)| year)
}

/// Searches the source for dates in less and less precise forms.
pub(super) fn page_date(source: &str, range: Range) -> Option<NaiveDate> {
    byte_regex!(IN_URL, r"/([0-9]{4}/[0-9]{2}/[0-9]{2})[01/]");
    byte_regex!(YEAR_FIRST, r"\D([0-9]{4}[/.-][0-9]{2}[/.-][0-9]{2})\D");
    byte_regex!(
        YEAR_LAST,
        r"\D(",
        DAY!(),
        "[/.-]",
        MONTH!(),
        r"[/.-][0-9]{4})\D"
    );
    byte_regex!(
        COMPACT,
        r"(\D19[0-9]{2}[01][0-9][0-3][0-9]\D|\D20[0-9]{2}[01][0-9][0-3][0-9]\D)"
    );
    byte_regex!(
        SHORT_YEAR,
        r"\D(",
        DAY!(),
        "/",
        MONTH!(),
        r"/[0129][0-9]|[0-3][0-9]\.[01][0-9]\.[0129][0-9])\D"
    );
    byte_regex!(YEAR_MONTH, r"\D([12][0-9]{3}[/.-](?:1[0-2]|0[1-9]))\D");
    byte_regex!(MONTH_YEAR, r"\D(", MONTH!(), r"[/.-][12][0-9]{3})\D");
    byte_regex!(SINGLE_YEAR, r"\D(", YEAR!(), r")\D");

    let copyright = copyright_year(source, range);
    let finish = |candidates: Candidates| {
        let (year, month, day) = candidates.select()?;
        let date = NaiveDate::from_ymd_opt(year, month, day)?;
        range.check(date).filter(|_| year >= copyright)
    };
    let collect = |pattern: &bytes::Regex, add: AddMatch| {
        let mut candidates = Candidates::new(range);
        for (text, numbers) in find_all(pattern, source) {
            add(&mut candidates, text, &numbers);
        }
        finish(candidates)
    };
    let ymd = |candidates: &mut Candidates, text: &[u8], n: &[u32]| {
        candidates.add(text, (n[0] as i32, n[1], n[2]));
    };
    let dmy = |candidates: &mut Candidates, _: &[u8], n: &[u32]| {
        candidates.add_normalized((full_year(n[2] as i32), n[1], n[0]));
    };
    let compact = |candidates: &mut Candidates, text: &[u8], n: &[u32]| {
        candidates.add(text, ((n[0] / 10_000) as i32, n[0] / 100 % 100, n[0] % 100));
    };
    let year_month = |candidates: &mut Candidates, text: &[u8], n: &[u32]| {
        candidates.add(text, (n[0] as i32, n[1], 1));
    };
    let month_year = |candidates: &mut Candidates, _: &[u8], n: &[u32]| {
        candidates.add_normalized((n[1] as i32, n[0], 1));
    };
    collect(&IN_URL, &ymd)
        .or_else(|| collect(&YEAR_FIRST, &ymd))
        .or_else(|| collect(&YEAR_LAST, &dmy))
        .or_else(|| collect(&COMPACT, &compact))
        .or_else(|| collect(&SHORT_YEAR, &dmy))
        .or_else(|| collect(&YEAR_MONTH, &year_month))
        .or_else(|| collect(&MONTH_YEAR, &month_year))
        .or_else(|| {
            use chrono::Datelike;
            parse_long(source, range).filter(|date| date.year() >= copyright)
        })
        .or_else(|| NaiveDate::from_ymd_opt(copyright, 1, 1).filter(|_| copyright != 0))
        .or_else(|| {
            let mut candidates = Candidates::new(range);
            for found in SINGLE_YEAR.captures_iter(source.as_bytes()) {
                let before = &source.as_bytes()[..found.get(0).expect("whole match").start()];
                // years in the names of web standards
                if !before.ends_with(b"w3.org") {
                    let year = to_number(&found[1]) as i32;
                    candidates.add(&found[1], (year, 1, 1));
                }
            }
            finish(candidates)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(source: &str) -> Option<String> {
        page_date(source, Range::until_today()).map(|date| date.to_string())
    }

    /// Cases from htmldate's `unit_tests.py`.
    #[test]
    fn finds_dates_in_the_source() {
        for (source, expected) in [
            ("<p>The date is 5/2010</p>", Some("2010-05-01")),
            ("<p>The date is 5.5.2010</p>", Some("2010-05-05")),
            ("<p>The date is 11/10/99</p>", Some("1999-10-11")),
            ("<p>The date is 3/3/11</p>", Some("2011-03-03")),
            ("<p>The date is 06.12.06</p>", Some("2006-12-06")),
            (
                "<p>The timestamp is 20140915D15:23H</p>",
                Some("2014-09-15"),
            ),
            (
                "<p>It could be 2015-04-30 or 2003-11-24.</p>",
                Some("2003-11-24"),
            ),
            (
                "<p>It could be 03/03/2077 or 03/03/2013.</p>",
                Some("2013-03-03"),
            ),
            ("<p>It could not be 03/03/2077 or 03/03/1988.</p>", None),
            ("<p>© The Web Association 2013.</p>", Some("2013-01-01")),
            ("<p>Next © Copyright 2018</p>", Some("2018-01-01")),
            ("<p> © Company 2014-2019 </p>", Some("2019-01-01")),
            ("<link href='http://www.w3.org/1999/xhtml'>", None),
            ("<p>on May 3, 2019 and 2019</p>", Some("2019-05-03")),
            ("<p>in 2016 x</p>", Some("2016-01-01")),
        ] {
            assert_eq!(scan(source).as_deref(), expected, "{source}");
        }
    }

    #[test]
    fn next_candidate_wins_if_nearly_as_frequent() {
        let select = |counts: &[(&str, usize)]| {
            let mut candidates = Candidates::new(Range::until_today());
            for (date, count) in counts {
                let n = numbers(date.as_bytes());
                for _ in 0..*count {
                    candidates.add(date.as_bytes(), (n[0] as i32, n[1], n[2]));
                }
            }
            candidates.select()
        };
        let (old, new) = ("2016-12-23", "2017-08-11");
        assert_eq!(select(&[(old, 4), (new, 3)]), Some((2017, 8, 11)));
        assert_eq!(select(&[(old, 4), (new, 2)]), Some((2016, 12, 23)));
        assert_eq!(select(&[(old, 4), (new, 4)]), Some((2016, 12, 23)));
        assert_eq!(select(&[(old, 4), ("2016-12-24", 3)]), Some((2016, 12, 23)));
    }
}
