//! LDAP 訊息的編碼（BER 裡用得到的部分）

pub const SEQUENCE: u8 = 0x30;
const INTEGER: u8 = 0x02;
const OCTETS: u8 = 0x04;
pub const ENUMERATED: u8 = 0x0a;

pub fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    match body.len() {
        short @ 0..128 => out.push(short as u8),
        long => {
            let bytes = long.to_be_bytes();
            let bytes = &bytes[bytes.iter().position(|byte| *byte != 0).unwrap_or(0)..];
            out.push(0x80 | bytes.len() as u8);
            out.extend_from_slice(bytes);
        }
    }
    out.extend_from_slice(body);
    out
}

pub fn wrap(tag: u8, items: &[Vec<u8>]) -> Vec<u8> {
    tlv(tag, &items.concat())
}

pub fn octets(value: &[u8]) -> Vec<u8> {
    tlv(OCTETS, value)
}

/// 只用在小的正數
pub fn number(tag: u8, value: u16) -> Vec<u8> {
    let bytes = [0, (value >> 8) as u8, value as u8];
    let start = (0..2).find(|i| bytes[*i] != 0 || bytes[i + 1] >= 128).unwrap_or(2);
    tlv(tag, &bytes[start..])
}

pub fn integer(value: u16) -> Vec<u8> {
    number(INTEGER, value)
}

/// 長度欄：回傳長度與這個欄位佔的位元組數
pub fn length(bytes: &[u8]) -> Option<(usize, usize)> {
    let first = *bytes.first()?;
    if first < 128 {
        return Some((usize::from(first), 1));
    }
    let count = usize::from(first & 127);
    if !(1..=4).contains(&count) {
        return None;
    }
    let value = bytes.get(1..=count)?.iter().fold(0, |value, byte| value << 8 | usize::from(*byte));
    Some((value, count + 1))
}

/// 依序讀出一層裡的項目；格式不對就回 None
pub struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    pub fn next(&mut self) -> Option<(u8, &'a [u8])> {
        let (tag, rest) = self.0.split_first()?;
        let (size, used) = length(rest)?;
        let body = rest.get(used..used.checked_add(size)?)?;
        self.0 = &rest[used + size..];
        Some((*tag, body))
    }

    pub fn expect(&mut self, tag: u8) -> Option<&'a [u8]> {
        self.next().filter(|(found, _)| *found == tag).map(|(_, body)| body)
    }

    pub fn octets(&mut self) -> Option<&'a [u8]> {
        self.expect(OCTETS)
    }

    pub fn number(&mut self, tag: u8) -> Option<u32> {
        let body = self.expect(tag).filter(|body| (1..=4).contains(&body.len()))?;
        Some(body.iter().fold(0, |value, byte| value << 8 | u32::from(*byte)))
    }

    pub fn integer(&mut self) -> Option<u32> {
        self.number(INTEGER)
    }
}
