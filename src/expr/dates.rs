//! Dates in formulas. A cell holds one as text people and agents can read
//! (`2026-03-01`); arithmetic counts it as Excel's serial number of days, so
//! the difference of two is days and a date plus 30 is a date.

/// Excel's serial number of 1970-01-01.
const EPOCH: i64 = 25569;

/// The serial number of a date. Months and days run over, as in Excel's
/// DATE: month 13 is next January, day 0 the last of the month before.
pub fn serial(y: i64, m: i64, d: i64) -> i64 {
    let (y, m) = (y + (m - 1).div_euclid(12), (m - 1).rem_euclid(12) + 1);
    // Days from the civil calendar (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468 + EPOCH + d - 1
}

/// A serial number's year, month and day.
pub fn civil(serial: i64) -> (i64, i64, i64) {
    let z = serial - EPOCH + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        yoe + era * 400 + i64::from(m <= 2),
        m,
        doy - (153 * mp + 2) / 5 + 1,
    )
}

/// The days in a month.
pub fn month_days(y: i64, m: i64) -> i64 {
    serial(y, m + 1, 1) - serial(y, m, 1)
}

/// `serial` as a cell holds it.
pub fn iso(serial: i64) -> String {
    let (y, m, d) = civil(serial);
    format!("{y:04}-{m:02}-{d:02}")
}

/// 0 for Sunday to 6 for Saturday.
pub fn weekday(serial: i64) -> i64 {
    (serial - 1).rem_euclid(7)
}

pub const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
pub const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// A date as text with one reading: `2026-03-01`, `1 Mar 2026`,
/// `March 1, 2026`. Not `3/1/2026`, which is January or March by country.
pub fn parse(text: &str) -> Option<i64> {
    let t = text.trim();
    if t.len() > 20 || !t.starts_with(|c: char| c.is_ascii_alphanumeric()) {
        return None;
    }
    let real = |y: i64, m: i64, d: i64| {
        ((1900..=9999).contains(&y) && (1..=12).contains(&m) && d >= 1 && d <= month_days(y, m))
            .then(|| serial(y, m, d))
    };
    let digits = |s: &str, len: std::ops::RangeInclusive<usize>| {
        (len.contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<i64>().ok())
            .flatten()
    };
    for sep in ['-', '/'] {
        let parts: Vec<&str> = t.split(sep).collect();
        if let [y, m, d] = parts[..] {
            if let (Some(y), Some(m), Some(d)) =
                (digits(y, 4..=4), digits(m, 1..=2), digits(d, 1..=2))
            {
                return real(y, m, d);
            }
        }
    }
    let words: Vec<&str> = t.split([' ', ',', '-']).filter(|w| !w.is_empty()).collect();
    let [a, b, y] = words[..] else { return None };
    let month = |w: &str| {
        let w = w.trim_end_matches('.').to_ascii_lowercase();
        (w.len() >= 3)
            .then(|| {
                MONTHS
                    .iter()
                    .position(|m| m.to_ascii_lowercase().starts_with(&w))
            })
            .flatten()
            .map(|i| i as i64 + 1)
    };
    let y = digits(y, 4..=4)?;
    match (digits(a, 1..=2), digits(b, 1..=2)) {
        (Some(d), None) => real(y, month(b)?, d),
        (None, Some(d)) => real(y, month(a)?, d),
        _ => None,
    }
}

/// Whether text looks like a date that could be read two ways, to say so.
pub fn ambiguous(text: &str) -> bool {
    let parts: Vec<&str> = text.trim().split('/').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 4 && p.bytes().all(|b| b.is_ascii_digit()))
}

/// Today where this computer is.
pub fn today() -> i64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as libc::time_t;
    // SAFETY: localtime_r only reads `now` and writes the tm passed in.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        tm
    };
    serial(
        i64::from(tm.tm_year) + 1900,
        i64::from(tm.tm_mon) + 1,
        i64::from(tm.tm_mday),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serials_are_excels() {
        assert_eq!(serial(1900, 3, 1), 61);
        assert_eq!(serial(2008, 1, 1), 39448);
        assert_eq!(serial(2026, 12, 21), 46377);
        for s in [61, 39448, 46081, 46377, 73050] {
            let (y, m, d) = civil(s);
            assert_eq!(serial(y, m, d), s);
        }
        assert_eq!(iso(serial(2026, 14, 1)), "2027-02-01");
        assert_eq!(iso(serial(2024, 3, 0)), "2024-02-29");
        assert_eq!(DAYS[weekday(serial(2026, 12, 21)) as usize], "Monday");
    }

    #[test]
    fn only_dates_with_one_reading_parse() {
        for t in [
            "2026-03-01",
            "2026/3/1",
            "1 Mar 2026",
            "March 1, 2026",
            "01-Mar-2026",
        ] {
            assert_eq!(parse(t), Some(serial(2026, 3, 1)), "{t}");
        }
        for t in [
            "3/1/2026",
            "2026-02-30",
            "2026",
            "Mar 2026",
            "1 Ma 2026",
            "a-b-c",
            "1.2.3",
            "",
        ] {
            assert_eq!(parse(t), None, "{t}");
        }
        assert!(ambiguous("3/1/2026") && !ambiguous("2026-03-01"));
    }
}
