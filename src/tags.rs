//! The APEv2 tag WavPack keeps at the end of the file (before an ID3v1
//! tag, if there is one): keys and UTF-8 values.

use std::io::{Read, Seek, SeekFrom};

/// Tags larger than this are not read.
const MAX_TAG: u64 = 16 << 20;

/// The tag's text items, keys as written; none if the file has no tag
/// or a broken one.
pub fn read(r: &mut (impl Read + Seek)) -> Vec<(String, String)> {
    let items = items(r).unwrap_or_default();
    let _ = r.seek(SeekFrom::Start(0));
    items
}

/// The value of `key` (in any case), trimmed; none if blank.
pub fn get<'a>(items: &'a [(String, String)], key: &str) -> Option<&'a str> {
    items.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v.trim()).filter(|v| !v.is_empty())
}

fn items(r: &mut (impl Read + Seek)) -> Option<Vec<(String, String)>> {
    let (at, footer) = footer(r)?;
    let (size, count) = (u64::from(u32_le(&footer, 12)?), u32_le(&footer, 16)?);
    if !(32..=MAX_TAG).contains(&size) || size - 32 > at {
        return None;
    }
    r.seek(SeekFrom::Start(at + 32 - size)).ok()?;
    parse_items(&read_exact(r, size - 32)?, count)
}

/// Where the tag's footer is, and the footer.
fn footer(r: &mut (impl Read + Seek)) -> Option<(u64, Vec<u8>)> {
    let len = r.seek(SeekFrom::End(0)).ok()?;
    [32u64, 160].into_iter().filter(|back| *back <= len).find_map(|back| {
        r.seek(SeekFrom::Start(len - back)).ok()?;
        let f = read_exact(r, 32)?;
        (&f[..8] == b"APETAGEX").then_some((len - back, f))
    })
}

/// Each item: value length, flags, the key ending in a zero, the value.
/// Binary items (flags bits 1-2 set to 1: cover art) are left out.
fn parse_items(b: &[u8], count: u32) -> Option<Vec<(String, String)>> {
    let mut items = Vec::new();
    let mut i = 0;
    for _ in 0..count {
        let value_len = u32_le(b, i)? as usize;
        let flags = u32_le(b, i + 4)?;
        let key_end = i + 8 + b.get(i + 8..)?.iter().position(|&c| c == 0)?;
        let value = b.get(key_end + 1..key_end + 1 + value_len)?;
        if (flags >> 1) & 3 == 0 {
            items.push((String::from_utf8_lossy(&b[i + 8..key_end]).into_owned(), String::from_utf8_lossy(value).into_owned()));
        }
        i = key_end + 1 + value_len;
    }
    Some(items)
}

fn read_exact(r: &mut impl Read, len: u64) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    r.take(len).read_to_end(&mut buf).ok()?;
    (buf.len() as u64 == len).then_some(buf)
}

fn u32_le(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Cursor;

    /// An APEv2 tag (footer only) holding `items`.
    pub fn tag(items: &[(&str, &[u8], u32)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (key, value, flags) in items {
            body.extend((value.len() as u32).to_le_bytes());
            body.extend(flags.to_le_bytes());
            body.extend(key.as_bytes());
            body.push(0);
            body.extend(*value);
        }
        let mut footer = b"APETAGEX".to_vec();
        footer.extend(2000u32.to_le_bytes());
        footer.extend((body.len() as u32 + 32).to_le_bytes());
        footer.extend((items.len() as u32).to_le_bytes());
        footer.extend([0; 12]);
        body.extend(footer);
        body
    }

    #[test]
    fn the_tag_at_the_end_is_read_and_the_file_rewound() {
        let mut file = b"wvpk and the audio".to_vec();
        file.extend(tag(&[("Title", "Тучи".as_bytes(), 0), ("Cover Art (Front)", b"\x89PNG", 2), ("genre", b" ", 0)]));
        let mut r = Cursor::new(file);
        let items = read(&mut r);
        assert_eq!(get(&items, "TITLE"), Some("Тучи"));
        assert_eq!(get(&items, "Genre"), None, "a blank field is none");
        assert_eq!(items.len(), 2, "the picture is left out");
        assert_eq!(r.position(), 0);
    }

    #[test]
    fn a_tag_before_an_id3v1_tag_is_found() {
        let mut file = b"wvpk".to_vec();
        file.extend(tag(&[("Artist", b"Popamp", 0)]));
        file.extend(b"TAG".iter().chain(&[0; 125]));
        assert_eq!(get(&read(&mut Cursor::new(file)), "artist"), Some("Popamp"));
    }

    #[test]
    fn a_file_without_a_tag_or_with_a_broken_one_has_none() {
        assert!(read(&mut Cursor::new(b"wvpk".to_vec())).is_empty());
        let mut broken = tag(&[("Title", b"x", 0)]);
        let len = broken.len();
        broken[len - 20..len - 16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(read(&mut Cursor::new(broken)).is_empty());
    }
}
