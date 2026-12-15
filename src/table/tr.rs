//! Parse Turkish number and date text from spreadsheet cells.

use crate::sheet::excel_day;

/// Parses a Turkish number with an optional sign, decimal comma and
/// dot-separated groups of three digits. Surrounding whitespace is ignored.
///
/// Returns `None` for invalid or non-finite numbers, a multi-digit integer
/// part with a leading zero, and a single dot without a comma (which could be
/// a decimal point).
///
/// ```
/// use xlsx_intact::tr::parse_number;
///
/// assert_eq!(parse_number("1.250,00"), Some(1250.0));
/// assert_eq!(parse_number("-3,2"), Some(-3.2));
/// assert_eq!(parse_number("1.250"), None);
/// assert_eq!(parse_number("001"), None);
/// ```
#[must_use]
pub fn parse_number(s: &str) -> Option<f64> {
    let s = s.trim();
    let (whole, fraction) = match s.split_once(',') {
        Some((whole, fraction)) if digits(fraction) => (whole, fraction),
        Some(_) => return None,
        None => (s, ""),
    };
    let integer = whole.strip_prefix(['+', '-']).unwrap_or(whole);
    if integer.len() > 1 && integer.starts_with('0') {
        return None;
    }

    let mut groups = integer.split('.');
    let first = groups.next()?;
    if !digits(first) {
        return None;
    }
    let mut dots = 0usize;
    for group in groups {
        if first.len() > 3 || group.len() != 3 || !digits(group) {
            return None;
        }
        dots += 1;
    }
    if dots == 1 && fraction.is_empty() {
        return None;
    }

    let value = if dots == 0 && fraction.is_empty() {
        whole.parse::<f64>().ok()?
    } else {
        let mut normalized = String::with_capacity(s.len());
        normalized.extend(whole.split('.'));
        if !fraction.is_empty() {
            normalized.push('.');
            normalized.push_str(fraction);
        }
        normalized.parse::<f64>().ok()?
    };
    value.is_finite().then_some(value)
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Parses a Turkish date (`d.m.yyyy` or `d/m/yyyy`) optionally followed by
/// one space and a 24-hour time (`H:MM` or `H:MM:SS`). Surrounding whitespace
/// is ignored. Invalid dates and times return `None`.
///
/// Like [`CellValue::DateTime`](crate::CellValue::DateTime), the result is
/// always a 1900-system Excel serial, with time as a fraction of a day.
/// The workbook converts 1904-system dates on read and write. Years must be
/// in 1900–9999, and Excel's fictitious 29 February 1900 is day 60.
///
/// ```
/// use xlsx_intact::tr::parse_date;
///
/// assert_eq!(parse_date("15.12.2026"), Some(46371.0));
/// assert_eq!(parse_date("15/12/2026 12:00"), Some(46371.5));
/// assert_eq!(parse_date("31.04.2026"), None);
/// ```
#[must_use]
pub fn parse_date(s: &str) -> Option<f64> {
    let s = s.trim();
    let (date, seconds) = match s.split_once(' ') {
        Some((date, time)) => (date, time_seconds(time)?),
        None => (s, 0),
    };
    let separator = if date.contains('.') { '.' } else { '/' };
    let (day, rest) = date.split_once(separator)?;
    let (month, year) = rest.split_once(separator)?;
    let day = excel_day(
        component(year, 4..=4)?,
        component(month, 1..=2)?,
        component(day, 1..=2)?,
    )?;
    Some(day as f64 + seconds as f64 / 86_400.0)
}

fn component(s: &str, width: std::ops::RangeInclusive<usize>) -> Option<i64> {
    if !width.contains(&s.len()) || !digits(s) {
        return None;
    }
    s.parse().ok()
}

fn time_seconds(time: &str) -> Option<i64> {
    let (hour, rest) = time.split_once(':')?;
    let hour = component(hour, 1..=2)?;
    let (minute, second) = match rest.split_once(':') {
        Some((minute, second)) => (minute, component(second, 2..=2)?),
        None => (rest, 0),
    };
    let minute = component(minute, 2..=2)?;
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    Some(hour * 3600 + minute * 60 + second)
}

/// Use the same dotted and dotless i rules as sheet names, but ignore
/// leading, trailing and repeated whitespace (including line breaks).
pub(crate) fn fold(text: &str) -> String {
    let mut title = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !title.is_empty() {
            title.push(' ');
        }
        title.push_str(word);
    }
    crate::workbook::fold_case(&title)
}

#[cfg(test)]
mod tests {
    use super::{fold, parse_date, parse_number};

    #[test]
    fn fold_equates_turkish() {
        assert_eq!(fold("ASM No"), fold("asm  no"));
        assert_eq!(fold("İL"), fold("il"));
        assert_eq!(fold("IL"), fold("ıl"));
        assert_eq!(fold("Iıİi"), "iiii");
        assert_eq!(fold("I\u{307}l"), "il");
        assert_eq!(fold(" \tŞUBE\n  \u{a0}ÖLÇÜSÜ  "), "şube ölçüsü");
        assert_eq!(fold("\n  "), "");
    }

