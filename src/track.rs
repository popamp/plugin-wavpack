//! A WavPack file as the player plays it: stereo blocks of 32-bit float
//! samples, a block of the file at a time.

use crate::blocks::Blocks;
use crate::tags;
use popamp_plugin_api::{Stream, TrackMeta};
use std::io::{self, Read, Seek, SeekFrom};
use symphonia_codec_wavpack::{WavPackDecoder, WavPackReader};
use symphonia_core::audio::GenericAudioBufferRef;
use symphonia_core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia_core::codecs::CodecParameters;
use symphonia_core::formats::{FormatOptions, FormatReader};
use symphonia_core::io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions};
use symphonia_core::packet::Packet;
use symphonia_core::units::{Duration, Timestamp};

/// Symphonia's reader names the stream; the blocks are read here, so a
/// seek need not scan the file from its start as that reader does.
pub struct Track {
    blocks: Blocks<MediaSourceStream<'static>>,
    decoder: WavPackDecoder,
    rate: u32,
    /// Samples (per channel) to drop from the next block, after a seek.
    skip: u64,
}

impl Track {
    pub fn open<R: Read + Seek + Send + Sync + 'static>(mut reader: R, size: u64) -> Result<(Track, Stream), String> {
        let items = tags::read(&mut reader);
        let source = Source { inner: reader, size };
        let stream = MediaSourceStream::new(Box::new(source), MediaSourceStreamOptions::default());
        let reader = WavPackReader::try_new(stream, FormatOptions::default()).map_err(|e| format!("not a WavPack file: {e}"))?;
        let track = reader.tracks().first().ok_or("not a WavPack file: no audio")?;
        let Some(CodecParameters::Audio(params)) = &track.codec_params else { return Err("not a WavPack file: no audio".into()) };
        // The decoder hands DSD over as packed bits, not samples.
        if params.bits_per_coded_sample == Some(1) {
            return Err("DSD in WavPack cannot be played".into());
        }
        let decoder = WavPackDecoder::try_new(params, &AudioDecoderOptions::default()).map_err(|e| format!("cannot be played: {e}"))?;
        let rate = params.sample_rate.filter(|&r| r > 0).ok_or("no sample rate")?;
        let channels = params.channels.as_ref().map_or(0, |c| c.count());
        let length_ms = track.num_frames.map(|n| n * 1000 / u64::from(rate));
        let text = |key| tags::get(&items, key).map(String::from);
        let tags = TrackMeta {
            title: text("title"),
            artist: text("artist"),
            album: text("album"),
            year: text("year"),
            genre: text("genre"),
            comment: text("comment"),
            length_ms,
            bitrate_kbps: length_ms.filter(|&ms| ms > 0).map(|ms| (size * 8 / ms) as u32),
            sample_rate: Some(rate),
            channels: u16::try_from(channels).ok().filter(|&c| c > 0),
            codec: Some("WavPack".into()),
            ..TrackMeta::default()
        };
        let stream = Stream { rate, length_ms, seekable: true, tags };
        let mut source = Box::new(reader).into_inner();
        source.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        Ok((Track { blocks: Blocks::new(source, size), decoder, rate, skip: 0 }, stream))
    }

    /// The next block, as stereo samples; empty at the end.
    pub fn next_block(&mut self) -> Result<Vec<f32>, String> {
        loop {
            let Some((index, samples, data)) = self.blocks.next_packet().map_err(|e| e.to_string())? else { return Ok(Vec::new()) };
            let packet = Packet::new(0, Timestamp::new(index as i64), Duration::new(u64::from(samples)), data);
            let block = stereo(&self.decoder.decode(&packet).map_err(|e| e.to_string())?);
            let skip = (self.skip as usize * 2).min(block.len());
            self.skip -= skip as u64 / 2;
            if skip < block.len() {
                return Ok(block[skip..].to_vec());
            }
        }
    }

    /// Goes to `ms`; answers where it landed, to the sample.
    pub fn seek(&mut self, ms: u64) -> Result<u64, String> {
        let rate = u64::from(self.rate);
        let want = ms * rate / 1000;
        let at = self.blocks.seek(want).map_err(|e| e.to_string())?;
        self.decoder.reset();
        self.skip = want.saturating_sub(at);
        Ok(want * 1000 / rate)
    }
}

/// Decoded audio as stereo floats: mono goes to both sides, and of more
/// channels the first two are played. Integers are scaled from 32 bits,
/// which keeps every 16- and 24-bit value exact.
fn stereo(buf: &GenericAudioBufferRef<'_>) -> Vec<f32> {
    let channels = buf.spec().channels().count().max(1);
    let samples: Vec<f32> = if matches!(buf, GenericAudioBufferRef::F32(_)) {
        let mut v = Vec::new();
        buf.copy_to_vec_interleaved(&mut v);
        v
    } else {
        let mut v: Vec<i32> = Vec::new();
        buf.copy_to_vec_interleaved(&mut v);
        v.into_iter().map(|s| s as f32 / 2_147_483_648.0).collect()
    };
    samples.chunks_exact(channels).flat_map(|frame| [frame[0], if channels > 1 { frame[1] } else { frame[0] }]).collect()
}

