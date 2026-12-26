//! Copies all text to a second folder: that of sessions, and the pages and
//! descriptions of campaigns. Audio stays where it is.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::notebook;
use crate::summary::About;

const PAGES: &str = "Campaign pages";
const DESCRIPTIONS: &str = "Campaign descriptions";

/// What there is about campaigns.
#[derive(Default)]
pub struct Campaigns {
    pub names: Vec<String>,
    /// The folder for notes. Only the folders of campaigns are copied.
    pub notes: Option<PathBuf>,
    pub about: BTreeMap<String, About>,
}

/// Why a folder can't be used for this, if so.
pub fn check(library: &Path, notes: Option<&Path>, target: &Path) -> Result<(), String> {
    let real = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.into());
    let target = real(target);
    for (folder, name) in [(Some(library), "recordings"), (notes, "notes")] {
        let Some(folder) = folder.map(real) else { continue };
        if target.starts_with(&folder) || folder.starts_with(&target) {
            return Err(format!("The backup needs a folder of its own, outside the one for {name}."));
        }
    }
    Ok(())
}

/// Copy what has changed. Nothing is ever removed from the backup. Returns the number of files copied.
pub fn run(library: &Path, campaigns: &Campaigns, target: &Path) -> Result<usize, String> {
    if !target.is_dir() { // such as a drive that isn't there
        return Err(format!("{} is not available.", target.display()));
    }
    check(library, campaigns.notes.as_deref(), target)?;
    let problem = |e: io::Error| format!("Can't write to {}: {e}", target.display());
    let mut copied = 0;
    let sessions = fs::read_dir(library).map_err(|e| format!("Can't read the recordings: {e}"))?;
    for session in sessions.flatten().filter(|entry| entry.path().join("session.json").is_file()) {
        let to = target.join(session.file_name());
        for file in fs::read_dir(session.path()).into_iter().flatten().flatten() {
            let path = file.path();
            let is_text = path.extension().is_some_and(|e| e == "json" || e == "md" || e == "txt");
            if is_text && file.file_type().is_ok_and(|kind| kind.is_file()) {
                copied += usize::from(copy(&path, &to).map_err(problem)?);
            }
        }
    }
    for (name, about) in campaigns.about.iter().filter(|(name, about)| !name.is_empty() && **about != About::default()) {
        let mut text = format!("# {name}\n");
        for (title, part) in [("Game system", &about.system), ("Setting", &about.setting), ("Who plays whom", &about.characters),
            ("Corrections", &about.corrections)] {
            if !part.trim().is_empty() {
                text += &format!("\n## {title}\n\n{}\n", part.trim());
            }
        }
        let path = target.join(DESCRIPTIONS).join(format!("{}.md", notebook::file_name(name)));
        if !fs::read_to_string(&path).is_ok_and(|old| old == text) {
            notebook::write(&path, &text).map_err(problem)?;
            copied += 1;
        }
    }
    let Some(root) = &campaigns.notes else { return Ok(copied) };
    if !root.is_dir() {
        return Err(format!("{} is not available.", root.display()));
    }
    for name in &campaigns.names {
        for path in notebook::notes(&notebook::campaign_folder(root, name)) {
            let Some(folder) = path.strip_prefix(root).ok().and_then(Path::parent) else { continue };
            copied += usize::from(copy(&path, &target.join(PAGES).join(folder)).map_err(problem)?);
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
