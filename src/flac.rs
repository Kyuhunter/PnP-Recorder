//! A small FLAC encoder for one stream format (48 kHz, 16-bit, stereo) and a
//! seekable reader. Encoding here instead of in an ffmpeg process per track is
//! the app's largest memory saving.

use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

use symphonia::core::codecs::audio::AudioDecoder;
use symphonia::core::errors::Error;
use symphonia::core::formats::{FormatReader, SeekMode, SeekTo, TrackType, probe::Hint};
use symphonia::core::io::MediaSourceStream;

use crate::vault::{self, SealedWriter};

pub const RATE: usize = 48_000;
pub const CHANNELS: usize = 2;
/// Frames per block: 50 ms, which is also the waveform resolution.
pub const BLOCK: usize = 2400;
pub const BLOCKS_PER_SEC: usize = RATE / BLOCK;

const MAX_PARTITION_ORDER: usize = 5; // 2400 / 32 = 75 samples
const FLUSH_EVERY: u64 = BLOCKS_PER_SEC as u64;

#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    pending: u64,
    count: u32,
}

impl BitWriter {
    fn put(&mut self, value: u32, bits: u32) {
        debug_assert!(bits <= 32);
        let mask = if bits == 32 { u32::MAX } else { (1 << bits) - 1 };
        self.pending = (self.pending << bits) | u64::from(value & mask);
        self.count += bits;
        while self.count >= 8 {
            self.count -= 8;
            self.bytes.push((self.pending >> self.count) as u8);
        }
    }

    fn rice(&mut self, value: u32, parameter: u32) {
        let mut zeros = value >> parameter;
        while zeros >= 32 {
            self.put(0, 32);
            zeros -= 32;
        }
        self.put(1, zeros + 1);
        self.put(value, parameter);
    }

    fn align(&mut self) {
        if self.count > 0 {
            self.put(0, 8 - self.count);
        }
    }
}

fn crc8(data: &[u8]) -> u8 {
    data.iter().fold(0, |crc, byte| {
        (0..8).fold(crc ^ byte, |c, _| if c & 0x80 != 0 { (c << 1) ^ 0x07 } else { c << 1 })
    })
}