/// The file as Symphonia reads it.
struct Source<R> {
    inner: R,
    size: u64,
}

impl<R: Read> Read for Source<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

impl<R: Seek> Seek for Source<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

impl<R: Read + Seek + Send + Sync> MediaSource for Source<R> {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;

    fn fixture(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
    }

    fn open(name: &str) -> (Track, Stream) {
        let file = File::open(fixture(name)).unwrap();
        let size = file.metadata().unwrap().len();
        Track::open(file, size).unwrap()
    }

    /// The samples of a reference WAV (PCM or float, little-endian), as stereo floats:
    /// the first two channels.
    fn reference(name: &str) -> Vec<f32> {
        let wav = std::fs::read(fixture(name)).unwrap();
        let channels = u16::from_le_bytes([wav[22], wav[23]]) as usize;
        let width = u16::from_le_bytes([wav[34], wav[35]]) as usize / 8;
        let mut at = 12;
        while &wav[at..at + 4] != b"data" {
            at += 8 + u32::from_le_bytes(wav[at + 4..at + 8].try_into().unwrap()) as usize;
        }
        let len = u32::from_le_bytes(wav[at + 4..at + 8].try_into().unwrap()) as usize;
        let sample = |b: &[u8]| match width {
            2 => i16::from_le_bytes([b[0], b[1]]) as f32 / 32_768.0,
            3 => (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0,
            _ => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        };
        wav[at + 8..at + 8 + len]
            .chunks_exact(width * channels)
            .flat_map(|f| [sample(f), sample(&f[(channels.min(2) - 1) * width..])])
            .collect()
    }

    fn play_all(track: &mut Track) -> Vec<f32> {
        let mut out = Vec::new();
        loop {
            let block = track.next_block().unwrap();
            if block.is_empty() {
                return out;
            }
            out.extend(block);
        }
    }

    #[test]
    fn a_file_plays_as_it_was_before_it_was_packed() {
        for (wv, wav, channels) in [
            ("s16_stereo.wv", "s16_stereo.wav", 2),
            ("s16_stereo_high.wv", "s16_stereo.wav", 2),
            ("s16_mono.wv", "s16_mono.wav", 1),
            ("s24_stereo.wv", "s24_stereo.wav", 2),
            ("f32_stereo.wv", "f32_stereo.wav", 2),
            ("s16_51.wv", "s16_51.wav", 6),
        ] {
            let (mut track, stream) = open(wv);
            assert_eq!(
                (stream.tags.channels, stream.seekable, stream.tags.codec.as_deref()),
                (Some(channels), true, Some("WavPack")),
                "{wv}"
            );
            let out = play_all(&mut track);
            let want = reference(wav);
            assert_eq!(out.len(), want.len(), "{wv}");
            assert!(out == want, "{wv} differs from its WAV");
            assert!(out.iter().any(|s| s.abs() > 0.05), "{wv} is audible");
            let ms = out.len() as u64 / 2 * 1000 / stream.rate as u64;
            assert!(ms.abs_diff(stream.length_ms.unwrap()) <= 1, "{wv}: {ms} ms of {:?}", stream.length_ms);
        }
    }

    #[test]
    fn a_seek_lands_on_its_sample_in_any_block() {
        // The 5.1 file holds each stretch of samples in three blocks.
        for name in ["s16_stereo.wv", "s16_51.wv"] {
            let (mut track, stream) = open(name);
            let all = play_all(&mut track);
            let length = stream.length_ms.unwrap();
            for ms in [0, 1, length / 3, length * 2 / 3, length - 10] {
                let reached = track.seek(ms).unwrap();
                assert!(reached <= ms && ms - reached <= 1, "{name}: {ms} ms reached {reached}: the sample's time, rounded down");
                let rest = play_all(&mut track);
                let from = (ms * stream.rate as u64 / 1000) as usize * 2;
                assert!(rest == all[from..], "{name}: from {ms} ms");
            }
        }
    }

    #[test]
    fn a_tagged_file_names_itself() {
        let mut file = std::fs::read(fixture("s16_stereo.wv")).unwrap();
        file.extend(tags::tests::tag(&[("Title", b"Sine", 0), ("Artist", b"Popamp", 0), ("Year", b"2026", 0)]));
        let size = file.len() as u64;
        let (mut track, stream) = Track::open(std::io::Cursor::new(file), size).unwrap();
        let t = &stream.tags;
        assert_eq!((t.title.as_deref(), t.artist.as_deref(), t.year.as_deref()), (Some("Sine"), Some("Popamp"), Some("2026")));
        assert!(!track.next_block().unwrap().is_empty(), "the tag at the end does not stop it playing");
    }

    #[test]
    fn a_file_that_is_not_wavpack_says_so() {
        let file = File::open(fixture("s16_mono.wav")).unwrap();
        let err = Track::open(file, 1).err().unwrap();
        assert!(err.starts_with("not a WavPack file"), "{err}");
    }
}
