//! Audio code checked against ffmpeg as an independent implementation.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use pnp_recorder::flac::{BLOCK, CHANNELS, Encoder, RATE, Reader};
use pnp_recorder::player::Stretcher;

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("dndrec-{name}-{}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Silence, tones, noise, full-scale clipping and one-sided sound.
fn material(blocks: usize) -> Vec<i16> {
    let mut noise = 1u32;
    (0..blocks * BLOCK).flat_map(|i| {
        noise ^= noise << 13;
        noise ^= noise >> 17;
        noise ^= noise << 5;
        let tone = (i as f32 * 0.0576).sin();
        match i / BLOCK % 6 {
            0 => [0, 0],
            1 => [(tone * 8000.0) as i16; 2],
            2 => [noise as i16, (noise >> 16) as i16],
            3 => if i / 50 % 2 == 0 { [i16::MAX, i16::MIN] } else { [i16::MIN, i16::MAX] },
            4 => [(tone * 12000.0) as i16 + (noise % 64) as i16, 0],
            _ => [(tone * 9000.0) as i16, (tone * 8900.0) as i16 + (noise % 16) as i16],
        }
    }).collect()
}

fn encode(path: &Path, pcm: &[i16], finish: bool) {
    let mut encoder = Encoder::create(path).unwrap();
    pcm.chunks(BLOCK * CHANNELS).for_each(|block| encoder.write(block).unwrap());
    if finish { encoder.finish().unwrap() }
}

fn ffmpeg_decode(path: &Path) -> Vec<i16> {
    let output = Command::new("ffmpeg").args(["-v", "warning", "-err_detect", "explode", "-i"])
        .arg(path).args(["-f", "s16le", "-"]).output().unwrap();
    let complaints = String::from_utf8_lossy(&output.stderr);
    assert!(!complaints.contains("flac"), "{complaints}");
    output.stdout.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect()
}

fn read(path: &Path, start: usize, frames: usize) -> Vec<i16> {
    let mut out = vec![0.0; frames * CHANNELS];
    Reader::open(path, start as u64).unwrap().mix_into(&mut out, 1.0);
    out.iter().map(|s| (s * 32768.0) as i16).collect()
}

#[test]
fn encoding_is_lossless_and_seeking_is_exact() {
    let folder = Folder::new("lossless");
    let path = folder.0.join("a.flac");
    let pcm = material(2400); // two minutes, so frame numbers need several bytes
    encode(&path, &pcm, true);
    assert!(ffmpeg_decode(&path) == pcm, "ffmpeg reads something else");
    for start in [0, 1, 2399, 2400, 123_457, 3_000_001] {
        let expected = &pcm[start * CHANNELS..][..5000 * CHANNELS];
        assert!(read(&path, start, 5000) == expected, "seek to {start}");
    }
    let end = pcm.len() / CHANNELS;
    assert!(read(&path, end + 100, 10).iter().all(|s| *s == 0));
}

#[test]
fn a_file_cut_off_by_a_crash_still_plays() {
    let folder = Folder::new("crash");
    let path = folder.0.join("a.flac");
    let pcm = material(200);
    encode(&path, &pcm, false);
    let length = fs::metadata(&path).unwrap().len();
    fs::File::options().write(true).open(&path).unwrap().set_len(length - 1000).unwrap();
    let start = 100_001;
    assert!(read(&path, start, 5000) == pcm[start * CHANNELS..][..5000 * CHANNELS]);
}

#[test]
fn files_written_by_ffmpeg_can_be_read() {
    let folder = Folder::new("foreign");
    let (raw, path) = (folder.0.join("a.raw"), folder.0.join("a.flac"));
    let pcm = material(200);
    fs::write(&raw, pcm.iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<_>>()).unwrap();
    let status = Command::new("ffmpeg").args(["-v", "error", "-f", "s16le", "-ar", "48000", "-ac", "2", "-i"])
        .arg(&raw).arg(&path).status().unwrap();
    assert!(status.success());
    assert!(read(&path, 77_777, 9000) == pcm[77_777 * CHANNELS..][..9000 * CHANNELS]);
}

#[test]
fn long_silence_costs_almost_nothing() {
    let folder = Folder::new("silence");
    let path = folder.0.join("a.flac");
    encode(&path, &vec![0; RATE * CHANNELS * 60], true);
    assert!(fs::metadata(&path).unwrap().len() < 25_000);
}

#[test]
fn changing_speed_keeps_pitch_and_level() {
    for speed in [0.75, 1.25, 1.5, 2.0] {
        let mut position = 0usize;
        let mut stretcher = Stretcher::new(speed);
        let mut out = Vec::new();
        while out.len() < RATE * CHANNELS * 4 {
            out.extend(stretcher.next(|input| {
                for _ in 0..BLOCK {
                    let s = (position as f32 * 440.0 / RATE as f32 * std::f32::consts::TAU).sin() * 0.5;
                    input.extend([s, s]);
                    position += 1;
                }
            }));
        }
        let left: Vec<f32> = out.chunks(2).skip(RATE / 10).map(|f| f[0]).collect();
        let seconds = left.len() as f32 / RATE as f32;
        let pitch = left.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f32 / seconds;
        let level = (left.iter().map(|s| s * s).sum::<f32>() / left.len() as f32).sqrt();
        assert!((pitch - 440.0).abs() < 4.0, "pitch {pitch} at {speed}");
        assert!((level - 0.3535).abs() < 0.02, "level {level} at {speed}");
        let consumed = position as f64 / (out.len() / 2) as f64;
        assert!((consumed - speed).abs() < 0.05, "ran at {consumed}, wanted {speed}");
    }
}