    #[test]
    fn parse_number_tr_thousands() {
        assert_eq!(parse_number("1.250,00"), Some(1250.0));
        assert_eq!(parse_number("1.250.000"), Some(1_250_000.0));
        assert_eq!(parse_number("1.250.000,75"), Some(1_250_000.75));
        assert_eq!(parse_number("-123.456,7"), Some(-123_456.7));
    }

    #[test]
    fn parse_number_decimal_comma() {
        assert_eq!(parse_number("1250,5"), Some(1250.5));
        assert_eq!(parse_number("-3,2"), Some(-3.2));
        assert_eq!(parse_number("\u{a0}+0,5 \t"), Some(0.5));
        assert_eq!(parse_number("1250"), Some(1250.0));
        assert_eq!(parse_number("0"), Some(0.0));
    }

    #[test]
    fn parse_number_rejects_plain_int_with_leading_zero() {
        for s in ["001", "01,5", "-00", "+01.250,00", "0.125,4", "0.123.456"] {
            assert_eq!(parse_number(s), None, "{s:?}");
        }
    }

    #[test]
    fn parse_number_rejects_ambiguous_and_mixed() {
        for s in [
            "",
            " ",
            "-",
            "+",
            "--1",
            "1.250",
            "12.5",
            "1,250.00",
            "1,2,3",
            "1,",
            ",5",
            ".123,5",
            "1..234,5",
            "1.23,5",
            "1.2345,6",
            "1234.567,8",
            "1.23.456",
            "1 250",
            "1\u{a0}250",
            "1e3",
            "NaN",
            "inf",
            "₺1",
            "1%",
            "1,2a",
        ] {
            assert_eq!(parse_number(s), None, "{s:?}");
        }
        assert_eq!(parse_number(&"9".repeat(310)), None);
    }

    #[test]
    fn parse_date_dotted() {
        assert_eq!(parse_date("15.12.2026"), Some(46371.0));
        assert_eq!(parse_date(" 1.3.1900\u{a0}"), Some(61.0));
    }

    #[test]
    fn parse_date_slashed() {
        assert_eq!(parse_date("15/12/2026"), Some(46371.0));
        assert_eq!(parse_date("29/2/2000"), Some(36585.0));
    }

    #[test]
    fn parse_date_with_time() {
        assert_eq!(parse_date("15.12.2026 12:00"), Some(46371.5));
        assert_eq!(parse_date("1/1/1900 6:00"), Some(1.25));
        assert_eq!(
            parse_date("29.02.1900 00:00:01"),
            Some(60.0 + 1.0 / 86_400.0)
        );
        assert_eq!(
            parse_date("1/3/1900 23:59:59"),
            Some(61.0 + 86_399.0 / 86_400.0)
        );
    }

    #[test]
    fn parse_date_serial_matches_excel() {
        assert_eq!(parse_date("01.01.1900"), Some(1.0));
        assert_eq!(parse_date("28.02.1900"), Some(59.0));
        assert_eq!(parse_date("29.02.1900"), Some(60.0));
        assert_eq!(parse_date("01.03.1900"), Some(61.0));
        assert_eq!(parse_date("15.12.2026"), Some(46371.0));
        assert_eq!(parse_date("31.12.9999"), Some(2_958_465.0));
    }

    #[test]
    fn parse_date_rejects_invalid() {
        for s in [
            "",
            "31.04.2026",
            "29.02.2025",
            "29.02.2100",
            "30.02.1900",
            "15.12.26",
            "15.12-2026",
            "15.12/2026",
            "0.1.2026",
            "1/13/2026",
            "31.12.1899",
            "1.1.10000",
            "001.1.2026",
            "1.001.2026",
            "+1.1.2026",
            "24:00",
            "1.1.2026 24:00",
            "1.1.2026 1:60",
            "1.1.2026 1:00:60",
            "1.1.2026 1:0",
            "1.1.2026 1:00:0",
            "1.1.2026 001:00",
            "1.1.2026  1:00",
            "1.1.2026\t1:00",
            "1.1.2026 1:00:00.5",
            "1.1.2026 1:00:00:00",
            "1.1.2026 +1:00",
        ] {
            assert_eq!(parse_date(s), None, "{s:?}");
        }
    }

    #[test]
    fn parse_date_increases_by_one_per_day() {
        let mut expected = 61.0;
        for year in 1900..=2100 {
            let february = if year % 4 == 0 && year != 1900 && year != 2100 {
                29
            } else {
                28
            };
            let days = [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
            for month in 1..=12 {
                if year == 1900 && month < 3 {
                    continue;
                }
                for day in 1..=days[month - 1] {
                    let date = format!("{day}.{month}.{year}");
                    assert_eq!(parse_date(&date), Some(expected), "{date}");
                    expected += 1.0;
                }
            }
        }
    }
}
