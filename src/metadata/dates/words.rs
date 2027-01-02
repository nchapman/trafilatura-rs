//! Parses dates with words of many languages, for which Python uses the
//! dateparser package. This covers complete dates only: every word has to be
//! known, and there have to be a day, a month and a year.

use std::collections::HashMap;
use std::sync::LazyLock;

use chrono::NaiveDate;

use super::parse::full_year;
use crate::xpaths::regex;

static TABLE: &str = include_str!("../data/date_words.txt");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Word {
    Month(u32),
    /// Weekday or filler word.
    Other {
        /// Whether numeric dates start with the month in the language.
        month_first: bool,
    },
}

static WORDS: LazyLock<HashMap<&str, Word>> = LazyLock::new(|| {
    let mut words = HashMap::with_capacity(4096);
    for line in TABLE.lines().filter(|line| !line.starts_with('#')) {
        let mut parts = line.split(' ');
        let kind = parts.next().unwrap_or_default();
        let word = match kind.parse() {
            Ok(month) => Word::Month(month),
            Err(_) => Word::Other {
                month_first: kind.ends_with('!'),
            },
        };
        words.extend(parts.map(|part| (part, word)));
    }
    words
});

/// Lowercase form used in the tables. The Turkish dotless i becomes an i.
pub(super) fn fold(word: &str) -> String {
    word.replace(['ı', 'İ'], "i").to_lowercase()
}

/// Month by its folded name in one of the languages that have priority.
pub(super) fn month_number(name: &str) -> Option<u32> {
    Some(match name {
        "jan" | "januar" | "jänner" | "january" | "januari" | "janvier" | "ocak" | "oca" => 1,
        "feb" | "februar" | "feber" | "february" | "februari" | "février" | "şubat" | "şub" => 2,
        "mar" | "mär" | "märz" | "march" | "maret" | "mart" | "mars" => 3,
        "apr" | "april" | "avril" | "nisan" | "nis" => 4,
        "may" | "mai" | "mei" | "mayis" => 5,
        "jun" | "juni" | "june" | "juin" | "haziran" | "haz" => 6,
        "jul" | "juli" | "july" | "juillet" | "temmuz" | "tem" => 7,
        "aug" | "august" | "agustus" | "ağustos" | "ağu" | "aout" => 8,
        "sep" | "september" | "septembre" | "eylül" | "eyl" => 9,
        "oct" | "oktober" | "october" | "octobre" | "okt" | "ekim" | "eki" => 10,
        "nov" | "november" | "kasim" | "kas" | "novembre" => 11,
        "dec" | "dez" | "dezember" | "december" | "desember" | "décembre" | "aralik" | "ara" => 12,
        _ => return None,
    })
}

/// Words around times, in any language, and East Asian date units.
fn is_unit(word: &str) -> bool {
    matches!(
        word,
        "t" | "z"
            | "am"
            | "pm"
            | "utc"
            | "gmt"
            | "cet"
            | "cest"
            | "est"
            | "edt"
            | "cst"
            | "cdt"
            | "mst"
            | "mdt"
            | "pst"
            | "pdt"
            | "bst"
            | "ist"
            | "msk"
            | "年"
            | "月"
            | "日"
            | "년"
            | "월"
            | "일"
    )
}

/// Number with its count of digits.
type Number = (u32, usize);

/// Year and the other numbers if they are in a usual order.
fn split_year(numbers: &[Number]) -> Option<(i32, Vec<u32>)> {
    let is_year = |&(_, digits): &Number| digits == 4;
    let position = match numbers.iter().filter(|number| is_year(number)).count() {
        0 => numbers.len().checked_sub(1)?,
        1 => numbers.iter().position(is_year)?,
        _ => return None,
    };
    let rest = numbers.iter().enumerate().filter(|&(i, _)| i != position);
    let rest = rest.map(|(_, &(number, _))| number).collect();
    Some((full_year(numbers[position].0 as i32), rest))
}

/// Parses a complete date in any of the languages.
pub(super) fn parse_words(text: &str) -> Option<NaiveDate> {
    regex!(
        TIME,
        r"\b[0-9]{1,2}(?::| ?h ?)[0-9]{2}(?::[0-9]{2}(?:\.[0-9]+)?)?(?: ?[+-][0-9]{2}:?[0-9]{2}\b)?"
    );
    regex!(TOKEN, r"[0-9]+|\p{L}+");
    let text = TIME.replace(text, " ");
    let (mut numbers, mut month, mut month_first) = (Vec::new(), None, None);
    for token in TOKEN.find_iter(&text) {
        let token = token.as_str();
        if token.as_bytes()[0].is_ascii_digit() {
            if !matches!(token.len(), 1 | 2 | 4) {
                return None;
            }
            numbers.push((token.parse().ok()?, token.len()));
            continue;
        }
        let word = fold(token);
        match WORDS.get(word.as_str()) {
            Some(Word::Month(number)) => {
                if month.replace(*number).is_some() {
                    return None;
                }
            }
            Some(Word::Other { month_first: order }) => {
                month_first.get_or_insert(*order);
            }
            None if is_unit(&word) => {}
            None => return None,
        }
    }
    let (year, rest) = split_year(&numbers)?;
    match (month, &rest[..]) {
        (Some(month), &[day]) => NaiveDate::from_ymd_opt(year, month, day),
        (None, &[first, second]) => {
            let year_in_middle = numbers[1].1 == 4;
            let year_first = numbers[0].1 == 4;
            if year_in_middle {
                return None;
            }
            let (a, b) = if year_first || month_first.unwrap_or(true) {
                (first, second)
            } else {
                (second, first)
            };
            NaiveDate::from_ymd_opt(year, a, b).or_else(|| NaiveDate::from_ymd_opt(year, b, a))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Expected values recorded from dateparser with htmldate's settings.
    #[test]
    fn parses_dates_in_many_languages() {
        for (text, expected) in [
            ("Abril 19, 2022", Some("2022-04-19")),
            ("15 августа 2016, 13:43", Some("2016-08-15")),
            ("Jueves 28 de Abril de 2022 5:03 PM", Some("2022-04-28")),
            ("4. 2. 2022.", Some("2022-04-02")),
            ("26 | 01 | 2022", Some("2022-01-26")),
            ("2022 | 26 | 01", Some("2022-01-26")),
            ("2019, 5 2", Some("2019-05-02")),
            ("07-30-2008", Some("2008-07-30")),
            ("le 3 2 2019", Some("2019-02-03")),
            ("5 May 19", Some("2019-05-05")),
            ("Jan 04 09:34 2021", Some("2021-01-04")),
            ("2 mars 2020 à 10h30", Some("2020-03-02")),
            ("2019年5月3日 10:00", Some("2019-05-03")),
            ("3 May 2019 10:30 CET", Some("2019-05-03")),
            ("foo 22 Abril 2022", None),
            ("3 May 2019 - 4 May 2019", None),
            ("15 avril, 2 et 6 Mai 19", None),
            ("May 2019", None),
            ("5 May", None),
            ("1 2 3 2019", None),
            ("31 April 2019", None),
        ] {
            let date = parse_words(text).map(|date| date.to_string());
            assert_eq!(date.as_deref(), expected, "{text}");
        }
    }
}
