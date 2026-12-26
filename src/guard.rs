//! Keeps what is confidential away from other programs and people on this computer.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::OnceLock;

static UMASK: OnceLock<libc::mode_t> = OnceLock::new();

/// Let only this user read the files that are created from now on, and write no crash
/// reports, which would contain what is in memory. Call this first, before other threads exist.
pub fn start() {
    // SAFETY: these calls only change settings of this process.
    unsafe {
        UMASK.get_or_init(|| libc::umask(0o077));
        libc::setrlimit(libc::RLIMIT_CORE, &libc::rlimit { rlim_cur: 0, rlim_max: 0 });
    }
}

/// Keep other programs of this user from reading our memory. Programs we start aren't affected.
pub fn hide_memory() {
    // SAFETY: only changes a setting of this process.
    unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0) };
}

/// What `start` changed, for programs that have nothing to do with our files.
pub fn original_umask() -> Option<libc::mode_t> {
    UMASK.get().copied()
}

/// Close a folder of ours that an earlier version left open to others.
pub fn close_folder(folder: &Path) {
    if let Ok(data) = fs::metadata(folder) && data.is_dir() && data.permissions().mode() & 0o077 != 0 {
        let _ = fs::set_permissions(folder, PermissionsExt::from_mode(0o700)); // some drives have no permissions
    }
}
