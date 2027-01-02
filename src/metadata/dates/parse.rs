//! Parses dates in short texts.

use chrono::NaiveDate;
use regex::Captures;

use super::words::{fold, month_number, parse_words};
use super::Range;
use crate::extraction::text::trim_plain;
use crate::xpaths::regex;

macro_rules! YEAR {
    () => {
        "(?:199[0-9]|20[0-3][0-9])"
    };
}
macro_rules! MONTH {
    () => {
        "[0-1]?[0-9]"
    };
}
macro_rules! DAY {
    () => {
        "[0-3]?[0-9]"
    };
}
macro_rules! ISO_DATE {
    () => {
        concat!("(?:199[0-9]|20[0-3][0-9])", "-[0-1]?[0-9]-[0-3]?[0-9]")
    };
}
pub(super) use {DAY, ISO_DATE, MONTH, YEAR};

/// Texts are cut at this number of characters.
pub(super) const MAX_LENGTH: usize = 52;

pub(super) fn full_year(year: i32) -> i32 {
    match year {
        90..=99 => year + 1900,
        0..=89 => year + 2000,
        _ => year,
    }
}

/// Date of the three numbers in "2016-11-1" or "2016/11/01".
pub(super) fn parse_ymd(text: &str) -> Option<NaiveDate> {
    let mut parts = text.split(['-', '/', '.']);
    let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
    NaiveDate::from_ymd_opt(year.parse().ok()?, month.parse().ok()?, day.parse().ok()?)
}

/// Builds a date, swapping day and month if only that is valid.
pub(super) fn from_dmy(day: u32, month: u32, year: i32) -> Option<NaiveDate> {
    let (day, month) = if month > 12 && day <= 12 {
        (month, day)
    } else {
        (day, month)
    };
    NaiveDate::from_ymd_opt(full_year(year), month, day)
}

pub(super) fn date_in_url(url: &str, range: Range) -> Option<NaiveDate> {
    regex!(
        URL_DATE,
        r"\D(",
        YEAR!(),
        ")[/_-](",
        MONTH!(),
        ")[/_-](",
        DAY!(),
        r")(?:\D|$)"
    );
    let date = URL_DATE.captures(url)?;
    let number = |i: usize| date[i].parse().ok();
    range.check(NaiveDate::from_ymd_opt(
        date[1].parse().ok()?,
        number(2)?,
        number(3)?,
    )?)
}

fn number<T: std::str::FromStr>(found: &Captures, name: &str) -> Option<T> {
    found.name(name)?.as_str().parse().ok()
}

/// Date with the name of a month in English, French, German, Indonesian or
/// Turkish, as in "3rd of May 2019" and "May 3, 2019".
pub(super) fn parse_long(text: &str, range: Range) -> Option<NaiveDate> {
    /// Bytes before the year that can belong to the date.
    const WINDOW: usize = 80;
    regex!(YEAR_START, " ", YEAR!());
    regex!(
        LONG,
        r"(?i)(?:(?P<word>\p{L}{3,})\s(?P<day>",
        DAY!(),
        ")(?:st|nd|rd|th)?,?|",
        "(?P<day2>",
        DAY!(),
        r")(?:st|nd|rd|th|\.)? (?:of )?(?P<word2>\p{L}{3,})[,.]?)$",
    );
    YEAR_START.find_iter(text).find_map(|year| {
        let mut start = year.start().saturating_sub(WINDOW);
        while !text.is_char_boundary(start) {
            start += 1;
        }
        let found = LONG.captures(&text[start..year.start()])?;
        let (month, day) = match found.name("word") {
            // the month may be glued to other words
            Some(word) => {
                let word = fold(word.as_str());
                let month = word
                    .char_indices()
                    .find_map(|(i, _)| month_number(&word[i..]));
                (month?, number(&found, "day")?)
            }
            None => (
                month_number(&fold(&found["word2"]))?,
                number(&found, "day2")?,
            ),
        };
        let year = year.as_str().trim_start().parse().ok()?;
        NaiveDate::from_ymd_opt(year, month, day).and_then(|date| range.check(date))
    })
}

fn is_discarded(text: &str) -> bool {
    regex!(
        DISCARDED,
        r"^\d{2}:\d{2}(?: |:|$)|^\D*\d{4}\D*$|",
        r"[$€¥Ұ£¢₽₱฿#₹]|[A-Z]{3}[^A-Z]|",
        r"(?:^|\D)(?:\+\d{2}|\d{3}|\d{5})\D|",
        r"ftps?|https?|sftp|\.(?:com|net|org|info|gov|edu|de|fr|io)\b|",
        r"IBAN|[A-Z]{2}[0-9]{2}|®",
    );
    DISCARDED.is_match(text)
}

fn parse_compact(digits: &str) -> Option<NaiveDate> {
    let number = |range: std::ops::Range<usize>| digits.get(range)?.parse().ok();
    NaiveDate::from_ymd_opt(
        digits.get(0..4)?.parse().ok()?,
        number(4..6)?,
        number(6..8)?,
    )
}

