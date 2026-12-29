//! Content hashing — `design/00-documents-and-crates.md` (rules `OV-14`…`OV-17`).
//!
//! A content hash is `sha256:` followed by 64 lowercase hex digits, taken over the
//! document's canonical form: **RFC 8785 (JCS) with an integer profile**. A value
//! serialised from an integer type is written as an exact decimal whatever its
//! magnitude, while a value serialised from a floating-point type takes RFC 8785's
//! ECMAScript `Number::toString` form.
//!
//! The deviation is deliberate: strict JCS routes every number through an IEEE-754
//! double, so two Manifests whose epoch-to-UTC offsets differ by 1 ns in
//! 1.7 × 10^18 would share a hash. It is why a stock JCS crate **cannot** be
//! dropped in later (OV-15a).

use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Why canonicalisation was refused (OV-15).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum HashError {
    /// A number was NaN or infinite. Non-finite numbers are rejected rather than
    /// written as `null` (OV-15).
    NonFiniteNumber,
    /// The value could not be turned into JSON at all.
    NotSerialisable {
        /// What `serde_json` said.
        message: String,
    },
    /// The string was not `sha256:` plus 64 lowercase hex digits (OV-14).
    MalformedHash,
}

impl fmt::Display for HashError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HashError::NonFiniteNumber => f.write_str("a non-finite number cannot be canonicalised"),
            HashError::NotSerialisable { message } => write!(f, "not serialisable: {message}"),
            HashError::MalformedHash => f.write_str("a content hash is `sha256:` plus 64 lowercase hex digits"),
        }
    }
}

impl std::error::Error for HashError {}

/// `sha256:<64 lowercase hex>`, matching `^sha256:[0-9a-f]{64}$`. The algorithm is
/// named in the value so a later algorithm is an additive change (OV-14, SB-1).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct ContentHash(String);

impl<'de> Deserialize<'de> for ContentHash {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        crate::id::parsed(d, "a ContentHash", ContentHash::parse)
    }
}

impl ContentHash {
    /// The hash of a document's canonical form (OV-15, OV-16).
    pub fn of<T: Serialize>(value: &T) -> Result<ContentHash, HashError> {
        let v = serde_json::to_value(value).map_err(|e| HashError::NotSerialisable { message: e.to_string() })?;
        ContentHash::of_value(&v)
    }

    /// The hash of an already-built JSON value's canonical form (OV-15).
    pub fn of_value(value: &serde_json::Value) -> Result<ContentHash, HashError> {
        Ok(ContentHash::of_bytes(canonical_json(value)?.as_bytes()))
    }

    /// The hash of raw bytes, which is what an artifact's hash is (OV-17).
    pub fn of_bytes(bytes: &[u8]) -> ContentHash {
        let mut hasher = ContentHasher::new();
        hasher.update(bytes);
        hasher.finish()
    }

    /// Parses a hash read back from a document (OV-14).
    pub fn parse(s: &str) -> Result<ContentHash, HashError> {
        let hex = s.strip_prefix("sha256:").ok_or(HashError::MalformedHash)?;
        if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return Err(HashError::MalformedHash);
        }
        Ok(ContentHash(s.to_owned()))
    }

    /// The hash as written (OV-14).
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The hash of the 32 digest bytes, written as OV-14 says; one string, built where a record is made (RS-44c).
    pub fn from_digest(digest: [u8; 32]) -> ContentHash {
        let mut s = String::with_capacity(7 + 64);
        s.push_str("sha256:");
        for b in digest {
            s.push(char::from_digit((b >> 4) as u32, 16).expect("nibble"));
            s.push(char::from_digit((b & 0xf) as u32, 16).expect("nibble"));
        }
        ContentHash(s)
    }

    /// The 32 digest bytes the hash was written from, so a `Copy` record can carry them (OV-14, RS-44c).
    pub fn digest(&self) -> [u8; 32] {
        let hex = self.0.as_bytes();
        let nibble = |b: u8| if b.is_ascii_digit() { b - b'0' } else { b - b'a' + 10 };
        std::array::from_fn(|i| nibble(hex[7 + 2 * i]) << 4 | nibble(hex[8 + 2 * i]))
    }
}

/// A `ContentHash` of raw bytes fed in pieces: `finish` equals `ContentHash::of_bytes` of
/// their concatenation (OV-17).
#[derive(Clone, Default)]
pub struct ContentHasher(Sha256);

impl ContentHasher {
    /// A hasher that has seen no bytes.
    pub fn new() -> ContentHasher {
        ContentHasher::default()
    }

    /// Feeds the next bytes.
    pub fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    /// The hash of every byte fed so far.
    pub fn finish(self) -> ContentHash {
        ContentHash::from_digest(self.0.finalize().into())
    }
}

