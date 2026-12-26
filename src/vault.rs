//! Encrypts audio, so that a copy of a file is useless without the key. The key
//! is kept in the password store or in 1Password.
//!
//! A file is a header (magic, key id, salt) and records of about a second, each
//! with its length and a random nonce. Every record is authenticated along with
//! the salt and its position, so records can't be swapped or altered unnoticed.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufReader, ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::thread;

use chacha20poly1305::aead::{Aead, OsRng, Payload};
use chacha20poly1305::{AeadCore, KeyInit, XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use symphonia::core::io::MediaSource;

use crate::guard;
use crate::pipewire::command;
use crate::session::Session;

/// The extension of encrypted files. Others are plain FLAC.
pub const EXTENSION: &str = "pnpa";
const MAGIC: &[u8; 8] = b"PNPAUD01";
const SALT: usize = 16;
const HEADER: usize = 8 + 8 + SALT;
const PREFIX: usize = 4 + 24; // length and nonce
const TAG: usize = 16;
const LARGEST: usize = 1 << 24;
const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// Whether to encrypt new recordings, and with which key.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Encryption {
    pub on: bool,
    pub key: String,
    pub store: Store,
}

impl Encryption {
    /// Get the key ready for new recordings, if they are to be encrypted.
    pub fn prepare(&self) -> Result<bool, String> {
        prefer(self.store);
        if self.on {
            write_with(find(&self.key)?);
        }
        Ok(self.on)
    }
}

#[derive(Clone, PartialEq)]
pub struct Key([u8; 32]);

impl Key {
    pub fn generate() -> Self {
        Self(XChaCha20Poly1305::generate_key(&mut OsRng).into())
    }

    fn raw_id(&self) -> [u8; 8] {
        let hash = Sha256::new().chain_update(b"pnp-recorder key id").chain_update(self.0).finalize();
        hash[..8].try_into().unwrap()
    }

    /// Tells keys apart without giving them away.
    pub fn id(&self) -> String {
        hex(&self.raw_id())
    }

    /// The key as text for people to keep, with a checksum against typing errors.
    pub fn recovery(&self) -> String {
        let check = Sha256::digest(self.0);
        let bytes: Vec<u8> = self.0.iter().chain(&check[..3]).copied().collect();
        let letters: Vec<u8> = bytes.chunks(5).flat_map(|chunk| {
            let bits = chunk.iter().fold(0u64, |bits, byte| bits << 8 | u64::from(*byte));
            (0..8).rev().map(move |i| ALPHABET[(bits >> (5 * i) & 31) as usize])
        }).collect();
        letters.chunks(4).map(|group| std::str::from_utf8(group).unwrap()).collect::<Vec<_>>().join("-")
    }

    pub fn from_recovery(text: &str) -> Option<Self> {
        let letters: Vec<u64> = text.to_uppercase().bytes().filter(u8::is_ascii_alphanumeric).map(|c| {
            let c = match c { b'0' => b'O', b'1' => b'I', b'8' => b'B', other => other };
            ALPHABET.iter().position(|a| *a == c).map(|i| i as u64)
        }).collect::<Option<_>>()?;
        if letters.len() != 56 {
            return None;
        }
        let bytes: Vec<u8> = letters.chunks(8).flat_map(|chunk| {
            let bits = chunk.iter().fold(0, |bits, letter| bits << 5 | letter);
            (0..5).rev().map(move |i| (bits >> (8 * i)) as u8)
        }).collect();
        let key: [u8; 32] = bytes[..32].try_into().unwrap();
        (Sha256::digest(key)[..3] == bytes[32..]).then_some(Self(key))
    }

