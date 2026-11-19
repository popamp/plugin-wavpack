//! The blocks of a WavPack file, read as the decoder takes them: a packet
//! is the blocks of one stretch of samples (one per channel pair), header
//! and all. A seek finds its block by bisecting the file, so it costs a
//! few reads however long the file is.

use std::io::{self, Read, Seek, SeekFrom};

pub const HEADER_LEN: usize = 32;
const INITIAL_BLOCK: u32 = 0x800;
const FINAL_BLOCK: u32 = 0x1000;
/// Blocks larger than this are taken for noise that looks like a header.
const MAX_BLOCK: u64 = 1 << 24;
/// How far ahead of a guess a seek looks for the next block.
const SYNC_WINDOW: usize = 1 << 20;
/// Below this span the seek walks from block to block.
const WALK_SPAN: u64 = 1 << 16;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Header {
    /// The first sample of the block.
    pub index: u64,
    /// Samples per channel; none in a block of metadata only.
    pub samples: u32,
    pub flags: u32,
    /// The whole block, header included.
    pub len: u64,
}

impl Header {
    /// A header as WavPack 4 writes it, or none.
    pub fn parse(b: &[u8]) -> Option<Header> {
        let u32_at = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        if b.len() < HEADER_LEN || &b[..4] != b"wvpk" {
            return None;
        }
        let version = u16::from_le_bytes([b[8], b[9]]);
        let len = u64::from(u32_at(4)) + 8;
        if !(0x402..=0x410).contains(&version) || !(HEADER_LEN as u64..=MAX_BLOCK).contains(&len) {
            return None;
        }
        let index = (u64::from(b[10]) << 32) | u64::from(u32_at(16));
        Some(Header { index, samples: u32_at(20), flags: u32_at(24), len })
    }

    /// The first block of a packet with audio in it: where a seek may land.
    fn starts_audio(&self) -> bool {
        self.samples > 0 && self.flags & INITIAL_BLOCK != 0
    }
}

/// A packet: its first sample, its samples per channel, its blocks.
pub type Packet = (u64, u32, Vec<u8>);

pub struct Blocks<R> {
    r: R,
    size: u64,
    /// Where the next block begins.
    pos: u64,
}

impl<R: Read + Seek> Blocks<R> {
    pub fn new(r: R, size: u64) -> Blocks<R> {
        Blocks { r, size, pos: 0 }
    }

    /// The next packet; none at the end of the audio.
    pub fn next_packet(&mut self) -> io::Result<Option<Packet>> {
        let mut packet: Option<Packet> = None;
        loop {
            let Some(header) = self.header_at(self.pos)? else {
                return Ok(packet);
            };
            let block = self.read_at(self.pos, header.len as usize)?;
            self.pos += header.len;
            if header.samples == 0 {
                continue;
            }
            let (_, _, data) = packet.get_or_insert_with(|| (header.index, header.samples, Vec::new()));
            data.extend(block);
            if header.flags & FINAL_BLOCK != 0 {
                return Ok(packet);
            }
        }
    }

    /// Goes to the packet that holds `sample` (or the last one); answers
    /// that packet's first sample.
    pub fn seek(&mut self, sample: u64) -> io::Result<u64> {
        let first = self.header_at(0)?.ok_or_else(|| io::Error::other("no WavPack block at the start"))?;
        let (mut lo, mut at) = (0, first.index);
        let mut hi = self.size;
        while hi - lo > WALK_SPAN {
            let mid = lo + (hi - lo) / 2;
            match self.sync(mid)? {
                Some((offset, h)) if h.index <= sample => (lo, at) = (offset, h.index),
                _ => hi = mid,
            }
        }
        while let Some((offset, h)) = self.next_start(lo)? {
            if h.index > sample {
                break;
            }
            (lo, at) = (offset, h.index);
        }
        self.pos = lo;
        Ok(at)
    }

    /// The packet start after the block at `offset`, walking block to block.
    fn next_start(&mut self, offset: u64) -> io::Result<Option<(u64, Header)>> {
        let Some(mut h) = self.header_at(offset)? else { return Ok(None) };
        let mut at = offset;
        loop {
            at += h.len;
            match self.header_at(at)? {
                Some(next) if next.starts_audio() => return Ok(Some((at, next))),
                Some(next) => h = next,
                None => return Ok(None),
            }
        }
    }

    /// The first packet start at or after `from`: a header whose block is
    /// followed by another header, or by the end.
    fn sync(&mut self, from: u64) -> io::Result<Option<(u64, Header)>> {
        let len = (self.size.saturating_sub(from) as usize).min(SYNC_WINDOW);
        let window = self.read_at(from, len)?;
        for i in memchr_all(&window, b"wvpk") {
            let offset = from + i as u64;
            let Some(h) = window.get(i..).and_then(Header::parse) else { continue };
            let end = offset + h.len;
            if h.starts_audio() && (end >= self.size || self.header_at(end)?.is_some() || self.trailer_at(end)?) {
                return Ok(Some((offset, h)));
            }
        }
        Ok(None)
    }