impl fmt::Display for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The canonical form: UTF-8 JSON text, object members sorted by key, no
/// insignificant whitespace, RFC 8785 string escaping, and the integer profile.
///
/// Equal inputs produce equal output across processes, platforms and map insertion
/// orders; two documents that differ only in key order or whitespace have one form.
///
/// Rule: OV-15, OV-15a, OV-16.
pub fn canonical_json(value: &serde_json::Value) -> Result<String, HashError> {
    let mut out = String::new();
    write_value(value, &mut out)?;
    Ok(out)
}

fn write_value(v: &serde_json::Value, out: &mut String) -> Result<(), HashError> {
    match v {
        serde_json::Value::Null => out.push_str("null"),
        serde_json::Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        serde_json::Value::Number(n) => out.push_str(&write_number(n)?),
        serde_json::Value::String(s) => out.push_str(&escape_string(s)),
        serde_json::Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_value(item, out)?;
            }
            out.push(']');
        }
        serde_json::Value::Object(map) => {
            // OV-15: sorted here rather than relied on from `serde_json::Map`, because
            // any crate in the workspace enabling `preserve_order` would switch that
            // map to insertion order. The order is by UTF-16 code units, RFC 8785
            // §3.2.3, which differs from byte order and code point order for keys
            // outside the Basic Multilingual Plane.
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_unstable_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&escape_string(k));
                out.push(':');
                write_value(&map[*k], out)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

/// RFC 8785 string escaping, which is exactly what `serde_json` emits for a string
/// (OV-15). Reusing it keeps one implementation of the escape table.
fn escape_string(s: &str) -> String {
    serde_json::Value::String(s.to_owned()).to_string()
}

/// The integer profile of OV-15: an integer is an exact decimal with no exponent,
/// whatever its magnitude; anything else takes the ECMAScript `Number::toString`
/// form RFC 8785 requires.
fn write_number(n: &serde_json::Number) -> Result<String, HashError> {
    if let Some(i) = n.as_i64() {
        return Ok(i.to_string());
    }
    if let Some(u) = n.as_u64() {
        return Ok(u.to_string());
    }
    let f = n.as_f64().ok_or(HashError::NonFiniteNumber)?;
    ecmascript_number(f)
}

/// ECMAScript `Number::toString` as RFC 8785 §3.2.2.3 specifies it: plain decimal
/// for `1e-7 ≤ |x| < 1e21`, exponential otherwise, `-0` written as `0`.
fn ecmascript_number(x: f64) -> Result<String, HashError> {
    if !x.is_finite() {
        return Err(HashError::NonFiniteNumber);
    }
    if x == 0.0 {
        return Ok("0".to_owned()); // covers -0.0 (OV-15)
    }
    let sign = if x < 0.0 { "-" } else { "" };
    // Rust's `{:e}` is the shortest round-trip form, as `Number::toString` requires.
    let shortest = format!("{:e}", x.abs());
    // Between two shortest forms equally near `x`, `Number::toString` takes the even last digit and `{:e}` need not: rounding `x` to as many digits does.
    // The nearest form can lie below a power of two's narrower half, where it reads back as another number: then the shortest one stands.
    let places = shortest.split_once('e').map_or(0, |(mantissa, _)| mantissa.len().saturating_sub(2));
    let even = format!("{:.places$e}", x.abs());
    let sci = if even.parse() == Ok(x.abs()) { even } else { shortest };
    let (mantissa, exp) = sci.split_once('e').expect("LowerExp always emits an exponent");
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    let k = digits.len() as i32;
    // `value = digits × 10^(n − k)`, so n is one past the last integral digit.
    let n = exp.parse::<i32>().expect("LowerExp emits a decimal exponent") + 1;

    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let e = n - 1;
        let sign_e = if e < 0 { '-' } else { '+' };
        if k == 1 { format!("{digits}e{sign_e}{}", e.abs()) } else { format!("{}.{}e{sign_e}{}", &digits[..1], &digits[1..], e.abs()) }
    };
    Ok(format!("{sign}{body}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::excessive_precision)] // the RFC 8785 vector is written as published
    fn ecmascript_layout_matches_rfc_8785_vectors() {
        for (input, want) in [
            (1e21, "1e+21"),
            (1e-7, "1e-7"),
            (0.000001, "0.000001"),
            (333333333.33333329, "333333333.3333333"),
            (5e-324, "5e-324"),
            (1.7976931348623157e308, "1.7976931348623157e+308"),
            (2400000000.0, "2400000000"),
            (-0.0, "0"),
            (-1.5, "-1.5"),
        ] {
            assert_eq!(ecmascript_number(input).as_deref(), Ok(want), "for {input}");
        }
        assert_eq!(ecmascript_number(f64::NAN), Err(HashError::NonFiniteNumber));
        assert_eq!(ecmascript_number(f64::INFINITY), Err(HashError::NonFiniteNumber));
    }
}