    fn cipher(&self) -> XChaCha20Poly1305 {
        XChaCha20Poly1305::new(&self.0.into())
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// -- keys ---------------------------------------------------------------------

struct Known {
    writing: Option<Key>,
    keys: BTreeMap<String, Key>,
}

static KNOWN: Mutex<Known> = Mutex::new(Known { writing: None, keys: BTreeMap::new() });

/// Make a key known to this program only.
pub fn remember(key: &Key) {
    guard::hide_memory();
    KNOWN.lock().unwrap().keys.insert(key.id(), key.clone());
}

/// Use a key for all encrypted files that are created from now on.
pub fn write_with(key: Key) {
    remember(&key);
    KNOWN.lock().unwrap().writing = Some(key);
}

fn writing_key() -> io::Result<Key> {
    KNOWN.lock().unwrap().writing.clone().ok_or_else(|| io::Error::other("there is no encryption key"))
}

/// The key for new files as text, to pass it on to the bot.
pub fn writing_recovery() -> Option<String> {
    writing_key().ok().map(|key| key.recovery())
}

/// Where keys are kept.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Store {
    /// The system's password store, such as KWallet.
    #[default]
    System,
    OnePassword,
}

/// The one to ask first.
static PREFERRED: Mutex<Store> = Mutex::new(Store::System);

pub fn prefer(store: Store) {
    *PREFERRED.lock().unwrap() = store;
}

impl Store {
    /// Get a key. None if it isn't there.
    fn look_up(self, id: &str) -> Result<Option<Key>, String> {
        let text = match self {
            Self::System => {
                let output = command("secret-tool").arg("lookup").args(attributes(id)).stdout(Stdio::piped()).output();
                output.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
            }
            Self::OnePassword => {
                match one_password(&["item", "get", &item_title(id), "--format", "json", "--reveal"], "") {
                    Ok(json) => item_password(&json).unwrap_or_default(),
                    Err(error) if error.contains("isn't an item") => return Ok(None),
                    Err(error) => return Err(error),
                }
            }
        };
        Ok(Key::from_recovery(&text).filter(|key| key.id() == id))
    }

    /// Keep a key, and make sure that it's really there.
    pub fn keep(self, key: &Key) -> Result<(), String> {
        let id = key.id();
        if self.look_up(&id)?.is_none() {
            match self {
                Self::System => {
                    let mut child = command("secret-tool").args(["store", "--label=PnP Recorder audio encryption key"])
                        .args(attributes(&id)).stdin(Stdio::piped()).spawn()
                        .map_err(|e| format!("Can't run secret-tool: {e}"))?;
                    let _ = child.stdin.take().unwrap().write_all(key.recovery().as_bytes());
                    let _ = child.wait();
                }
                Self::OnePassword => {
                    let item = serde_json::json!({ "title": item_title(&id), "category": "PASSWORD", "fields": [
                        { "id": "password", "type": "CONCEALED", "purpose": "PASSWORD", "label": "password",
                            "value": key.recovery() },
                        { "id": "notesPlain", "type": "STRING", "purpose": "NOTES", "label": "notesPlain",
                            "value": "Opens encrypted recordings of PnP Recorder. This is also the recovery key. \
                                Don't delete or rename this item while you have such recordings." }] });
                    one_password(&["item", "create", "-", "--format", "json"], &item.to_string())?;
                }
            }
            if self.look_up(&id)?.as_ref() != Some(key) {
                return Err("The key could not be saved.".into());
            }
        }
        remember(key);
        Ok(())
    }

    /// Remove a key that is kept elsewhere now. Items in 1Password are left to
    /// their owner.
    pub fn forget(self, id: &str) {
        if self == Self::System {
            let _ = command("secret-tool").arg("clear").args(attributes(id)).status();
        }
    }
}

fn attributes(id: &str) -> [&str; 6] {
    ["service", "pnp-recorder", "kind", "audio-key", "id", id]
}

fn item_title(id: &str) -> String {
    format!("PnP Recorder audio key {id}")
}

fn item_password(json: &str) -> Option<String> {
    let item: serde_json::Value = serde_json::from_str(json).ok()?;
    let field = item["fields"].as_array()?.iter().find(|field| field["id"] == "password")?;
    field["value"].as_str().map(Into::into)
}

/// Run 1Password's command line tool, which may ask for approval first.
fn one_password(arguments: &[&str], input: &str) -> Result<String, String> {
    let child = command("op").args(arguments).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    let mut child = child.map_err(|e| if e.kind() == ErrorKind::NotFound {
        "1Password's command line tool is not installed. Install the package 1password-cli, then turn on \
            “Integrate with 1Password CLI” in 1Password under Settings > Developer.".to_owned()
    } else {
        format!("Can't run op: {e}")
    })?;
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into());
    }
    let error = String::from_utf8_lossy(&output.stderr);
    if error.contains("No accounts configured") {
        return Err("1Password is not connected yet. Turn on “Integrate with 1Password CLI” in 1Password under \
            Settings > Developer.".into());
    }
    Err(format!("1Password: {}", error.trim()))
}

