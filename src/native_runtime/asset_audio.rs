//! Bounded profile checks before handing audio headers to audrey/lewton.
type Result<T> = std::result::Result<T, String>;
pub(super) struct Profile {
    pub frames: u64,
    pub channels: u32,
    pub rate: u32,
}
struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
}
impl Bits<'_> {
    fn read(&mut self, n: usize) -> Result<u32> {
        if n > 32
            || self
                .at
                .checked_add(n)
                .is_none_or(|end| end > self.bytes.len() * 8)
        {
            return Err("truncated Vorbis setup".into());
        }
        let mut value = 0;
        for bit in 0..n {
            value |= u32::from((self.bytes[self.at / 8] >> (self.at % 8)) & 1) << bit;
            self.at += 1;
        }
        Ok(value)
    }
    fn skip(&mut self, n: usize) -> Result<()> {
        self.at = self
            .at
            .checked_add(n)
            .filter(|end| *end <= self.bytes.len() * 8)
            .ok_or("truncated Vorbis lookup")?;
        Ok(())
    }
}
fn setup(bytes: &[u8]) -> Result<()> {
    let mut bits = Bits { bytes, at: 0 };
    let books = bits.read(8)? + 1;
    if books > 64 {
        return Err("Vorbis codebook count budget".into());
    }
    let mut total_entries = 0;
    let mut total_vectors = 0;
    for _ in 0..books {
        if bits.read(24)? != 0x564342 {
            return Err("Vorbis codebook signature".into());
        }
        let dimensions = bits.read(16)?;
        let entries = bits.read(24)?;
        if dimensions == 0 || dimensions > 32 || entries == 0 || entries > 4096 {
            return Err("Vorbis setup allocation budget".into());
        }
        total_entries += entries;
        let vectors = entries
            .checked_mul(dimensions)
            .ok_or("Vorbis vector overflow")?;
        total_vectors += vectors;
        if dimensions == 0
            || dimensions > 32
            || entries == 0
            || entries > 4096
            || total_entries > 16384
            || total_vectors > 262144
        {
            return Err("Vorbis setup allocation budget".into());
        }
        if bits.read(1)? == 0 {
            let sparse = bits.read(1)? != 0;
            for _ in 0..entries {
                if !sparse || bits.read(1)? != 0 {
                    bits.read(5)?;
                }
            }
        } else {
            let mut length = bits.read(5)? + 1;
            let mut current = 0;
            while current < entries {
                if length > 32 {
                    return Err("Vorbis codeword budget".into());
                }
                let remaining = entries - current;
                let width = 32 - remaining.leading_zeros();
                let n = bits.read(width as usize)?;
                current = current.checked_add(n).ok_or("Vorbis entry overflow")?;
                if current > entries {
                    return Err("Vorbis entry count".into());
                }
                length += 1;
            }
        }
        let lookup = bits.read(4)?;
        if lookup > 2 {
            return Err("Vorbis lookup type".into());
        }
        if lookup != 0 {
            bits.read(32)?;
            bits.read(32)?;
            let value_bits = bits.read(4)? + 1;
            bits.read(1)?;
            let count = if lookup == 2 {
                vectors
            } else {
                let mut value = 1u32;
                while value
                    .checked_add(1)
                    .and_then(|next| next.checked_pow(dimensions))
                    .is_some_and(|v| v <= entries)
                {
                    value += 1;
                }
                value
            };
            bits.skip(count as usize * value_bits as usize)?;
        }
    }
    Ok(())
}
fn comment(bytes: &[u8]) -> Result<()> {
    let mut at = 0;
    let word = |at: &mut usize| -> Result<usize> {
        let n = u32::from_le_bytes(
            bytes
                .get(*at..*at + 4)
                .ok_or("Vorbis comment length")?
                .try_into()
                .unwrap(),
        ) as usize;
        *at += 4;
        Ok(n)
    };
    let vendor = word(&mut at)?;
    at = at
        .checked_add(vendor)
        .filter(|at| *at <= bytes.len())
        .ok_or("Vorbis vendor length")?;
    let count = word(&mut at)?;
    if count > 256 {
        return Err("Vorbis comment count budget".into());
    }
    for _ in 0..count {
        let n = word(&mut at)?;
        at = at
            .checked_add(n)
            .filter(|at| *at <= bytes.len())
            .ok_or("Vorbis comment bounds")?;
    }
    Ok(())
}
pub(super) fn profile(bytes: &[u8]) -> Result<Profile> {
    let result = if bytes.starts_with(b"OggS") {
        let mut at = 0;
        let mut frames = 0;
        let mut serial = None;
        let mut headers = Vec::new();
        let mut packet = Vec::new();
        while at < bytes.len() {
            let header = bytes.get(at..at + 27).ok_or("truncated Ogg page")?;
            if &header[..4] != b"OggS" || header[4] != 0 {
                return Err("invalid Ogg page".into());
            }
            let stream = u32::from_le_bytes(header[14..18].try_into().unwrap());
            if serial.is_some_and(|s| s != stream) {
                return Err("chained Ogg streams exceed profile".into());
            }
            serial = Some(stream);
            let granule = u64::from_le_bytes(header[6..14].try_into().unwrap());
            if granule != u64::MAX {
                frames = frames.max(granule);
            }
            let count = header[26] as usize;
            let lacing = bytes
                .get(at + 27..at + 27 + count)
                .ok_or("truncated Ogg lacing")?;
            let mut data = at + 27 + count;
            for &n in lacing {
                let end = data
                    .checked_add(n as usize)
                    .filter(|end| *end <= bytes.len())
                    .ok_or("truncated Ogg packet")?;
                if headers.len() < 3 {
                    if packet.len() + n as usize > 128 << 10 {
                        return Err("Vorbis header byte budget".into());
                    }
                    packet.extend_from_slice(&bytes[data..end]);
                    if n < 255 {
                        headers.push(std::mem::take(&mut packet));
                    }
                }
                data = end;
            }
            at = data;
        }
        if headers.len() != 3 {
            return Err("missing Vorbis headers".into());
        }
        for (packet, kind) in headers.iter().zip([1u8, 3, 5]) {
            if packet.first() != Some(&kind) || packet.get(1..7) != Some(b"vorbis") {
                return Err("invalid Vorbis header".into());
            }
        }
        let id = &headers[0];
        if id.len() < 30 || id[7..11] != [0; 4] || id[28] & 15 > 13 || id[28] >> 4 > 13 {
            return Err("Vorbis identification profile".into());
        }
        comment(&headers[1][7..])?;
        setup(&headers[2][7..])?;
        Profile {
            frames,
            channels: u32::from(id[11]),
            rate: u32::from_le_bytes(id[12..16].try_into().unwrap()),
        }
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE") {
        let mut at = 12;
        let mut format = None;
        let mut result = None;
        while at + 8 <= bytes.len() {
            let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
            let end = at
                .checked_add(8 + size)
                .filter(|end| *end <= bytes.len())
                .ok_or("truncated WAV chunk")?;
            if &bytes[at..at + 4] == b"fmt " {
                let fmt = bytes.get(at + 8..at + 24).ok_or("truncated WAV format")?;
                let channels = u16::from_le_bytes(fmt[2..4].try_into().unwrap());
                let rate = u32::from_le_bytes(fmt[4..8].try_into().unwrap());
                let align = u16::from_le_bytes(fmt[12..14].try_into().unwrap());
                if align == 0 {
                    return Err("invalid WAV alignment".into());
                }
                format = Some((channels, rate, align));
            }
            if &bytes[at..at + 4] == b"data" {
                let (channels, rate, align) = format.ok_or("WAV format before payload required")?;
                result = Some(Profile {
                    frames: size as u64 / u64::from(align),
                    channels: u32::from(channels),
                    rate,
                });
                break;
            }
            at = end + size % 2;
        }
        result.ok_or("missing WAV payload")?
    } else {
        return Err("only Ogg Vorbis and WAV audio are supported".into());
    };
    if !(1..=2).contains(&result.channels)
        || !(8000..=192000).contains(&result.rate)
        || result.frames > u64::from(result.rate) * 10
    {
        return Err("decoded audio sample budget".into());
    }
    Ok(result)
}
