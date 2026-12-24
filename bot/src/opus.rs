//! The system's Opus library, loaded when needed so that building needs no headers.
//!
//! Rust ports exist, but unsafe-libopus 0.2 turns the packet that Discord sends
//! at the end of speech into a loud pop.

use std::ffi::{CStr, c_int, c_void};
use std::ptr;
use std::sync::OnceLock;

use pnp_recorder::flac::{CHANNELS, RATE};

/// 120 ms, the longest an Opus packet can be.
pub const MAX_FRAME: usize = 5760;
pub type Pcm = [i16; MAX_FRAME * CHANNELS];

struct Library {
    create: unsafe extern "C" fn(i32, c_int, *mut c_int) -> *mut c_void,
    decode: unsafe extern "C" fn(*mut c_void, *const u8, i32, *mut i16, c_int, c_int) -> c_int,
    destroy: unsafe extern "C" fn(*mut c_void),
}

/// Look up a function in the Opus library.
pub fn symbol(name: &CStr) -> Option<*mut c_void> {
    // SAFETY: plain dlopen and dlsym calls with valid strings. The library stays loaded.
    let address = unsafe {
        let library = libc::dlopen(c"libopus.so.0".as_ptr(), libc::RTLD_NOW);
        if library.is_null() { return None }
        libc::dlsym(library, name.as_ptr())
    };
    (!address.is_null()).then_some(address)
}

fn library() -> Result<&'static Library, String> {
    static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
    LIBRARY.get_or_init(|| {
        // SAFETY: these are the functions' signatures in opus.h.
        unsafe {
            Some(Library {
                create: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(i32, c_int, *mut c_int) -> *mut c_void>(
                    symbol(c"opus_decoder_create")?),
                decode: std::mem::transmute::<*mut c_void,
                    unsafe extern "C" fn(*mut c_void, *const u8, i32, *mut i16, c_int, c_int) -> c_int>(
                    symbol(c"opus_decode")?),
                destroy: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void)>(
                    symbol(c"opus_decoder_destroy")?),
            })
        }
    }).as_ref().ok_or("The Opus library is missing. Install it with: sudo dnf install opus".into())
}

pub struct Decoder {
    library: &'static Library,
    state: *mut c_void,
}

// SAFETY: the decoder is only ever used through `&mut self`.
unsafe impl Send for Decoder {}

impl Decoder {
    pub fn new() -> Result<Self, String> {
        let library = library()?;
        let mut error = 0;
        // SAFETY: valid arguments; a null result is checked.
        let state = unsafe { (library.create)(RATE as i32, CHANNELS as i32, &mut error) };
        if state.is_null() { Err(format!("Opus error {error}")) } else { Ok(Self { library, state }) }
    }

    fn run<'a>(&mut self, packet: Option<&[u8]>, frames: usize, recover: bool, pcm: &'a mut Pcm) -> Option<&'a [i16]> {
        let (data, length) = packet.map_or((ptr::null(), 0), |p| (p.as_ptr(), p.len() as i32));
        // SAFETY: the pointers and lengths describe live buffers, and frames <= MAX_FRAME.
        let frames = unsafe {
            (self.library.decode)(self.state, data, length, pcm.as_mut_ptr(), frames as c_int, recover.into())
        };
        (frames > 0).then(|| &pcm[..frames as usize * CHANNELS])
    }

    pub fn decode<'a>(&mut self, packet: &[u8], pcm: &'a mut Pcm) -> Option<&'a [i16]> {
        // Opus would take an empty packet as a lost one.
        if packet.is_empty() { None } else { self.run(Some(packet), MAX_FRAME, false, pcm) }
    }

    /// Fill in for a lost packet, using the one after it if that has arrived.
    pub fn conceal<'a>(&mut self, next: Option<&[u8]>, frames: usize, pcm: &'a mut Pcm) -> Option<&'a [i16]> {
        self.run(next.filter(|p| !p.is_empty()), frames.min(MAX_FRAME), next.is_some(), pcm)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: created by opus_decoder_create and not used again.
        unsafe { (self.library.destroy)(self.state) };
    }
}
