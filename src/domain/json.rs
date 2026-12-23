//! JSON exactly as PHP's `json_encode` writes it: fingerprints and checksums are hashes over that text, and books written
//! by the PHP package must verify here, and the other way round.

use std::fmt::Write as _;

use serde_json::Value;
use sha2::{Digest as _, Sha256};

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

/// Any value, for the `meta` columns.
pub(crate) fn encode(value: &Value) -> String {
    let mut out = String::new();
    push_value(&mut out, value);
    out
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
        Value::Null | Value::Bool(_) | Value::Number(_) => {
            let _ = write!(out, "{value}");
        }
    }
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
            encode(&serde_json::json!({"a": [1, 0.1, true, null, {"b": []}, {}, -5]}))
        );
    }
}