    fn header_at(&mut self, at: u64) -> io::Result<Option<Header>> {
        if at + HEADER_LEN as u64 > self.size {
            return Ok(None);
        }
        Ok(Header::parse(&self.read_at(at, HEADER_LEN)?))
    }

    /// A tag after the last block.
    fn trailer_at(&mut self, at: u64) -> io::Result<bool> {
        if at + 4 > self.size {
            return Ok(false);
        }
        let b = self.read_at(at, 4)?;
        Ok(&b == b"APET" || &b[..3] == b"TAG" || &b[..3] == b"ID3")
    }

    fn read_at(&mut self, at: u64, len: usize) -> io::Result<Vec<u8>> {
        self.r.seek(SeekFrom::Start(at))?;
        let mut buf = vec![0; len];
        self.r.read_exact(&mut buf)?;
        Ok(buf)
    }
}

/// Where `needle` starts in `hay`.
fn memchr_all<'a>(hay: &'a [u8], needle: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    hay.windows(needle.len()).enumerate().filter(move |(_, w)| *w == needle).map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A block of `samples` from sample `index`, `body` bytes after its header.
    fn block(index: u64, samples: u32, flags: u32, body: &[u8]) -> Vec<u8> {
        let mut b = b"wvpk".to_vec();
        b.extend((body.len() as u32 + 24).to_le_bytes());
        b.extend(0x410u16.to_le_bytes());
        b.extend([(index >> 32) as u8, 0]);
        b.extend(0u32.to_le_bytes());
        b.extend((index as u32).to_le_bytes());
        b.extend(samples.to_le_bytes());
        b.extend(flags.to_le_bytes());
        b.extend(0u32.to_le_bytes());
        b.extend(body);
        b
    }

    /// A stereo file of `count` packets of 1000 samples, each two blocks,
    /// with a metadata block and bodies that hold a false header.
    fn file(count: u64) -> Vec<u8> {
        let mut f = Vec::new();
        for p in 0..count {
            let fake = block(p * 1000 + 7, 1000, INITIAL_BLOCK, &[]);
            let body: Vec<u8> = fake.iter().copied().chain((0..20_000u32).map(|i| (i % 251) as u8)).collect();
            f.extend(block(p * 1000, 1000, INITIAL_BLOCK, &body));
            f.extend(block(p * 1000, 1000, FINAL_BLOCK, &[p as u8; 100]));
            if p == 3 {
                f.extend(block(0, 0, 0, b"meta"));
            }
        }
        f.extend(b"APETAGEX and the rest of a tag");
        f
    }

    fn blocks(f: Vec<u8>) -> Blocks<Cursor<Vec<u8>>> {
        let size = f.len() as u64;
        Blocks::new(Cursor::new(f), size)
    }

    #[test]
    fn a_packet_is_the_blocks_of_its_samples() {
        let mut b = blocks(file(5));
        let mut starts = Vec::new();
        while let Some((index, samples, data)) = b.next_packet().unwrap() {
            assert_eq!((samples, data.len()), (1000, 2 * HEADER_LEN + HEADER_LEN + 20_000 + 100));
            assert_eq!(data[data.len() - 1], (index / 1000) as u8, "the second block is its own");
            starts.push(index);
        }
        assert_eq!(starts, [0, 1000, 2000, 3000, 4000], "the metadata block and the tag are passed over");
    }

    #[test]
    fn a_seek_lands_on_the_packet_that_holds_the_sample() {
        let mut b = blocks(file(40));
        for (sample, want) in [(0, 0), (999, 0), (1000, 1000), (17_500, 17_000), (39_999, 39_000), (1 << 40, 39_000)] {
            assert_eq!(b.seek(sample).unwrap(), want, "sample {sample}");
            assert_eq!(b.next_packet().unwrap().unwrap().0, want, "sample {sample}: the next packet");
        }
    }

    #[test]
    fn a_header_that_is_noise_is_not_one() {
        let good = block(5, 10, INITIAL_BLOCK, &[]);
        assert_eq!(Header::parse(&good), Some(Header { index: 5, samples: 10, flags: INITIAL_BLOCK, len: 32 }));
        let mut old = good.clone();
        old[8] = 0x01;
        let mut huge = good.clone();
        huge[7] = 0x10;
        assert_eq!((Header::parse(&old), Header::parse(&huge), Header::parse(&good[..20])), (None, None, None));
    }
}
