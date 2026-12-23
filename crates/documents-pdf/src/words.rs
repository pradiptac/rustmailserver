//! Amounts and dates as people in India write them.

use time::Date;

/// `1234567890` paise become `1,23,45,678.90`.
pub fn amount(paise: i64) -> String {
    let sign = if paise < 0 { "-" } else { "" };
    let (rupees, rest) = (paise.unsigned_abs() / 100, paise.unsigned_abs() % 100);
    format!("{sign}{}.{rest:02}", grouped(rupees))
}

/// The last three digits, then groups of two.
fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        let left = digits.len() - index;
        if index > 0 && (left == 3 || (left > 3 && left % 2 == 1)) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// Hundredths of a percent; `900` is `9`, `250` is `2.5`.
pub fn percent(basis_points: i32) -> String {
    let text = format!("{}.{:02}", basis_points / 100, (basis_points % 100).abs());
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

pub fn date(day: Date) -> String {
    let month = day.month().to_string();
    format!(
        "{} {} {}",
        day.day(),
        month.get(..3).unwrap_or(&month),
        day.year()
    )
}

pub fn month(day: Date) -> String {
    format!("{} {}", day.month(), day.year())
}

const SMALL: [&str; 20] = [
    "Zero",
    "One",
    "Two",
    "Three",
    "Four",
    "Five",
    "Six",
    "Seven",
    "Eight",
    "Nine",
    "Ten",
    "Eleven",
    "Twelve",
    "Thirteen",
    "Fourteen",
    "Fifteen",
    "Sixteen",
    "Seventeen",
    "Eighteen",
    "Nineteen",
];
const TENS: [&str; 10] = [
    "", "", "Twenty", "Thirty", "Forty", "Fifty", "Sixty", "Seventy", "Eighty", "Ninety",
];
const UNITS: [(u64, &str); 4] = [
    (10_000_000, "Crore"),
    (100_000, "Lakh"),
    (1000, "Thousand"),
    (100, "Hundred"),
];

fn name(names: &[&'static str], index: u64) -> &'static str {
    usize::try_from(index)
        .ok()
        .and_then(|index| names.get(index).copied())
        .unwrap_or_default()
}

/// Everything above a crore is counted in crores.
fn number(value: u64) -> String {
    for (unit, called) in UNITS {
        if value >= unit {
            let (count, rest) = (value / unit, value % unit);
            let head = format!("{} {called}", number(count));
            return if rest == 0 {
                head
            } else {
                format!("{head} {}", number(rest))
            };
        }
    }
    if value < 20 {
        return name(&SMALL, value).to_owned();
    }
    let tens = name(&TENS, value / 10);
    match value % 10 {
        0 => tens.to_owned(),
        ones => format!("{tens}-{}", name(&SMALL, ones)),
    }
}

/// `Rupees One Lakh Twenty-Three Thousand and Fifty Paise Only`. Amounts of
/// documents are never negative.
pub fn in_words(paise: i64) -> String {
    let (rupees, rest) = (paise.unsigned_abs() / 100, paise.unsigned_abs() % 100);
    let rupees = number(rupees);
    if rest == 0 {
        format!("Rupees {rupees} Only")
    } else {
        format!("Rupees {rupees} and {} Paise Only", number(rest))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_digits_as_in_india() {
        for (paise, text) in [
            (0, "0.00"),
            (5, "0.05"),
            (99_999, "999.99"),
            (100_000, "1,000.00"),
            (12_345_600, "1,23,456.00"),
            (1_000_000_00, "10,00,000.00"),
            (1_234_567_890, "1,23,45,678.90"),
            (100_000_000_000, "1,00,00,00,000.00"),
            (-12_345, "-123.45"),
        ] {
            assert_eq!(amount(paise), text);
        }
    }

    #[test]
    fn says_amounts_in_lakh_and_crore() {
        for (paise, text) in [
            (0, "Rupees Zero Only"),
            (1, "Rupees Zero and One Paise Only"),
            (1_500, "Rupees Fifteen Only"),
            (4_200, "Rupees Forty-Two Only"),
            (10_000, "Rupees One Hundred Only"),
            (10_110, "Rupees One Hundred One and Ten Paise Only"),
            (
                12_345_678,
                "Rupees One Lakh Twenty-Three Thousand Four Hundred Fifty-Six and Seventy-Eight \
                 Paise Only",
            ),
            (100_000_00, "Rupees One Lakh Only"),
            (1_000_000_000, "Rupees One Crore Only"),
            (
                1_250_000_000_000,
                "Rupees One Thousand Two Hundred Fifty Crore Only",
            ),
        ] {
            assert_eq!(in_words(paise), text);
        }
        assert!(in_words(i64::MAX).ends_with("Seven Paise Only"));
    }

    #[test]
    fn writes_rates_and_dates() {
        assert_eq!(
            [900, 1800, 250, 5, 0].map(percent),
            ["9", "18", "2.5", "0.05", "0"]
        );
        let day = Date::from_calendar_date(2027, time::Month::September, 1).unwrap();
        assert_eq!(
            (date(day), month(day)),
            ("1 Sep 2027".into(), "September 2027".into())
        );
    }
}
