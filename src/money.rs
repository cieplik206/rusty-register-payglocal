//! Amounts as PayGlocal takes and reports them: decimal text with the currency's decimals, a dot
//! and no thousands separator, compared exactly, never through floating point.

use laravel::numeric::Decimal;
use serde_json::Value;

/// The amount with `decimals` fractional digits, rounded half up (`number_format`'s rounding).
/// `None` for a negative amount.
pub fn format(amount: &Decimal, decimals: u32) -> Option<String> {
    let text = amount.to_string();

    if text.starts_with('-') {
        return None;
    }

    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    let decimals = decimals as usize;

    let mut digits: Vec<u8> = whole
        .bytes()
        .chain(fraction.bytes().chain(std::iter::repeat(b'0')).take(decimals))
        .collect();
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }

    if fraction.as_bytes().get(decimals).is_some_and(|digit| *digit >= b'5') {
        let mut index = digits.len();
        loop {
            if index == 0 {
                digits.insert(0, b'1');
                break;
            }
            index -= 1;
            if digits[index] == b'9' {
                digits[index] = b'0';
            } else {
                digits[index] += 1;
                break;
            }
        }
    }

    let split = digits.len() - decimals;
    let whole = String::from_utf8(digits[..split].to_vec()).ok()?;
    let whole = match whole.trim_start_matches('0') {
        "" => "0".to_owned(),
        trimmed => trimmed.to_owned(),
    };

    Some(if decimals == 0 {
        whole
    } else {
        format!("{whole}.{}", String::from_utf8(digits[split..].to_vec()).ok()?)
    })
}

/// A reported amount (a JSON number or numeric text) with `decimals` fractional digits, rounded
/// half up; `None` when it is not a plain non-negative number.
pub fn reported(value: &Value, decimals: u32) -> Option<String> {
    let text = match value {
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.trim().to_owned(),
        _ => return None,
    };

    let plain = !text.is_empty()
        && text.bytes().filter(|byte| *byte == b'.').count() <= 1
        && text.bytes().all(|byte| byte.is_ascii_digit() || byte == b'.')
        && text.bytes().any(|byte| byte.is_ascii_digit());

    if !plain {
        return None;
    }

    format(&text.parse::<Decimal>().ok()?, decimals)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn decimal(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    #[test]
    fn formats_with_the_currency_decimals_rounding_half_up() {
        assert_eq!(format(&decimal("103.5"), 2).as_deref(), Some("103.50"));
        assert_eq!(format(&decimal("103.5000"), 2).as_deref(), Some("103.50"));
        assert_eq!(format(&decimal("19.9949"), 2).as_deref(), Some("19.99"));
        assert_eq!(format(&decimal("19.9950"), 2).as_deref(), Some("20.00"));
        assert_eq!(format(&decimal("999.995"), 2).as_deref(), Some("1000.00"));
        assert_eq!(format(&decimal("1500.4"), 0).as_deref(), Some("1500"));
        assert_eq!(format(&decimal("1500.5"), 0).as_deref(), Some("1501"));
        assert_eq!(format(&decimal("0.004"), 3).as_deref(), Some("0.004"));
        assert_eq!(format(&decimal("10"), 3).as_deref(), Some("10.000"));
        assert_eq!(format(&decimal("-1.00"), 2), None);
    }

    #[test]
    fn reads_reported_amounts_as_numbers_or_text() {
        assert_eq!(reported(&json!("103.50"), 2).as_deref(), Some("103.50"));
        assert_eq!(reported(&json!(103.5), 2).as_deref(), Some("103.50"));
        assert_eq!(reported(&json!(" 7 "), 2).as_deref(), Some("7.00"));
        assert_eq!(reported(&json!("1e3"), 2), None);
        assert_eq!(reported(&json!("-5"), 2), None);
        assert_eq!(reported(&json!("12.3.4"), 2), None);
        assert_eq!(reported(&json!(null), 2), None);
        assert_eq!(reported(&json!("abc"), 2), None);
    }
}
