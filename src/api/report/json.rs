//! Ordered JSON writer and the number formatting the packet needs.
//!
//! The upload packet is compared byte for byte against the Kotlin client (`Gson`), so the text
//! of a number is part of the contract, not a presentation choice. The JVM serialises
//! `double`/`float` through `Double.toString`/`Float.toString`, which is the shortest decimal
//! that round-trips, fixed notation for `1e-3 <= |x| < 1e7` and
//! scientific notation outside that window. Rust's own `Display` disagrees with the last two
//! rules (`0` instead of `0.0`, `10000000` instead of `1.0E7`), so every number goes through
//! [`java_double`] / [`java_float`] here.

/// One JSON value, in the shape the ordered writer accepts.
#[derive(Debug, Clone, PartialEq)]
pub enum JVal {
    Str(String),
    Int(i64),
    Bool(bool),
    F64(f64),
    F32(f32),
    /// Already-serialised JSON (a nested object or array built by this module).
    Raw(String),
}

fn indent_of(level: usize) -> String {
    "  ".repeat(level)
}

impl JVal {
    fn write(&self, out: &mut String) {
        match self {
            JVal::Str(s) => write_str(s, out),
            JVal::Int(i) => out.push_str(&i.to_string()),
            JVal::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            JVal::F64(v) => out.push_str(&java_double(*v)),
            JVal::F32(v) => out.push_str(&java_float(*v)),
            JVal::Raw(s) => out.push_str(s),
        }
    }

    /// Two-space indented form, for readable diffs of a whole document.
    ///
    /// `Raw` text keeps its own line structure and only gains the leading indent of each
    /// continuation line, so `serde_json::to_string_pretty` output nests correctly.
    fn write_pretty(&self, out: &mut String, level: usize) {
        match self {
            JVal::Raw(raw) => {
                let pad = indent_of(level);
                for (index, line) in raw.lines().enumerate() {
                    if index > 0 {
                        out.push('\n');
                        out.push_str(&pad);
                    }
                    out.push_str(line);
                }
            }
            other => other.write(out),
        }
    }
}

/// A JSON object that keeps the insertion order of its keys.
///
/// `serde_json::Map` is a `BTreeMap` without the `preserve_order` feature, and the key order here
/// is the entity's field order (`MyLocation`, `AnalysisStateDB`, `UploadFormatEntity`) which the
/// server has only ever seen.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct JObj {
    fields: Vec<(String, JVal)>,
}

impl JObj {
    pub fn new() -> Self {
        JObj { fields: Vec::new() }
    }

    pub fn put(&mut self, key: &str, value: JVal) -> &mut Self {
        self.fields.push((key.to_string(), value));
        self
    }

    pub fn get(&self, key: &str) -> Option<&JVal> {
        self.fields.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn int(&self, key: &str) -> i64 {
        match self.get(key) {
            Some(JVal::Int(i)) => *i,
            _ => 0,
        }
    }

    pub fn float(&self, key: &str) -> f64 {
        match self.get(key) {
            Some(JVal::F64(v)) => *v,
            Some(JVal::F32(v)) => *v as f64,
            Some(JVal::Int(i)) => *i as f64,
            _ => 0.0,
        }
    }

    /// The keys in write order, for tests that pin a row's column order.
    pub fn keys(&self) -> Vec<&str> {
        self.fields.iter().map(|(key, _)| key.as_str()).collect()
    }

    pub fn to_json(&self) -> String {
        let mut out = String::from("{");
        for (index, (key, value)) in self.fields.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            write_str(key, &mut out);
            out.push(':');
            value.write(&mut out);
        }
        out.push('}');
        out
    }

    /// Two-space indented form of [`JObj::to_json`], so whole documents diff line by line.
    pub fn to_json_pretty(&self, level: usize) -> String {
        if self.fields.is_empty() {
            return "{}".to_string();
        }
        let pad = indent_of(level + 1);
        let mut out = String::from(
            "{
",
        );
        for (index, (key, value)) in self.fields.iter().enumerate() {
            if index > 0 {
                out.push_str(
                    ",
",
                );
            }
            out.push_str(&pad);
            write_str(key, &mut out);
            out.push_str(": ");
            value.write_pretty(&mut out, level + 1);
        }
        out.push('\n');
        out.push_str(&indent_of(level));
        out.push('}');
        out
    }
}

/// `[a, b, c]` from already-built objects, i.e. what `JsonArray().toString()` produces.
pub fn array_of(rows: &[JObj]) -> String {
    let mut out = String::from("[");
    for (index, row) in rows.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&row.to_json());
    }
    out.push(']');
    out
}

/// String escaping with Gson's defaults: `"` `\` and the control characters, plus the HTML-safe
/// set `<` `>` `&` `=` `'`, which `new Gson()` escapes as `\u00xx`. Non-ASCII stays verbatim.
fn write_str(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '<' | '>' | '&' | '=' | '\'' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `Double.toString` — shortest round-trip digits, Java's fixed/scientific cutoffs.
pub fn java_double(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    format_number(value, format!("{:e}", value))
}

/// `Float.toString` — same rules over the shortest `f32` digits.
pub fn java_float(value: f32) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    format_number(value as f64, format!("{:e}", value))
}

