//! Qualification-only byte probe. The caller supplies a fixed public message,
//! never a credential-bearing envelope. This does not relax the host protocol.
fn main() {
    use std::io::{BufRead, Read};
    let mut bytes = vec![];
    std::io::stdin()
        .lock()
        .take(4097)
        .read_until(b'\n', &mut bytes)
        .unwrap();
    let value = serde_json::from_slice::<serde_json::Value>(&bytes);
    println!(
        "{}",
        serde_json::json!({"byte_count":bytes.len(),"prefix_hex":bytes.iter().take(8).map(|b|format!("{b:02x}")).collect::<String>(),
        "utf8_valid":std::str::from_utf8(&bytes).is_ok(),"utf8_bom":bytes.starts_with(&[0xef,0xbb,0xbf]),"utf16le_bom":bytes.starts_with(&[0xff,0xfe]),
        "json_valid":value.is_ok(),"request_id":value.ok().and_then(|v|v.get("request_id").cloned())})
    );
}
