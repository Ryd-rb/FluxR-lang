pub fn mix(a: u64, b: u64, c: u64, d: u64, n: u64) -> Option<u64> {
    let x = a.checked_add(b)?;
    let y = c.checked_add(d)?;
    x.checked_add(y)?.checked_rem(n)
}
