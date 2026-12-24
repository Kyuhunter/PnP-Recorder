//! Audio code checked against ffmpeg as an independent implementation.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use pnp_recorder::flac::{BLOCK, CHANNELS, Encoder, RATE, Reader};
use pnp_recorder::player::{Export, Stretcher};
use pnp_recorder::session::{Session, Track};
use pnp_recorder::vault::{self, Key};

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

fn noise(blocks: usize) -> Vec<i16> {
    let mut seed = 7u32;
    (0..blocks * BLOCK * CHANNELS).map(|_| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 20) as i16
    }).collect()
}

fn encode_all(path: &Path, pcm: &[i16]) {
    let mut encoder = Encoder::create(path).unwrap();
    pcm.chunks(BLOCK * CHANNELS).for_each(|block| encoder.write(block).unwrap());
    encoder.finish().unwrap();
}

fn try_read(path: &Path, start: usize, frames: usize) -> Result<Vec<i16>, String> {
    let mut out = vec![0.0; frames * CHANNELS];
    Reader::open(path, start as u64)?.mix_into(&mut out, 1.0);
    Ok(out.iter().map(|s| (s * 32768.0).round() as i16).collect())
}

#[test]
fn encrypted_audio_needs_the_key_and_is_otherwise_the_same() {
    let folder = std::env::temp_dir().join(format!("pnp-vault-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    let key = Key::generate();
    vault::write_with(key.clone());
    let pcm = noise(100); // 5 seconds
    let (plain, sealed) = (folder.join("a.flac"), folder.join("a.pnpa"));
    encode_all(&plain, &pcm);
    encode_all(&sealed, &pcm);
    assert!(try_read(&sealed, 0, 100 * BLOCK).unwrap() == pcm);
    for start in [1, 47_999, 48_000, 123_456] {
        assert!(try_read(&sealed, start, 5000).unwrap() == pcm[start * CHANNELS..][..5000 * CHANNELS], "{start}");
    }
    let bytes = fs::read(&sealed).unwrap();
    assert!(!bytes.windows(4).any(|w| w == b"fLaC"));
    let ffmpeg = |path: &Path| Command::new("ffmpeg").args(["-v", "quiet", "-i"]).arg(path).args(["-f", "null", "-"])
        .status().unwrap().success();
    assert!(ffmpeg(&plain) && !ffmpeg(&sealed));

    // A crash costs at most the last second.
    fs::write(folder.join("cut.pnpa"), &bytes[..bytes.len() - 10]).unwrap();
    assert!(try_read(&folder.join("cut.pnpa"), 0, 4 * 48_000).unwrap() == pcm[..4 * 48_000 * CHANNELS]);
    let mut unfinished = Encoder::create(&folder.join("crash.pnpa")).unwrap();
    pcm.chunks(BLOCK * CHANNELS).take(50).for_each(|block| unfinished.write(block).unwrap());
    drop(unfinished);
    assert!(try_read(&folder.join("crash.pnpa"), 0, 2 * 48_000).unwrap() == pcm[..2 * 48_000 * CHANNELS]);

    // Changes are noticed.
    let mut changed = bytes.clone();
    changed[32 + 28 + 5] ^= 1; // in the first record
    fs::write(folder.join("changed.pnpa"), changed).unwrap();
    assert!(try_read(&folder.join("changed.pnpa"), 0, 10).is_err());

    // Both ways, and existing files are never overwritten.
    let (back, again) = (folder.join("back.flac"), folder.join("again.pnpa"));
    vault::convert(&sealed, &back).unwrap();
    assert!(fs::read(&back).unwrap() == fs::read(&plain).unwrap());
    vault::convert(&plain, &again).unwrap();
    assert!(try_read(&again, 0, 100 * BLOCK).unwrap() == pcm);
    vault::convert(&plain, &again).unwrap(); // already there
    fs::write(&back, "something else").unwrap();
    assert!(vault::convert(&sealed, &back).is_err() && fs::read(&back).unwrap() == b"something else");

    let text = key.recovery();
    assert_eq!((text.len(), text.split('-').count()), (69, 14));
    assert!(Key::from_recovery(&format!(" {} ", text.to_lowercase().replace('-', " "))) == Some(key));
    let typo = if text.starts_with('A') { "B" } else { "A" }.to_owned() + &text[1..];
    assert!(Key::from_recovery(&typo).is_none() && Key::from_recovery("").is_none());
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_key_that_is_missing_is_reported() {
    let path = std::env::temp_dir().join(format!("pnp-nokey-{}.pnpa", std::process::id()));
    fs::write(&path, [b"PNPAUD01".as_slice(), &[9; 24], &[0; 100]].concat()).unwrap();
    let error = try_read(&path, 0, 10).unwrap_err();
    assert!(error.contains("recovery key"), "{error}");
    assert!(!vault::is_ready(&"09".repeat(8)));
    fs::remove_file(path).unwrap();
}

#[test]
fn exports_mix_plain_and_encrypted_tracks() {
    let library = std::env::temp_dir().join(format!("pnp-export-{}", std::process::id()));
    let _ = fs::remove_dir_all(&library);
    vault::write_with(Key::generate());
    let mut session = Session::create(&library, "Mix", None).unwrap();
    let tone = |pitch: f64| -> Vec<i16> {
        (0..40 * BLOCK * CHANNELS).map(|i| (((i / 2) as f64 * pitch * std::f64::consts::TAU / 48000.0).sin() * 6000.0) as i16).collect()
    };
    let tracks = [("1.pnpa", tone(300.0), 1.0, false), ("2.flac", tone(500.0), 0.5, false), ("3.pnpa", tone(900.0), 1.0, true)];
    for (file, pcm, volume, muted) in &tracks {
        encode_all(&session.folder.join(file), pcm);
        session.tracks.push(Track { volume: *volume, muted: *muted, ..Track::new("A", (*file).into(), String::new()) });
    }
    session.duration = Some(2.0);
    let target = library.join("mix.flac");
    let export = Export::start(&session, &target).unwrap();
    let result = loop {
        if let Some(result) = export.result() { break result }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert_eq!((result.as_str(), export.progress()), ("", 1.0));
    let decoded = Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(&target).args(["-f", "f32le", "-"]).output().unwrap().stdout;
    let mix: Vec<f32> = decoded.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
    assert_eq!(mix.len(), 40 * BLOCK * CHANNELS);
    // The limiter may delay the sound a little, so compare levels, not samples.
    let level = |samples: &mut dyn Iterator<Item = f64>| { let (sum, n) = samples.fold((0.0, 0), |(s, n), x| (s + x * x, n + 1)); (sum / f64::from(n)).sqrt() };
    let expected = level(&mut tracks[0].1.iter().zip(&tracks[1].1).map(|(a, b)| (f64::from(*a) + f64::from(*b) / 2.0) / 32768.0));
    let actual = level(&mut mix.iter().map(|s| f64::from(*s)));
    assert!((actual / expected - 1.0).abs() < 0.02, "{actual} instead of {expected}");
    fs::remove_dir_all(library).unwrap();
}
