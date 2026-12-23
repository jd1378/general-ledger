//! JSON exactly as PHP's `json_encode` writes it: fingerprints and checksums are hashes over that text, and books written
//! by the PHP package must verify here, and the other way round.

use std::fmt::Write as _;

use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::error::{Error, Result};

/// A JSON string: `/` escaped, everything outside ASCII as \uXXXX (UTF-16, lower-case hex).
pub(crate) fn string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    push_string(&mut out, text);
    out
}

/// A JSON string, or `null`.
pub(crate) fn opt_string(text: Option<&str>) -> String {
    text.map_or_else(|| "null".to_owned(), string)
}

fn push_string(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '/' => out.push_str("\\/"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ' '..='\u{7f}' => out.push(c),
            _ => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    // Writing to a String cannot fail.
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
}

/// The text of a `meta` column.
pub(crate) fn encode_meta(meta: &Value) -> String {
    // PHP has one kind of array: an empty one is a list.
    if meta.as_object().is_some_and(serde_json::Map::is_empty) {
        return "[]".into();
    }
    let mut out = String::new();
    push_value(&mut out, meta);
    out
}

/// How deep a `meta` may nest: what `serde_json` still reads back.
const META_DEPTH: usize = 127;

/// `meta` is an object that can be read back.
pub(crate) fn assert_meta(meta: &Value, what: &str) -> Result<()> {
    fn fits(value: &Value, levels: usize) -> bool {
        match value {
            Value::Array(items) => levels > 0 && items.iter().all(|item| fits(item, levels - 1)),
            Value::Object(fields) => levels > 0 && fields.values().all(|item| fits(item, levels - 1)),
            // With serde_json's `arbitrary_precision` it can be 1e400, which a build without that feature cannot read back.
            Value::Number(number) => number.as_f64().is_some_and(f64::is_finite),
            _ => true,
        }
    }
    if !meta.is_object() {
        return Err(Error::InvalidArgument(format!("{what} is a JSON object.")));
    }
    if !fits(meta, META_DEPTH) {
        return Err(Error::InvalidArgument(format!(
            "{what} nests at most {META_DEPTH} levels deep, and has no number beyond 64 bits."
        )));
    }
    Ok(())
}

/// The `meta` a stored text holds: an empty one is an object again.
pub(crate) fn decode_meta(text: &str) -> serde_json::Result<Value> {
    let meta: Value = serde_json::from_str(text)?;
    Ok(if meta.as_array().is_some_and(Vec::is_empty) { Value::Object(serde_json::Map::new()) } else { meta })
}

fn push_value(out: &mut String, value: &Value) {
    match value {
        Value::String(text) => push_string(out, text),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                push_value(out, item);
            }
            out.push(']');
        }
        Value::Object(fields) => {
            out.push('{');
            for (i, (key, item)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                push_string(out, key);
                out.push(':');
                push_value(out, item);
            }
            out.push('}');
        }
        Value::Number(number) if number.is_f64() => out.push_str(&float(number.as_f64().unwrap_or_default())),
        Value::Null | Value::Bool(_) | Value::Number(_) => {
            let _ = write!(out, "{value}");
        }
    }
}

/// The shortest digits that name the number, as both languages find them; PHP leaves out ".0" and writes very small and
/// very large numbers with an exponent.
fn float(value: f64) -> String {
    let scientific = format!("{value:e}");
    let (digits, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or_default();
    if (-4..=16).contains(&exponent) {
        return value.to_string();
    }
    let zero = if digits.contains('.') { "" } else { ".0" };
    format!("{digits}{zero}e{exponent:+}")
}

/// Lower-case hex, as PHP's `hash()` prints a digest.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

/// SHA-256 over `[head, [parts]]`, the parts in byte order: the order in which lines were written does not count. `head`
/// is JSON already, and each part becomes a JSON string.
pub(crate) fn fingerprint(head: &str, mut parts: Vec<String>) -> String {
    parts.sort_unstable();
    let parts: Vec<String> = parts.iter().map(|part| string(part)).collect();
    hex(&Sha256::digest(format!("[{head},[{}]]", parts.join(","))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meta_that_is_taken_can_be_read_back() {
        let nested =
            |levels: usize| (1..levels).fold(serde_json::json!({}), |inner, _| serde_json::json!({ "a": inner }));
        assert!(assert_meta(&nested(META_DEPTH), "It").is_ok());
        assert!(decode_meta(&encode_meta(&nested(META_DEPTH))).is_ok());
        let refused = assert_meta(&nested(META_DEPTH + 1), "It").unwrap_err();
        assert_eq!("It nests at most 127 levels deep, and has no number beyond 64 bits.", refused.to_string());
        for other in [serde_json::json!([]), serde_json::json!("text"), serde_json::json!(1), Value::Null] {
            assert_eq!("It is a JSON object.", assert_meta(&other, "It").unwrap_err().to_string());
        }
    }

    #[test]
    fn a_number_another_build_cannot_read_is_refused() {
        assert!(assert_meta(&serde_json::json!({"a": [f64::MAX, u64::MAX, i64::MIN]}), "It").is_ok());
        // Only a build with the feature `arbitrary_precision` of serde_json reads this one.
        if let Ok(meta) = serde_json::from_str(r#"{"a": [1e400]}"#) {
            assert!(assert_meta(&meta, "It").is_err());
        }
    }

    /// As PHP 8.4 prints them.
    #[test]
    fn json_is_that_of_php() {
        let ascii: String = (1..0x80_u8).map(char::from).collect();
        let printed = r##""\u0001\u0002\u0003\u0004\u0005\u0006\u0007\b\t\n\u000b\f\r\u000e\u000f\u0010\u0011\u0012\u0013\u0014\u0015\u0016\u0017\u0018\u0019\u001a\u001b\u001c\u001d\u001e\u001f !\"#$%&'()*+,-.\/0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~"##.to_owned()
            + "\x7f\"";
        assert_eq!(printed, string(&ascii));
        assert_eq!(r#""\u00e9\/\u0641\u0627\ud83d\ude00\u2028""#, string("é/فا😀\u{2028}"));
        assert_eq!(
            r#"{"a":[1,0.1,true,null,{"b":[]},{},-5]}"#,
            encode_meta(&serde_json::json!({"a": [1, 0.1, true, null, {"b": []}, {}, -5]}))
        );
        assert_eq!("[]", encode_meta(&serde_json::json!({})));
        assert_eq!(serde_json::json!({}), decode_meta("[]").unwrap());
        assert_eq!(serde_json::json!(["a"]), decode_meta(r#"["a"]"#).unwrap());
        for (value, printed) in [
            (1.0, "1"),
            (-0.0, "-0"),
            (0.0, "0"),
            (100.0, "100"),
            (-2.5, "-2.5"),
            (0.0001, "0.0001"),
            (0.00012345, "0.00012345"),
            (0.00001, "1.0e-5"),
            (1.5e-7, "1.5e-7"),
            (1e16, "10000000000000000"),
            (1e17, "1.0e+17"),
            (123_456_789_012_345_680.0, "1.2345678901234568e+17"),
            (-1e100, "-1.0e+100"),
            (0.1 + 0.2, "0.30000000000000004"),
            (999_999_999_999_999.9, "999999999999999.9"),
            (f64::MAX, "1.7976931348623157e+308"),
            (5e-324, "5.0e-324"),
        ] {
            assert_eq!(printed, encode_meta(&serde_json::json!(value)));
        }
    }
}
