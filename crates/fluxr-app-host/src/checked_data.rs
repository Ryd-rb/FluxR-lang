//! Bounded data primitives for trusted application bundles. No external schema resolver.
use anyhow::{Context, Result, bail, ensure};
use num_bigint::BigInt;
use num_rational::BigRational;
use num_traits::Zero;
use serde::de::{Deserialize, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::{Value, json};

struct Strict(Value);
struct Json;
impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(Json)
    }
}
impl<'de> Visitor<'de> for Json {
    type Value = Strict;
    fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        out.write_str("JSON without duplicate keys")
    }
    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Strict, M::Error> {
        let mut obj = serde_json::Map::new();
        while let Some(k) = map.next_key::<String>()? {
            if obj.contains_key(&k) {
                return Err(M::Error::custom("Duplicate JSON key"));
            }
            obj.insert(k, map.next_value::<Strict>()?.0);
        }
        Ok(Strict(Value::Object(obj)))
    }
    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Strict, S::Error> {
        let mut out = Vec::new();
        while let Some(v) = seq.next_element::<Strict>()? {
            out.push(v.0);
        }
        Ok(Strict(Value::Array(out)))
    }
    fn visit_unit<E>(self) -> Result<Strict, E> {
        Ok(Strict(Value::Null))
    }
    fn visit_str<E>(self, s: &str) -> Result<Strict, E> {
        Ok(Strict(json!(s)))
    }
    fn visit_bool<E>(self, b: bool) -> Result<Strict, E> {
        Ok(Strict(json!(b)))
    }
    fn visit_i64<E>(self, n: i64) -> Result<Strict, E> {
        Ok(Strict(json!(n)))
    }
    fn visit_u64<E>(self, n: u64) -> Result<Strict, E> {
        Ok(Strict(json!(n)))
    }
    fn visit_f64<E>(self, n: f64) -> Result<Strict, E> {
        Ok(Strict(json!(n)))
    }
}
fn check_numbers(x: &Value, depth: u8) -> Result<()> {
    ensure!(depth <= 48, "JSON depth limit");
    match x {
        Value::Array(a) => {
            for v in a {
                check_numbers(v, depth + 1)?;
            }
        }
        Value::Object(o) => {
            for v in o.values() {
                check_numbers(v, depth + 1)?;
            }
        }
        Value::Number(n) => ensure!(
            n.as_f64()
                .is_some_and(|x| x.is_finite() && x.abs() < 9007199254740992.0),
            "Use exact strings for large numbers"
        ),
        _ => {}
    }
    Ok(())
}
pub fn parse(input: &[u8]) -> Result<Value> {
    ensure!(input.len() <= 1048576, "JSON byte limit");
    let Strict(x) = serde_json::from_slice(input)?;
    check_numbers(&x, 0)?;
    Ok(x)
}
pub(super) fn jcs(x: &Value) -> Result<Value> {
    check_numbers(x, 0)?;
    Ok(Value::String(serde_json_canonicalizer::to_string(x)?))
}
pub(super) fn validate(schema: &str, value: &Value) -> Result<()> {
    let source = parse(schema.as_bytes())?;
    check_numbers(value, 0)?;
    let v = jsonschema::validator_for(&source)?;
    if let Err(e) = v.validate(value) {
        bail!(
            "Schema mismatch at {} ({})",
            e.instance_path(),
            e.schema_path()
        );
    }
    Ok(())
}

