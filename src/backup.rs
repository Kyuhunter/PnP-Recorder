//! Copies the text of all sessions to a second folder. Audio stays where it is.

use std::fs;
use std::io;
use std::path::Path;

/// Why a folder can't be used for this, if so.
pub fn check(library: &Path, target: &Path) -> Result<(), String> {
    let real = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.into());
    let (library, target) = (real(library), real(target));
    if target.starts_with(&library) || library.starts_with(&target) {
        return Err("The backup needs a folder of its own, outside the one for recordings.".into());
    }
    Ok(())
}

/// Copy what has changed. Nothing is ever removed from the backup. Returns the number of files copied.
pub fn run(library: &Path, target: &Path) -> Result<usize, String> {
    if !target.is_dir() { // such as a drive that isn't there
        return Err(format!("{} is not available.", target.display()));
    }
    check(library, target)?;
    let mut copied = 0;
    let sessions = fs::read_dir(library).map_err(|e| format!("Can't read the recordings: {e}"))?;
    for session in sessions.flatten().filter(|entry| entry.path().join("session.json").is_file()) {
        let to = target.join(session.file_name());
        for file in fs::read_dir(session.path()).into_iter().flatten().flatten() {
            let path = file.path();
            let is_text = path.extension().is_some_and(|e| e == "json" || e == "md" || e == "txt");
            if is_text && file.file_type().is_ok_and(|kind| kind.is_file()) {
                copied += usize::from(copy(&path, &to).map_err(|e| format!("Can't write to {}: {e}", target.display()))?);
            }
        }
    }
    Ok(copied)
}

fn copy(from: &Path, folder: &Path) -> io::Result<bool> {
    let to = folder.join(from.file_name().unwrap());
    let state = |path: &Path| fs::metadata(path).and_then(|data| Ok((data.len(), data.modified()?)));
    let now = match state(from) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false), // just replaced or removed
        now => now?,
    };
    if state(&to).is_ok_and(|copy| copy == now) {
        return Ok(false);
    }
    let content = fs::read(from)?;
    if fs::read(&to).is_ok_and(|copy| copy == content) {
        return Ok(false);
    }
    fs::create_dir_all(folder)?;
    crate::guard::close_folder(folder);
    let temporary = to.with_extension("tmp");
    fs::write(&temporary, content)?;
    let _ = fs::File::options().write(true).open(&temporary).and_then(|file| file.set_modified(now.1)); // only saves work
    fs::rename(temporary, to)?;
    Ok(true)
}