fn starts_with_digits(text: &str, range: std::ops::Range<usize>) -> bool {
    text.as_bytes()
        .get(range)
        .is_some_and(|bytes| bytes.iter().all(u8::is_ascii_digit))
}

/// Parses a text that may be a date. In `extensive` mode this includes the
/// names of months and days in about 200 languages.
pub(super) fn parse_date(text: &str, range: Range, extensive: bool) -> Option<NaiveDate> {
    regex!(COMPACT, r"\b([0-9]{8})\b");
    regex!(
        NUMERIC,
        r"(?:\D|^)(?:(?P<year>",
        YEAR!(),
        r")[-/.](?P<month>",
        MONTH!(),
        r")[-/.](?P<day>",
        DAY!(),
        r")|(?P<day2>",
        DAY!(),
        r")[-/.](?P<month2>",
        MONTH!(),
        r")[-/.](?P<year2>[0-9]{2,4}))(?:\D|$)",
    );
    regex!(
        YEAR_MONTH,
        r"(?:\D|^)(?:(?P<year>",
        YEAR!(),
        ")[-/.](?P<month>",
        MONTH!(),
        ")|(?P<month2>",
        MONTH!(),
        ")[-/.](?P<year2>",
        YEAR!(),
        r"))(?:\D|$)",
    );
    let digits = text.bytes().filter(u8::is_ascii_digit).count();
    if digits < 4 {
        return None;
    }
    let text = trim_plain(text);
    let text = match text.char_indices().nth(MAX_LENGTH) {
        Some((end, _)) => &text[..end],
        None => &text,
    };
    let digits = text.bytes().filter(u8::is_ascii_digit).count();
    if !(4..=18).contains(&digits) || is_discarded(text) {
        return None;
    }

    let check = |date: Option<NaiveDate>| range.check(date?);
    let year_first = || {
        if !starts_with_digits(text, 0..4) {
            None
        } else if starts_with_digits(text, 4..8) {
            parse_compact(text)
        } else {
            parse_words(text)
        }
    };
    let compact = || parse_compact(&COMPACT.captures(text)?[1]);
    let numeric = || {
        let found = NUMERIC.captures(text)?;
        match found.name("year") {
            Some(_) => NaiveDate::from_ymd_opt(
                number(&found, "year")?,
                number(&found, "month")?,
                number(&found, "day")?,
            ),
            None => from_dmy(
                number(&found, "day2")?,
                number(&found, "month2")?,
                number(&found, "year2")?,
            ),
        }
    };
    let year_and_month = || {
        let found = YEAR_MONTH.captures(text)?;
        NaiveDate::from_ymd_opt(
            number(&found, "year").or_else(|| number(&found, "year2"))?,
            number(&found, "month").or_else(|| number(&found, "month2"))?,
            1,
        )
    };
    check(year_first())
        .or_else(|| check(compact()))
        .or_else(|| check(numeric()))
        .or_else(|| check(year_and_month()))
        .or_else(|| parse_long(text, range))
        .or_else(|| check(extensive.then(|| parse_words(text)).flatten()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Option<String> {
        parse_date(text, Range::until_today(), true).map(|date| date.to_string())
    }

    /// Cases from htmldate's `unit_tests.py`.
    #[test]
    fn parses_dates() {
        for (text, expected) in [
            ("2017-09-01", Some("2017-09-01")),
            ("2017-09-01T10:00:00+02:00", Some("2017-09-01")),
            ("201709011234", Some("2017-09-01")),
            ("x 20170901 y", Some("2017-09-01")),
            ("1.9.2017", Some("2017-09-01")),
            ("05/13/19", Some("2019-05-13")),
            ("05/06/2019", Some("2019-06-05")),
            ("2017-02-30", Some("2017-02-01")),
            ("09/2017", Some("2017-09-01")),
            ("Tuesday, March 26th, 2019", Some("2019-03-26")),
            ("3rd of May 2019", Some("2019-05-03")),
            ("SmithMarch 5, 2019", Some("2019-03-05")),
            ("5. märz 2019", Some("2019-03-05")),
            ("27 Eylül 2018", Some("2018-09-27")),
            // three capitals look like a currency
            ("27 EYLÜL 2018", None),
            ("19 avril 2022 9:12", Some("2022-04-19")),
            ("2017", None),
            ("12:00 2017-09-01", None),
            ("$ 2017-09-01", None),
            ("http://a.org/2017-09-01", None),
            ("12345 2017-09-01", None),
            ("1994-12-31", None),
            ("foo 99 bar 2017", None),
        ] {
            assert_eq!(parse(text).as_deref(), expected, "{text}");
        }
    }

    #[test]
    fn urls_need_all_three_parts() {
        let parse = |url| date_in_url(url, Range::until_today()).map(|date| date.to_string());
        assert_eq!(
            parse("https://a.org/2016/07/12/x").as_deref(),
            Some("2016-07-12")
        );
        assert_eq!(
            parse("https://a.org/x-2016_7_12").as_deref(),
            Some("2016-07-12")
        );
        assert_eq!(parse("https://a.org/2016/07/x"), None);
        assert_eq!(parse("https://a.org/2016/13/12/"), None);
    }
}