const CRC16: [u16; 256] = {
    let mut table = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = (i as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x8005 } else { crc << 1 };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

fn crc16(data: &[u8]) -> u16 {
    data.iter().fold(0, |crc, byte| (crc << 8) ^ CRC16[((crc >> 8) as u8 ^ byte) as usize])
}

/// How to store one channel of a block, and what it costs in bits.
enum Plan {
    Constant,
    Verbatim,
    Fixed { order: usize, residual: Vec<u32>, partition_order: usize, parameters: Vec<u32> },
}

struct Channel {
    samples: Vec<i32>,
    bits: u32,
    plan: Plan,
    cost: u64,
}

fn residual_at(s: &[i32], i: usize, order: usize) -> i32 {
    match order {
        0 => s[i],
        1 => s[i] - s[i - 1],
        2 => s[i] - 2 * s[i - 1] + s[i - 2],
        3 => s[i] - 3 * s[i - 1] + 3 * s[i - 2] - s[i - 3],
        _ => s[i] - 4 * s[i - 1] + 6 * s[i - 2] - 4 * s[i - 3] + s[i - 4],
    }
}

fn best_parameter(sum: u64, count: usize) -> (u32, u64) {
    (0..=14)
        .map(|k| (k, count as u64 * u64::from(k + 1) + (sum >> k)))
        .min_by_key(|(_, cost)| *cost)
        .unwrap()
}

impl Channel {
    fn new(samples: Vec<i32>, bits: u32) -> Self {
        if samples.iter().all(|s| *s == samples[0]) {
            return Self { samples, bits, plan: Plan::Constant, cost: u64::from(bits) };
        }
        let order = (0..=4)
            .min_by_key(|order| {
                (4..samples.len())
                    .map(|i| u64::from(residual_at(&samples, i, *order).unsigned_abs()))
                    .sum::<u64>()
            })
            .unwrap();
        let residual: Vec<u32> = (order..samples.len())
            .map(|i| residual_at(&samples, i, order))
            .map(|r| ((r << 1) ^ (r >> 31)) as u32) // interleave signs
            .collect();

        let mut best: Option<(u64, usize, Vec<u32>)> = None;
        for partition_order in 0..=MAX_PARTITION_ORDER {
            let mut cost = 0;
            let mut parameters = Vec::with_capacity(1 << partition_order);
            for part in partitions(&residual, samples.len(), order, partition_order) {
                let sum = part.iter().map(|r| u64::from(*r)).sum();
                let (parameter, bits) = best_parameter(sum, part.len());
                parameters.push(parameter);
                cost += bits + 4;
            }
            if best.as_ref().is_none_or(|(c, ..)| cost < *c) {
                best = Some((cost, partition_order, parameters));
            }
        }
        let (cost, partition_order, parameters) = best.unwrap();
        let cost = cost + order as u64 * u64::from(bits) + 6;
        let verbatim = samples.len() as u64 * u64::from(bits);
        if cost >= verbatim {
            return Self { samples, bits, plan: Plan::Verbatim, cost: verbatim };
        }
        let plan = Plan::Fixed { order, residual, partition_order, parameters };
        Self { samples, bits, plan, cost }
    }

    fn write(&self, out: &mut BitWriter) {
        match &self.plan {
            Plan::Constant => {
                out.put(0, 8);
                out.put(self.samples[0] as u32, self.bits);
            }
            Plan::Verbatim => {
                out.put(1 << 1, 8);
                self.samples.iter().for_each(|s| out.put(*s as u32, self.bits));
            }
            Plan::Fixed { order, residual, partition_order, parameters } => {
                out.put((8 + *order as u32) << 1, 8);
                self.samples[..*order].iter().for_each(|s| out.put(*s as u32, self.bits));
                out.put(0, 2); // 4-bit Rice parameters
                out.put(*partition_order as u32, 4);
                let parts = partitions(residual, self.samples.len(), *order, *partition_order);
                for (part, parameter) in parts.zip(parameters) {
                    out.put(*parameter, 4);
                    part.iter().for_each(|r| out.rice(*r, *parameter));
                }
            }
        }
    }
}

/// Split a residual into equal partitions; the first is short by the warm-up.
fn partitions(residual: &[u32], block: usize, order: usize, partition_order: usize)
    -> impl Iterator<Item = &[u32]> {
    let size = block >> partition_order;
    (0..1usize << partition_order)
        .map(move |i| &residual[(i * size).saturating_sub(order)..(i + 1) * size - order])
}

enum Output {
    Plain(BufWriter<File>),
    Encrypted(SealedWriter),
}

impl Output {
    fn writer(&mut self) -> &mut dyn Write {
        match self {
            Self::Plain(file) => file,
            Self::Encrypted(file) => file,
        }
    }
}

pub struct Encoder {
    file: Output,
    blocks: u64,
}

impl Encoder {
    /// The path's extension decides whether the file will be encrypted.
    pub fn create(path: &Path) -> io::Result<Self> {
        let mut file = if path.extension().is_some_and(|e| e == vault::EXTENSION) {
            Output::Encrypted(SealedWriter::create(path)?)
        } else {
            Output::Plain(BufWriter::new(File::create(path)?))
        };
        file.writer().write_all(&header(0))?; // length 0 means "unknown", valid after a crash
        file.writer().flush()?;
        Ok(Self { file, blocks: 0 })
    }

    /// Append one block of interleaved stereo samples.
    pub fn write(&mut self, pcm: &[i16]) -> io::Result<()> {
        assert_eq!(pcm.len(), BLOCK * CHANNELS);
        let pick = |f: fn(i32, i32) -> i32| -> Vec<i32> {
            pcm.as_chunks::<2>().0.iter().map(|[l, r]| f(i32::from(*l), i32::from(*r))).collect()
        };
        let left = Channel::new(pick(|l, _| l), 16);
        let right = Channel::new(pick(|_, r| r), 16);
        let mid = Channel::new(pick(|l, r| (l + r) >> 1), 16);
        let side = Channel::new(pick(|l, r| l - r), 17);
        let layouts = [(1, &left, &right), (8, &left, &side), (9, &side, &right), (10, &mid, &side)];
        let (code, first, second) =
            layouts.into_iter().min_by_key(|(_, a, b)| a.cost + b.cost).unwrap();

        let mut out = BitWriter::default();
        out.put(0xFFF8, 16); // sync, fixed block size
        out.put(0x7A, 8); // 16-bit block size follows, 48 kHz
        out.put(code << 4 | 0x8, 8); // 16 bits per sample
        put_utf8(&mut out, self.blocks as u32);
        out.put(BLOCK as u32 - 1, 16);
        out.put(u32::from(crc8(&out.bytes)), 8);
        first.write(&mut out);
        second.write(&mut out);
        out.align();
        out.put(u32::from(crc16(&out.bytes)), 16);
        self.file.writer().write_all(&out.bytes)?;
        self.blocks += 1;
        if self.blocks.is_multiple_of(FLUSH_EVERY) {
            self.file.writer().flush()?;
        }
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<()> {
        let header = header(self.blocks * BLOCK as u64);
        match &mut self.file {
            Output::Plain(file) => {
                file.seek(SeekFrom::Start(0))?;
                file.write_all(&header)?;
                file.flush()
            }
            Output::Encrypted(file) => file.replace_first(&header),
        }
    }
}

fn header(frames: u64) -> Vec<u8> {
    let mut out = BitWriter::default();
    out.bytes.extend(b"fLaC");
    out.put(0x80, 8); // STREAMINFO is the last metadata block
    out.put(34, 24);
    out.put(BLOCK as u32, 16);
    out.put(BLOCK as u32, 16);
    out.put(0, 24); // unknown frame sizes
    out.put(0, 24);
    out.put(RATE as u32, 20);
    out.put(CHANNELS as u32 - 1, 3);
    out.put(15, 5);
    out.put((frames >> 32) as u32, 4);
    out.put(frames as u32, 32);
    out.bytes.extend([0; 16]); // no checksum of the audio
    out.bytes
}

/// FLAC numbers frames with UTF-8's variable-length scheme.
fn put_utf8(out: &mut BitWriter, value: u32) {
    if value < 0x80 {
        return out.put(value, 8);
    }
    let extra = (1..6).find(|n| value < 1 << (5 * n + 6)).unwrap_or(5);
    let prefix = 0xFFu32 << (7 - extra) & 0xFF;
    out.put(prefix | value >> (6 * extra), 8);
    for i in (0..extra).rev() {
        out.put(0x80 | value >> (6 * i) & 0x3F, 8);
    }
}

/// Reads interleaved stereo samples from any point in a FLAC file.
pub struct Reader {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    samples: Vec<f32>,
    used: usize,
    done: bool,
}

impl Reader {
    pub fn open(path: &Path, start: u64) -> Result<Self, String> {
        let describe = |e: Error| format!("Can't read {}: {e}", path.display());
        let file = vault::open(path).map_err(|e| format!("Can't read {}: {e}", path.display()))?;
        let stream = MediaSourceStream::new(file, Default::default());
        let mut hint = Hint::new();
        hint.with_extension("flac");
        let format = symphonia::default::get_probe()
            .probe(&hint, stream, Default::default(), Default::default())
            .map_err(describe)?;
        let track = format.default_track(TrackType::Audio).ok_or("No audio track")?;
        let id = track.id;
        let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or("No audio track")?;
        if params.sample_rate != Some(RATE as u32)
            || params.channels.as_ref().map(|c| c.count()) != Some(CHANNELS) {
            return Err(format!("{} is not 48 kHz stereo", path.display()));
        }
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(params, &Default::default())
            .map_err(describe)?;
        let mut reader = Self { decoder, format, samples: Vec::new(), used: 0, done: false };
        if start > 0 {
            let to = SeekTo::Timestamp { ts: (start as i64).into(), track_id: id };
            match reader.format.seek(SeekMode::Accurate, to) {
                Ok(seeked) => {
                    reader.decoder.reset();
                    let mut skip = (start as i64 - seeked.actual_ts.get()).max(0) as usize * CHANNELS;
                    while skip > 0 && reader.refill() {
                        reader.used = skip.min(reader.samples.len());
                        skip -= reader.used;
                    }
                }
                Err(_) => reader.done = true, // past the end of this track
            }
        }
        Ok(reader)
    }

    fn refill(&mut self) -> bool {
        while !self.done {
            match self.format.next_packet() {
                Ok(Some(packet)) => {
                    if let Ok(audio) = self.decoder.decode(&packet) {
                        audio.copy_to_vec_interleaved(&mut self.samples);
                        self.used = 0;
                        return true;
                    } // else: a damaged block, skip it
                }
                Ok(None) | Err(_) => self.done = true,
            }
        }
        false
    }

    /// Mix samples into `out`. Past the end this adds nothing.
    pub fn mix_into(&mut self, out: &mut [f32], gain: f32) {
        let mut filled = 0;
        while filled < out.len() {
            if self.used == self.samples.len() && !self.refill() {
                return;
            }
            let count = (out.len() - filled).min(self.samples.len() - self.used);
            let input = &self.samples[self.used..self.used + count];
            out[filled..filled + count].iter_mut().zip(input).for_each(|(o, s)| *o += s * gain);
            filled += count;
            self.used += count;
        }
    }
}