/// Whether a key is at hand, so that `find` won't have to wait for anyone.
pub fn is_ready(id: &str) -> bool {
    KNOWN.lock().unwrap().keys.contains_key(id)
}

/// All keys at hand as text, to pass them on to a helper program.
pub fn known_keys() -> Vec<String> {
    KNOWN.lock().unwrap().keys.values().map(Key::recovery).collect()
}

/// Get a key from wherever it's kept, which may have to be unlocked first.
pub fn find(id: &str) -> Result<Key, String> {
    // One at a time, or people would be asked twice for the same key.
    static ASKING: Mutex<()> = Mutex::new(());
    let _asking = ASKING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(key) = KNOWN.lock().unwrap().keys.get(id) {
        return Ok(key.clone());
    }
    let preferred = *PREFERRED.lock().unwrap();
    let mut found = preferred.look_up(id);
    if preferred == Store::OnePassword && !matches!(found, Ok(Some(_))) {
        // Perhaps from before it was moved.
        if let Ok(Some(key)) = Store::System.look_up(id) {
            found = Ok(Some(key));
        }
    }
    let key = found?.ok_or(match preferred {
        Store::System => "The key for encrypted audio is not in your password store, or the store is locked. \
            If it's lost, add your recovery key under Encryption in the settings.",
        Store::OnePassword => "The key for encrypted audio is not in 1Password. \
            If it's lost, add your recovery key under Encryption in the settings.",
    })?;
    remember(&key);
    Ok(key)
}

// -- files --------------------------------------------------------------------

fn context(salt: &[u8; SALT], index: u64) -> [u8; SALT + 8] {
    let mut context = [0; SALT + 8];
    context[..SALT].copy_from_slice(salt);
    context[SALT..].copy_from_slice(&index.to_le_bytes());
    context
}

pub struct SealedWriter {
    file: File,
    cipher: XChaCha20Poly1305,
    salt: [u8; SALT],
    records: u64,
    buffer: Vec<u8>,
}

impl SealedWriter {
    pub fn create(path: &Path) -> io::Result<Self> {
        let key = writing_key()?;
        let mut file = File::create(path)?;
        let mut salt = [0; SALT];
        salt.copy_from_slice(&XChaCha20Poly1305::generate_nonce(&mut OsRng)[..SALT]);
        let header: Vec<u8> = [&MAGIC[..], &key.raw_id(), &salt].concat();
        file.write_all(&header)?;
        Ok(Self { file, cipher: key.cipher(), salt, records: 0, buffer: Vec::new() })
    }

    fn seal(&self, index: u64, data: &[u8]) -> Vec<u8> {
        let nonce = XChaCha20Poly1305::generate_nonce(&mut OsRng);
        let payload = Payload { msg: data, aad: &context(&self.salt, index) };
        let sealed = self.cipher.encrypt(&nonce, payload).expect("records are small");
        [&(sealed.len() as u32).to_le_bytes()[..], &nonce, &sealed].concat()
    }

    /// Replace the first record with another one of the same size.
    pub fn replace_first(&mut self, data: &[u8]) -> io::Result<()> {
        self.flush()?;
        self.file.write_all_at(&self.seal(0, data), HEADER as u64)
    }

    pub fn sync(&mut self) -> io::Result<()> {
        self.flush()?;
        self.file.sync_all()
    }
}

