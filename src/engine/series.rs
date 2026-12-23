//! What dragging the fill handle continues: 1, 2 goes on 3, 4; Mon goes on
//! Tue; "Week 1" goes on "Week 2". The kinds are Excel's.

use crate::expr::dates;

const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// A pattern `seen` starts, as what comes `n` places after its last (from 1),
/// or None when the cells are to be repeated instead. A number alone is
/// repeated, as in Excel; a date, a day, a month or "Item 7" alone counts on.
/// The pattern ends (None) where its dates or digits do.
pub fn continues(seen: &[&str]) -> Option<Box<dyn Fn(usize) -> Option<String>>> {
    if seen.is_empty() || seen.iter().any(|s| s.trim().is_empty()) {
        return None;
    }
    let seen: Vec<&str> = seen.iter().map(|s| s.trim()).collect();
    numbers(&seen)
        .or_else(|| days(&seen))
        .or_else(|| names(&seen))
        .or_else(|| months_of_years(&seen))
        .or_else(|| quarters(&seen))
        .or_else(|| numbered(&seen))
}

/// The `n`th after `last` by steps of `by`.
fn on(last: i64, by: i64, n: usize) -> Option<i64> {
    by.checked_mul(n as i64)?.checked_add(last)
}

/// The years a date can be read back in.
const YEARS: std::ops::RangeInclusive<i64> = 1900..=9999;

type Next = Option<Box<dyn Fn(usize) -> Option<String>>>;

/// The step between each value and the next, when it's the same throughout;
/// 1 for a value alone.
fn step(values: &[i64]) -> Option<i64> {
    let Some(first) = values.windows(2).map(|w| w[1] - w[0]).next() else {
        return Some(1);
    };
    values
        .windows(2)
        .all(|w| w[1] - w[0] == first)
        .then_some(first)
}

/// `$1,200.50` in parts, so the next one is written the same way.
struct Written {
    value: f64,
    dollars: bool,
    percent: bool,
    commas: bool,
    places: usize,
}

fn written(s: &str) -> Option<Written> {
    crate::expr::parse_number(s)?;
    if s.contains(['e', 'E']) {
        return None;
    }
    let digits: String = s
        .chars()
        .filter(|c| c.is_ascii_digit() || matches!(c, '.' | '-'))
        .collect();
    let whole = digits.trim_start_matches('-');
    // 007 is a code, and past 15 digits a number loses its last ones.
    if (whole.len() > 1 && whole.starts_with('0') && !whole.starts_with("0.")) || whole.len() > 15 {
        return None;
    }
    Some(Written {
        value: digits.parse().ok()?,
        dollars: s.contains('$'),
        percent: s.ends_with('%'),
        commas: s.contains(','),
        places: digits.split_once('.').map_or(0, |(_, f)| f.len()),
    })
}

fn numbers(seen: &[&str]) -> Next {
    let seen: Option<Vec<Written>> = seen.iter().map(|s| written(s)).collect();
    let seen = seen?;
    let [first, .., last] = &seen[..] else {
        return None;
    };
    let alike = |w: &Written| w.dollars == first.dollars && w.percent == first.percent;
    if !seen.iter().all(alike) {
        return None;
    }
    let by = seen[1].value - first.value;
    let near = 1e-9 * (by.abs() + last.value.abs() + 1.0);
    if seen
        .windows(2)
        .any(|w| (w[1].value - w[0].value - by).abs() > near)
    {
        return None;
    }
    let places = seen.iter().map(|w| w.places).max().unwrap_or(0);
    let commas = seen.iter().any(|w| w.commas)
        || (first.dollars && !seen.iter().any(|w| w.value.abs() >= 1000.0));
    let (dollars, percent, last) = (first.dollars, first.percent, last.value);
    Some(Box::new(move |n| {
        let v = last + by * n as f64;
        if v.abs() >= 1e15 {
            return None; // past the digits a number keeps
        }
        let mut text = format!("{:.places$}", v.abs());
        if commas {
            let (whole, rest) = text.split_at(text.find('.').unwrap_or(text.len()));
            text = grouped(whole) + rest;
        }
        // Not -0.00.
        let minus = if v < 0.0 && text.contains(|c: char| c.is_ascii_digit() && c != '0') {
            "-"
        } else {
            ""
        };
        Some(format!(
            "{minus}{}{text}{}",
            if dollars { "$" } else { "" },
            if percent { "%" } else { "" }
        ))
    }))
}