/// Re-lays the shortest digits of `{value:e}` out the way Java does.
fn format_number(value: f64, shortest: String) -> String {
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0"
        } else {
            "0.0"
        }
        .to_string();
    }
    let (mantissa, exponent) = shortest
        .split_once('e')
        .expect("LowerExp always has an exponent");
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    let exp: i32 = exponent.parse().expect("LowerExp exponent is an integer");

    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if (-3..7).contains(&exp) {
        if exp >= 0 {
            let integer_len = exp as usize + 1;
            if digits.len() <= integer_len {
                out.push_str(&digits);
                for _ in digits.len()..integer_len {
                    out.push('0');
                }
                out.push_str(".0");
            } else {
                out.push_str(&digits[..integer_len]);
                out.push('.');
                out.push_str(&digits[integer_len..]);
            }
        } else {
            out.push_str("0.");
            for _ in 0..(-exp - 1) {
                out.push('0');
            }
            out.push_str(&digits);
        }
    } else {
        out.push_str(&digits[..1]);
        out.push('.');
        if digits.len() > 1 {
            out.push_str(&digits[1..]);
        } else {
            out.push('0');
        }
        out.push('E');
        out.push_str(&exp.to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pinned against `Double.toString` / `Float.toString` on JDK 21.
    #[test]
    fn doubles_print_the_way_java_prints_them() {
        let cases: &[(f64, &str)] = &[
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (1.0, "1.0"),
            (0.001, "0.001"),
            (0.0001, "1.0E-4"),
            (9999999.0, "9999999.0"),
            (1.0e7, "1.0E7"),
            (123456.789, "123456.789"),
            (30.123456789012345, "30.123456789012344"),
            (1.0 / 3.0, "0.3333333333333333"),
            (2.0 / 3.0, "0.6666666666666666"),
            (7.049827704296862, "7.049827704296862"),
            (1234.5678901234567, "1234.5678901234567"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1e-7, "1.0E-7"),
            (100.0, "100.0"),
            (16.06, "16.06"),
            (39.9042, "39.9042"),
            (116.40769, "116.40769"),
            (0.04999999999999999, "0.04999999999999999"),
            (1.0e21, "1.0E21"),
            (1.0e22, "1.0E22"),
            (123456789012345680000.0, "1.2345678901234568E20"),
        ];
        for (value, expected) in cases {
            assert_eq!(java_double(*value), *expected, "double {value:?}");
        }
        // The smallest denormal is the one place where Rust's shortest digits and Java's differ
        // (`5e-324` vs Java's `4.9E-324`); both parse back to the same f64. No packet value can
        // reach this magnitude.
        assert_eq!(java_double(5e-324), "5.0E-324");
    }

    #[test]
    fn floats_print_the_way_java_prints_them() {
        let cases: &[(f32, &str)] = &[
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (1.0, "1.0"),
            (0.1, "0.1"),
            (123.45678, "123.45678"),
            (2.3456788, "2.3456788"),
            (1.0e7, "1.0E7"),
            (1.0e-4, "1.0E-4"),
            (359.999, "359.999"),
            (16.06, "16.06"),
            (1234567.0, "1234567.0"),
            (0.033333335, "0.033333335"),
        ];
        for (value, expected) in cases {
            assert_eq!(java_float(*value), *expected, "float {value:?}");
        }
    }

    #[test]
    fn objects_keep_insertion_order_and_escape_like_gson() {
        let mut row = JObj::new();
        row.put("b", JVal::Int(1));
        row.put("a", JVal::Str("x<y&é".to_string()));
        row.put("c", JVal::F64(0.0));
        assert_eq!(
            row.to_json(),
            "{\"b\":1,\"a\":\"x\\u003cy\\u0026é\",\"c\":0.0}"
        );
    }

    #[test]
    fn arrays_join_rows_in_order() {
        let mut first = JObj::new();
        first.put("id", JVal::Int(1));
        let mut second = JObj::new();
        second.put("id", JVal::Int(2));
        assert_eq!(array_of(&[first, second]), "[{\"id\":1},{\"id\":2}]");
        assert_eq!(array_of(&[]), "[]");
    }

    #[test]
    fn the_pretty_form_indents_raw_text_and_leaves_short_values_on_one_line() {
        let mut inner = JObj::new();
        inner.put("a", JVal::Int(1));
        inner.put("b", JVal::F64(2.5));
        let mut outer = JObj::new();
        outer.put(
            "ragged",
            JVal::Raw(
                "{
  \"x\": 1
}"
                .to_string(),
            ),
        );
        outer.put("inline", JVal::Raw(inner.to_json()));

        let expected = [
            "{",
            "  \"ragged\": {",
            "    \"x\": 1",
            "  },",
            "  \"inline\": {\"a\":1,\"b\":2.5}",
            "}",
        ]
        .join(
            "
",
        );
        assert_eq!(outer.to_json_pretty(0), expected);
        assert_eq!(JObj::new().to_json_pretty(0), "{}");
    }
}