impl Write for SealedWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buffer.extend(data);
        Ok(data.len())
    }

    /// Ends the current record.
    fn flush(&mut self) -> io::Result<()> {
        if !self.buffer.is_empty() {
            let record = self.seal(self.records, &self.buffer);
            self.file.write_all(&record)?;
            self.records += 1;
            self.buffer.clear();
        }
        Ok(())
    }
}

struct SealedReader {
    file: File,
    cipher: XChaCha20Poly1305,
    salt: [u8; SALT],
    /// Where each record begins, in the file and in the content.
    records: Vec<(u64, u64)>,
    length: u64,
    position: u64,
    current: Option<usize>,
    content: Vec<u8>,
}

impl SealedReader {
    /// `file` has been read up to the end of the magic.
    fn open(mut file: File) -> io::Result<Self> {
        let (mut id, mut salt) = ([0; 8], [0; SALT]);
        file.read_exact(&mut id)?;
        file.read_exact(&mut salt)?;
        let key = find(&hex(&id)).map_err(io::Error::other)?;
        let end = file.metadata()?.len();
        let (mut at, mut length, mut records) = (HEADER as u64, 0, Vec::new());
        let mut size = [0; 4];
        while file.read_exact_at(&mut size, at).is_ok() {
            let size = u32::from_le_bytes(size) as usize;
            let next = at + (PREFIX + size) as u64;
            if !(TAG..LARGEST).contains(&size) || next > end {
                break; // cut off by a crash
            }
            records.push((at, length));
            length += (size - TAG) as u64;
            at = next;
        }
        Ok(Self { file, cipher: key.cipher(), salt, records, length, position: 0, current: None, content: Vec::new() })
    }

    fn load(&mut self, index: usize) -> io::Result<()> {
        let (at, start) = self.records[index];
        let end = self.records.get(index + 1).map_or(self.length, |(_, start)| *start);
        let mut record = vec![0; PREFIX + (end - start) as usize + TAG];
        self.file.read_exact_at(&mut record, at)?;
        let payload = Payload { msg: &record[PREFIX..], aad: &context(&self.salt, index as u64) };
        self.content = self.cipher.decrypt(XNonce::from_slice(&record[4..PREFIX]), payload)
            .map_err(|_| io::Error::new(ErrorKind::InvalidData, "the file is damaged"))?;
        self.current = Some(index);
        Ok(())
    }
}

impl Read for SealedReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.position >= self.length || out.is_empty() {
            return Ok(0);
        }
        let index = self.records.partition_point(|(_, start)| *start <= self.position) - 1;
        if self.current != Some(index) {
            self.current = None;
            self.load(index)?;
        }
        let rest = &self.content[(self.position - self.records[index].1) as usize..];
        let count = rest.len().min(out.len());
        out[..count].copy_from_slice(&rest[..count]);
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for SealedReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let (base, offset) = match to {
            SeekFrom::Start(position) => (position, 0),
            SeekFrom::Current(offset) => (self.position, offset),
            SeekFrom::End(offset) => (self.length, offset),
        };
        self.position = base.checked_add_signed(offset).ok_or(ErrorKind::InvalidInput)?;
        Ok(self.position)
    }
}

impl MediaSource for SealedReader {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.length)
    }
}

/// Open a track, encrypted or not.
pub fn open(path: &Path) -> io::Result<Box<dyn MediaSource>> {
    let mut file = File::open(path)?;
    let mut magic = [0; MAGIC.len()];
    if file.read_exact(&mut magic).is_ok() && magic == *MAGIC {
        return Ok(Box::new(SealedReader::open(file)?));
    }
    file.rewind()?;
    Ok(Box::new(file))
}

// -- existing recordings ------------------------------------------------------

fn same_content(a: &Path, b: &Path) -> io::Result<bool> {
    let (mut a, mut b) = (BufReader::new(open(a)?), BufReader::new(open(b)?));
    let (mut x, mut y) = (vec![0; 1 << 16], vec![0; 1 << 16]);
    loop {
        let count = a.read(&mut x)?;
        if count == 0 {
            return Ok(b.read(&mut y)? == 0);
        }
        if b.read_exact(&mut y[..count]).is_err() || x[..count] != y[..count] {
            return Ok(false);
        }
    }
}