fn decimal(s: &str) -> Result<BigInt> {
    let digits = s.strip_prefix('-').unwrap_or(s);
    ensure!(
        (1..=78).contains(&digits.len())
            && digits.bytes().all(|c| c.is_ascii_digit())
            && (digits.len() == 1 || !digits.starts_with('0'))
            && s != "-0",
        "Invalid decimal integer"
    );
    let n: BigInt = s.parse()?;
    ensure!(n.bits() <= 256, "Integer bit limit");
    Ok(n)
}
fn rational(s: &str) -> Result<BigRational> {
    if let Some((n, d)) = s.split_once('/') {
        let den = decimal(d)?;
        ensure!(den > BigInt::zero(), "Invalid denominator");
        Ok(BigRational::new(decimal(n)?, den))
    } else {
        Ok(BigRational::from_integer(decimal(s)?))
    }
}
pub(super) fn exact(op: &str, left: &str, right: &str) -> Result<Value> {
    let a = rational(left)?;
    let b = rational(right)?;
    let out = match op {
        "add" => a + b,
        "sub" => a - b,
        "mul" => a * b,
        "div" => {
            ensure!(!b.is_zero(), "Division by zero");
            a / b
        }
        "mod" => {
            ensure!(
                a.is_integer() && b.is_integer() && b > BigRational::zero(),
                "Expected integers and positive modulus"
            );
            let m = b.to_integer();
            BigRational::from_integer((a.to_integer() % &m + &m) % &m)
        }
        "eq" => return Ok(json!(a == b)),
        "lt" => return Ok(json!(a < b)),
        "le" => return Ok(json!(a <= b)),
        "gt" => return Ok(json!(a > b)),
        "ge" => return Ok(json!(a >= b)),
        _ => bail!("Unknown exact operation"),
    };
    ensure!(
        out.numer().bits() <= 256 && out.denom().bits() <= 256,
        "Rational bit limit"
    );
    Ok(json!(out.to_string()))
}
pub(super) fn clock_us() -> Result<i64> {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    EPOCH
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_micros()
        .try_into()
        .context("Time overflow")
}
#[cfg(windows)]
pub(super) fn memory() -> Result<Value> {
    use windows_sys::Win32::System::{
        ProcessStatus::*, SystemInformation::*, Threading::GetCurrentProcess,
    };
    // SAFETY: both out parameters are live, correctly sized C records. The pseudo-handle is borrowed.
    unsafe {
        let mut stat: MEMORYSTATUSEX = std::mem::zeroed();
        stat.dwLength = std::mem::size_of_val(&stat) as u32;
        let mut proc: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        let size = std::mem::size_of_val(&proc) as u32;
        ensure!(
            GlobalMemoryStatusEx(&mut stat) != 0
                && GetProcessMemoryInfo(GetCurrentProcess(), &mut proc, size) != 0,
            "Memory counters unavailable"
        );
        Ok(
            json!({"available_mib":stat.ullAvailPhys>>20,"total_mib":stat.ullTotalPhys>>20,"peak_mib":proc.PeakWorkingSetSize.div_ceil(1048576)}),
        )
    }
}
#[cfg(not(windows))]
pub(super) fn memory() -> Result<Value> {
    bail!("Windows memory counters unavailable")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checked_json() -> Result<()> {
        assert!(parse(br#"{"a":[{"b":1,"\u0062":2}]}"#).is_err());
        assert!(parse(b"9007199254740992").is_err());
        assert!(parse(b"null null").is_err());
        assert_eq!(jcs(&parse(br#"{"z":0.0,"a":1}"#)?)?, r#"{"a":1,"z":0}"#);
        let schema =
            r#"{"type":"array","uniqueItems":true,"items":{"type":"integer","minimum":2}}"#;
        validate(schema, &json!([2, 3]))?;
        assert!(validate(schema, &json!([2, 2])).is_err());
        assert!(validate(schema, &json!([1])).is_err());
        Ok(())
    }
    #[test]
    fn checked_rational() -> Result<()> {
        assert_eq!(exact("div", "-4", "6")?, "-2/3");
        assert_eq!(exact("add", "1/3", "2/3")?, "1");
        assert_eq!(exact("mod", "-1", "3")?, "2");
        assert!(exact("div", "1", "0").is_err());
        for v in ["+1", "-0", "01", "0/0", "1/-1", "2.0"] {
            assert!(exact("add", v, "0").is_err());
        }
        assert!(exact("mul", &"9".repeat(77), "2").is_err());
        Ok(())
    }
}
