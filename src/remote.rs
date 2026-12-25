//! Lets other programs, such as global shortcuts, ask the running app to do something.
//! Each connection to its socket carries one wish and one reply, as lines of JSON.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "wish", rename_all = "snake_case")]
pub enum Wish {
    /// What is being recorded?
    Status,
    /// Write this down in a session, for this many seconds into it.
    Note { session: PathBuf, at: f64, text: String },
    /// Mark this moment, or the one that is given.
    Marker { at: Option<f64>, text: String },
    /// Pause or go on.
    Pause,
    /// Start or stop recording.
    Record,
}

/// The recording at the moment.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Now {
    pub session: PathBuf,
    pub title: String,
    pub at: f64,
    pub paused: bool,
}

/// What went wrong, if anything, or the answer to `Status`.
pub type Reply = Result<Option<Now>, String>;

fn path() -> Option<PathBuf> {
    std::env::var_os("PNP_SOCKET").map(PathBuf::from).or_else(||
        // Only this user can open it.
        std::env::var_os("XDG_RUNTIME_DIR").map(|folder| PathBuf::from(folder).join("pnp-recorder.sock")))
}

/// Receives wishes for as long as it lives.
pub struct Server {
    path: PathBuf,
    pub wishes: Receiver<(Wish, Sender<Reply>)>,
}

impl Server {
    /// None if another window of the app does this already.
    pub fn start() -> Option<Self> {
        let path = path()?;
        if UnixStream::connect(&path).is_ok() {
            return None;
        }
        let _ = fs::remove_file(&path); // from before a crash
        let listener = UnixListener::bind(&path).ok()?;
        let (sender, wishes) = channel();
        thread::spawn(move || for stream in listener.incoming().flatten() {
            let _ = serve(stream, &sender); // whoever asked is gone
        });
        Some(Self { path, wishes })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn serve(mut stream: UnixStream, wishes: &Sender<(Wish, Sender<Reply>)>) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(1)))?;
    let mut line = String::new();
    BufReader::new((&stream).take(100_000)).read_line(&mut line)?;
    let (sender, reply) = channel();
    let reply = match serde_json::from_str(&line) {
        Ok(wish) => {
            let _ = wishes.send((wish, sender));
            reply.recv_timeout(Duration::from_secs(5)).unwrap_or(Err("PnP Recorder doesn't answer.".into()))
        }
        Err(error) => Err(error.to_string()),
    };
    stream.write_all((serde_json::to_string(&reply)? + "\n").as_bytes())
}

/// Ask the running app.
pub fn ask(wish: &Wish) -> Reply {
    let ask = || -> io::Result<Reply> {
        let mut stream = UnixStream::connect(path().ok_or(io::ErrorKind::NotFound)?)?;
        stream.set_read_timeout(Some(Duration::from_secs(8)))?;
        stream.write_all((serde_json::to_string(wish)? + "\n").as_bytes())?;
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line)?;
        Ok(serde_json::from_str(&line)?)
    };
    ask().unwrap_or(Err("PnP Recorder is not open.".into()))
}