/// Make an encrypted copy of a plain track or the other way round, and check it.
pub fn convert(from: &Path, to: &Path) -> io::Result<()> {
    if to.exists() { // left behind by an interruption
        return if same_content(from, to)? { Ok(()) } else { Err(ErrorKind::AlreadyExists.into()) };
    }
    let partial = to.with_extension("part");
    let copy = || -> io::Result<()> {
        let mut input = open(from)?;
        if to.extension().is_some_and(|e| e == EXTENSION) {
            let mut output = SealedWriter::create(&partial)?;
            while io::copy(&mut (&mut input).take(1 << 16), &mut output)? > 0 {
                output.flush()?;
            }
            output.sync()?;
        } else {
            let mut output = File::create(&partial)?;
            io::copy(&mut input, &mut output)?;
            output.sync_all()?;
        }
        if !same_content(from, &partial)? {
            return Err(io::Error::other("the copy is not the same"));
        }
        fs::rename(&partial, to)
    };
    copy().inspect_err(|_| { let _ = fs::remove_file(&partial); })
}

/// Tracks that are not yet as wanted, with their sizes.
pub fn convertible(sessions: &[Session], encrypt: bool) -> Vec<(PathBuf, String, u64)> {
    sessions.iter().flat_map(|session| crate::cleanup::audio(session).into_iter().filter_map(|path| {
        let encrypted = path.extension()? == EXTENSION;
        let size = fs::metadata(&path).ok()?.len();
        let file = path.file_name()?.to_str()?.to_owned();
        (encrypted != encrypt).then(|| (session.folder.clone(), file, size))
    })).collect()
}

/// A checked copy of a track is complete, and the session can use it instead.
pub struct Converted {
    pub folder: PathBuf,
    pub from: String,
    pub to: String,
}

impl Converted {
    /// Switch the session over to the copy, and only then delete the original.
    pub fn apply(&self) -> io::Result<()> {
        let mut session = Session::load(&self.folder)?;
        let track = session.tracks.iter_mut().find(|t| t.file == self.from).ok_or(ErrorKind::NotFound)?;
        track.file.clone_from(&self.to);
        session.save()?;
        fs::remove_file(self.folder.join(&self.from))
    }
}

/// Converts existing tracks in the background.
pub struct Conversion {
    results: Receiver<Result<Converted, String>>,
    progress: Arc<AtomicU32>, // f32 bits
    cancelled: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
}

impl Conversion {
    pub fn start(tracks: Vec<(PathBuf, String, u64)>, encrypt: bool) -> Self {
        let (sender, results) = channel();
        let conversion = Self { results, progress: Arc::default(), cancelled: Arc::default(), done: Arc::default() };
        let (progress, cancelled, done) =
            (conversion.progress.clone(), conversion.cancelled.clone(), conversion.done.clone());
        thread::spawn(move || {
            let total = tracks.iter().map(|t| t.2).sum::<u64>().max(1);
            let mut finished = 0;
            for (folder, from, size) in tracks {
                if cancelled.load(Relaxed) {
                    break;
                }
                let to = Path::new(&from).with_extension(if encrypt { EXTENSION } else { "flac" })
                    .to_string_lossy().into_owned();
                let result = convert(&folder.join(&from), &folder.join(&to))
                    .map_err(|e| format!("{}: {e}", folder.join(&from).display()));
                let _ = sender.send(result.map(|()| Converted { folder, from, to }));
                finished += size;
                progress.store((finished as f32 / total as f32).to_bits(), Relaxed);
            }
            done.store(true, Relaxed);
        });
        conversion
    }

    pub fn next(&self) -> Option<Result<Converted, String>> {
        self.results.try_recv().ok()
    }

    pub fn progress(&self) -> f32 {
        f32::from_bits(self.progress.load(Relaxed))
    }

    /// Whether nothing follows. Ask before the last call of `next`.
    pub fn done(&self) -> bool {
        self.done.load(Relaxed)
    }

    /// Stop after the current track.
    pub fn cancel(&self) {
        self.cancelled.store(true, Relaxed);
    }
}