fn grouped(whole: &str) -> String {
    let mut out = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// How a date was written.
#[derive(Clone, Copy, PartialEq)]
enum Style {
    Iso,
    /// `1 Mar 2026`
    DayFirst {
        short: bool,
    },
    /// `March 1, 2026`
    MonthFirst {
        short: bool,
    },
}

impl Style {
    fn of(s: &str) -> Option<Style> {
        let serial = dates::parse(s)?;
        let (_, m, _) = dates::civil(serial);
        let full = dates::MONTHS[m as usize - 1];
        // May is both; the long form reads the same for it only.
        [
            Style::Iso,
            Style::DayFirst { short: true },
            Style::DayFirst { short: false },
            Style::MonthFirst { short: true },
            Style::MonthFirst { short: false },
        ]
        .into_iter()
        .find(|style| {
            style.write(serial) == s && !(full.len() == 3 && style.short() == Some(false))
        })
    }

    fn short(self) -> Option<bool> {
        match self {
            Style::Iso => None,
            Style::DayFirst { short } | Style::MonthFirst { short } => Some(short),
        }
    }

    fn next(self, serial: i64) -> Option<String> {
        YEARS
            .contains(&dates::civil(serial).0)
            .then(|| self.write(serial))
    }

    fn write(self, serial: i64) -> String {
        let (y, m, d) = dates::civil(serial);
        let month = dates::MONTHS[m as usize - 1];
        let month = if self.short() == Some(true) {
            &month[..3]
        } else {
            month
        };
        match self {
            Style::Iso => dates::iso(serial),
            Style::DayFirst { .. } => format!("{d} {month} {y}"),
            Style::MonthFirst { .. } => format!("{month} {d}, {y}"),
        }
    }
}

fn days(seen: &[&str]) -> Next {
    let style = Style::of(seen[0])?;
    let serials: Option<Vec<i64>> = seen.iter().map(|s| dates::parse(s)).collect();
    let serials = serials?;
    let last = *serials.last()?;
    let parts: Vec<(i64, i64, i64)> = serials.iter().map(|s| dates::civil(*s)).collect();
    // Whole months apart on one day of the month, or each a month's last day:
    // the 1st of each month, quarter ends, birthdays.
    let ends = parts
        .iter()
        .all(|(y, m, d)| *d == dates::month_days(*y, *m));
    let day = parts.iter().map(|p| p.2).max()?;
    let same_day = parts
        .iter()
        .all(|(y, m, d)| *d == day.min(dates::month_days(*y, *m)));
    if seen.len() > 1 && (ends || same_day) {
        let months: Vec<i64> = parts.iter().map(|(y, m, _)| y * 12 + m - 1).collect();
        if let Some(by) = step(&months).filter(|by| *by != 0) {
            let from = *months.last()?;
            return Some(Box::new(move |n| {
                let at = on(from, by, n)?;
                let (y, m) = (at.div_euclid(12), at.rem_euclid(12) + 1);
                let long = dates::month_days(y, m);
                style.next(dates::serial(y, m, if ends { long } else { day.min(long) }))
            }));
        }
    }
    let by = step(&serials)?;
    Some(Box::new(move |n| style.next(on(last, by, n)?)))
}

/// `name` in a list of names, whole or cut to three letters, and which.
fn named(list: &[&str], name: &str) -> Option<(i64, bool)> {
    let is = |cut: bool| {
        list.iter()
            .position(|full| {
                let full = if cut { &full[..3] } else { full };
                full.eq_ignore_ascii_case(name)
            })
            .map(|i| (i as i64, cut))
    };
    is(true).or_else(|| is(false))
}

/// `text` in the capitals `like` has: MON, mon, Mon.
fn capitals(text: &str, like: &str) -> String {
    if like.chars().all(|c| !c.is_lowercase()) {
        text.to_uppercase()
    } else if like.chars().all(|c| !c.is_uppercase()) {
        text.to_lowercase()
    } else {
        text.to_string()
    }
}

/// The steps through a list that starts over: Friday, Sunday, Tuesday.
fn round_steps(at: &[i64], len: i64) -> Option<i64> {
    let Some(by) = at.windows(2).map(|w| (w[1] - w[0]).rem_euclid(len)).next() else {
        return Some(1);
    };
    at.windows(2)
        .all(|w| (w[1] - w[0]).rem_euclid(len) == by)
        .then_some(by)
}

/// Days of the week and months, whole or in three letters.
fn names(seen: &[&str]) -> Next {
    for list in [&WEEKDAYS[..], &dates::MONTHS[..]] {
        let found: Option<Vec<(i64, bool)>> = seen.iter().map(|s| named(list, s)).collect();
        let Some(found) = found else { continue };
        let at: Vec<i64> = found.iter().map(|f| f.0).collect();
        let len = list.len() as i64;
        let by = round_steps(&at, len)?;
        let last = *at.last()?;
        // "May" is short beside "Jun" and long beside "June".
        let cut = found.iter().zip(seen).all(|((_, cut), _)| *cut);
        let like = seen[0].to_string();
        let list: Vec<&'static str> = list.to_vec();
        return Some(Box::new(move |n| {
            let name = list[(last + by * n as i64).rem_euclid(len) as usize];
            Some(capitals(if cut { &name[..3] } else { name }, &like))
        }));
    }
    None
}

fn year(s: &str) -> Option<i64> {
    (s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
        .filter(|y| YEARS.contains(y))
}

/// `Jan 2026`, `January 2026`, `2026-01`.
fn months_of_years(seen: &[&str]) -> Next {
    let read = |s: &str| -> Option<(i64, Option<bool>)> {
        if let Some((y, m)) = s.split_once('-') {
            let m: i64 = (m.len() == 2).then(|| m.parse().ok()).flatten()?;
            return (1..=12)
                .contains(&m)
                .then_some((year(y)? * 12 + m - 1, None));
        }
        let (m, y) = s.split_once(' ')?;
        let (m, cut) = named(&dates::MONTHS, m)?;
        Some((year(y)? * 12 + m, Some(cut)))
    };
    let found: Option<Vec<_>> = seen.iter().map(|s| read(s)).collect();
    let found = found?;
    let iso = found[0].1.is_none();
    if found.iter().any(|f| f.1.is_none() != iso) {
        return None;
    }
    let cut = found.iter().all(|f| f.1 != Some(false));
    let at: Vec<i64> = found.iter().map(|f| f.0).collect();
    let (by, last) = (step(&at)?, *at.last()?);
    let like = seen[0].split(' ').next().unwrap_or_default().to_string();
    Some(Box::new(move |n| {
        let at = on(last, by, n)?;
        let (y, m) = (at.div_euclid(12), at.rem_euclid(12) as usize);
        if !YEARS.contains(&y) {
            return None;
        }
        if iso {
            return Some(format!("{y:04}-{:02}", m + 1));
        }
        let name = dates::MONTHS[m];
        Some(format!(
            "{} {y}",
            capitals(if cut { &name[..3] } else { name }, &like)
        ))
    }))
}

/// `Q1`, `Q1 2026`, `2026 Q1`, `2026-Q1`: after Q4 comes Q1, of the next year.
fn quarters(seen: &[&str]) -> Next {
    // The year's place and what stands between.
    #[derive(PartialEq, Clone)]
    enum Year {
        None,
        After(String),
        Before(String),
    }
    let read = |s: &str| -> Option<(i64, Year, bool)> {
        let at = s.find(['Q', 'q'])?;
        let small = s[at..].starts_with('q');
        let q: i64 = s.get(at + 1..at + 2)?.parse().ok()?;
        if !(1..=4).contains(&q) {
            return None;
        }
        let (before, after) = (&s[..at], &s[at + 2..]);
        let between =
            |t: &str| matches!(t, "" | " " | "-" | "/" | " '" | "'").then(|| t.to_string());
        match (before.is_empty(), after.is_empty()) {
            (true, true) => Some((q - 1, Year::None, small)),
            (true, false) => {
                let (gap, y) = after.split_at_checked(after.len().checked_sub(4)?)?;
                Some((year(y)? * 4 + q - 1, Year::After(between(gap)?), small))
            }
            (false, true) => {
                let (y, gap) = before.split_at_checked(4)?;
                Some((year(y)? * 4 + q - 1, Year::Before(between(gap)?), small))
            }
            (false, false) => None,
        }
    };
    let found: Option<Vec<_>> = seen.iter().map(|s| read(s)).collect();
    let found = found?;
    let (_, place, small) = found[0].clone();
    if found.iter().any(|f| f.1 != place) {
        return None;
    }
    let at: Vec<i64> = found.iter().map(|f| f.0).collect();
    let last = *at.last()?;
    let by = if place == Year::None {
        round_steps(&at, 4)?
    } else {
        step(&at)?
    };
    Some(Box::new(move |n| {
        let at = on(last, by, n)?;
        let (y, q) = (at.div_euclid(4), at.rem_euclid(4) + 1);
        if place != Year::None && !YEARS.contains(&y) {
            return None;
        }
        let q = format!("{}{q}", if small { "q" } else { "Q" });
        Some(match &place {
            Year::None => q,
            Year::After(gap) => format!("{q}{gap}{y}"),
            Year::Before(gap) => format!("{y}{gap}{q}"),
        })
    }))
}

/// Text ending in a number: `Week 1`, `INV-0042`. Zeros in front are kept.
fn numbered(seen: &[&str]) -> Next {
    let read = |s: &str| -> Option<(String, i64, usize)> {
        if crate::expr::parse_number(s).is_some() {
            return None; // 1e3
        }
        let at = s.trim_end_matches(|c: char| c.is_ascii_digit()).len();
        let (words, digits) = s.split_at(at);
        if digits.is_empty() || digits.len() > 15 || !words.contains(char::is_alphabetic) {
            return None;
        }
        // The end of a decimal or a date isn't a count.
        if words.ends_with(['.', '/', ':', ',']) {
            return None;
        }
        let padded = if digits.starts_with('0') {
            digits.len()
        } else {
            0
        };
        Some((words.to_string(), digits.parse().ok()?, padded))
    };
    let found: Option<Vec<_>> = seen.iter().map(|s| read(s)).collect();
    let found = found?;
    let words = found[0].0.clone();
    if found.iter().any(|f| f.0 != words) {
        return None;
    }
    let at: Vec<i64> = found.iter().map(|f| f.1).collect();
    let (by, last) = (step(&at)?, *at.last()?);
    let padded = found.iter().map(|f| f.2).max().unwrap_or(0);
    Some(Box::new(move |n| {
        // Counting down stops at 0 and turns back up, as in Excel.
        let at = on(last, by, n)?.abs();
        (at < 1_000_000_000_000_000).then(|| format!("{words}{at:0padded$}"))
    }))
}

#[cfg(test)]
mod tests {
    use super::continues;

    fn next(seen: &[&str], n: usize) -> Vec<String> {
        continues(seen).map_or(Vec::new(), |f| (1..=n).filter_map(f).collect())
    }

    #[test]
    fn a_pattern_ends_where_its_dates_or_digits_do() {
        assert_eq!(next(&["9999-12-30"], 3), ["9999-12-31"]);
        assert_eq!(next(&["1900-01-03", "1900-01-02"], 3), ["1900-01-01"]);
        assert_eq!(next(&["Nov 9999"], 3), ["Dec 9999"]);
        assert_eq!(next(&["Q4 2999"], 1), ["Q1 3000"]);
        assert!(next(&["1", "999999999999999"], 2).is_empty());
        let far = continues(&["x1", "x999999999999999"]).unwrap();
        assert_eq!(far(1_000_000), None);
        // A number, not "1e" and a count.
        assert!(continues(&["1e3"]).is_none());
    }

    #[test]
    fn numbers_go_on_by_their_step_written_the_same_way() {
        assert_eq!(next(&["1", "2"], 2), ["3", "4"]);
        assert_eq!(next(&["10", "8"], 3), ["6", "4", "2"]);
        assert_eq!(next(&["5", "5"], 1), ["5"]);
        assert_eq!(next(&["0.1", "0.2"], 2), ["0.3", "0.4"]);
        assert_eq!(next(&["1.5", "2"], 2), ["2.5", "3.0"]);
        assert_eq!(next(&["$1,000", "$1,250"], 2), ["$1,500", "$1,750"]);
        assert_eq!(next(&["$800", "$900"], 2), ["$1,000", "$1,100"]);
        assert_eq!(next(&["5%", "10%"], 2), ["15%", "20%"]);
        assert_eq!(next(&["2", "1"], 3), ["0", "-1", "-2"]);
        assert_eq!(next(&["2023", "2024"], 2), ["2025", "2026"]);
        // One number is repeated, and so is anything with no step to it.
        for repeated in [
            &["7"][..],
            &["1", "2", "4"],
            &["1", "$2"],
            &["1", "x"],
            &["1", ""],
        ] {
            assert!(continues(repeated).is_none(), "{repeated:?}");
        }
    }

    #[test]
    fn dates_go_on_by_days_or_whole_months() {
        assert_eq!(next(&["2026-02-27"], 2), ["2026-02-28", "2026-03-01"]);
        assert_eq!(next(&["2026-03-01", "2026-03-08"], 1), ["2026-03-15"]);
        assert_eq!(
            next(&["2026-11-01", "2026-12-01"], 2),
            ["2027-01-01", "2027-02-01"]
        );
        assert_eq!(
            next(&["2025-06-30", "2025-09-30"], 2),
            ["2025-12-31", "2026-03-31"]
        );
        assert_eq!(
            next(&["2025-12-30", "2026-01-30"], 2),
            ["2026-02-28", "2026-03-30"]
        );
        assert_eq!(next(&["2024-05-06", "2025-05-06"], 1), ["2026-05-06"]);
        assert_eq!(next(&["1 Mar 2026"], 1), ["2 Mar 2026"]);
        assert_eq!(next(&["March 31, 2026"], 1), ["April 1, 2026"]);
    }

    #[test]
    fn days_months_and_quarters_start_over() {
        assert_eq!(next(&["Fri"], 3), ["Sat", "Sun", "Mon"]);
        assert_eq!(next(&["Monday", "Wednesday"], 2), ["Friday", "Sunday"]);
        assert_eq!(next(&["NOV"], 2), ["DEC", "JAN"]);
        assert_eq!(next(&["April", "May"], 1), ["June"]);
        assert_eq!(next(&["Apr", "May"], 1), ["Jun"]);
        assert_eq!(next(&["Nov 2026"], 2), ["Dec 2026", "Jan 2027"]);
        assert_eq!(next(&["2026-11", "2026-12"], 1), ["2027-01"]);
        assert_eq!(next(&["Q3"], 2), ["Q4", "Q1"]);
        assert_eq!(next(&["Q3 2026"], 2), ["Q4 2026", "Q1 2027"]);
        assert_eq!(next(&["2026-Q4"], 1), ["2027-Q1"]);
    }

    #[test]
    fn text_ending_in_a_number_counts_on() {
        assert_eq!(next(&["Week 1"], 2), ["Week 2", "Week 3"]);
        assert_eq!(next(&["Item 5", "Item 10"], 1), ["Item 15"]);
        assert_eq!(next(&["INV-0099"], 1), ["INV-0100"]);
        assert_eq!(
            next(&["Room 2", "Room 1"], 3),
            ["Room 0", "Room 1", "Room 2"]
        );
        for repeated in [
            &["Acme"][..],
            &["Week 1", "Item 2"],
            &["contracts/a.pdf"],
            &["007"],
            &["v1.2"],
            &["10:30"],
        ] {
            assert!(continues(repeated).is_none(), "{repeated:?}");
        }
    }

    /// Text nobody meant as a pattern, some of it cut mid-letter by a guess.
    #[test]
    fn odd_text_is_repeated_not_a_crash() {
        for odd in [
            "é",
            "Qé",
            "q",
            "2026é",
            "Q1é2026",
            "éQ1",
            "Jané 2026",
            "-",
            "$",
            "%",
            "日本語 3é",
        ] {
            let _ = next(&[odd], 2);
            let _ = next(&[odd, odd], 2);
        }
    }
}
