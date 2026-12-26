//! Turns old notes into pages of a campaign. Nothing that is there already is changed.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::notebook;
use crate::notes;
use crate::pipewire::command;

pub const KINDS: [&str; 6] = ["md", "markdown", "txt", "docx", "odt", "pdf"];
const MOST_FILES: usize = 2000;
const MOST_BYTES: u64 = 20_000_000;

/// A page to be. `folder` is where it was, below the folder that was chosen.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub name: String,
    pub folder: PathBuf,
    pub text: String,
}

#[derive(Default, Debug)]
pub struct Files {
    pub pages: Vec<Page>,
    /// What couldn't be read, and why.
    pub problems: Vec<String>,
    /// How many files are something else, such as pictures.
    pub others: usize,
}

/// Read files, and all that is in folders. This can take a while.
pub fn read(paths: &[PathBuf]) -> Files {
    let mut files = Files::default();
    for path in paths {
        collect(path, Path::new(""), &mut files);
    }
    files
}

fn collect(path: &Path, folder: &Path, files: &mut Files) {
    if path.is_dir() {
        let mut entries: Vec<_> = fs::read_dir(path).into_iter().flatten().flatten().collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            // Links could lead in circles.
            let Ok(kind) = entry.file_type() else { continue };
            if name.starts_with('.') || kind.is_symlink() {
                continue;
            }
            let below = if kind.is_dir() { folder.join(notebook::file_name(&name)) } else { folder.to_owned() };
            collect(&entry.path(), &below, files);
        }
        return;
    }
    let kind = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    if !KINDS.contains(&&*kind) {
        files.others += 1;
        return;
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if files.pages.len() >= MOST_FILES {
        if files.pages.len() == MOST_FILES && !files.problems.iter().any(|p| p.starts_with("Only the first")) {
            files.problems.push(format!("Only the first {MOST_FILES} files were read."));
        }
        return;
    }
    match text(path, &kind) {
        Ok(text) if text.trim().is_empty() => files.problems.push(format!("{name}: there is no text in it.")),
        Ok(text) if notebook::is_ours(&text) => files.problems.push(format!("{name}: this app wrote it for a session or campaign.")),
        Ok(text) => files.pages.push(Page { name: notebook::file_name(&notebook::stem(path)), folder: folder.into(), text }),
        Err(error) => files.problems.push(format!("{name}: {error}")),
    }
}

fn text(path: &Path, kind: &str) -> Result<String, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let data = file.metadata().map_err(|e| e.to_string())?;
    if !data.is_file() {
        return Err("it isn't a normal file.".into());
    }
    if data.len() > MOST_BYTES && kind != "pdf" && kind != "docx" && kind != "odt" {
        return Err("it is too large.".into());
    }
    match kind {
        "docx" => Ok(paragraphs(&output(file, "unzip", &["-p", "/dev/stdin", "word/document.xml"])?)),
        "odt" => Ok(paragraphs(&output(file, "unzip", &["-p", "/dev/stdin", "content.xml"])?)),
        "pdf" => output(file, "pdftotext", &["-q", "-enc", "UTF-8", "-nopgbrk", "-", "-"]),
        _ => {
            let mut bytes = Vec::new();
            (&file).take(MOST_BYTES).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
            Ok(decode(&bytes).replace("\r\n", "\n"))
        }
    }
}

/// What a program makes of a file. It gets the file itself, because names could be taken for options or patterns.
fn output(file: File, program: &str, args: &[&str]) -> Result<String, String> {
    let mut child = command(program).args(args).stdin(file).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()
        .map_err(|_| format!("reading it needs the program {program}."))?;
    let mut bytes = Vec::new();
    // A small file can unpack to an endless one.
    let read = child.stdout.take().unwrap().take(MOST_BYTES + 1).read_to_end(&mut bytes);
    let too_large = bytes.len() as u64 > MOST_BYTES;
    if too_large {
        let _ = child.kill();
    }
    let done = child.wait().is_ok_and(|status| status.success());
    match (read, too_large, done) {
        (Ok(_), false, true) => Ok(String::from_utf8_lossy(&bytes).into()),
        (_, true, _) => Err("it is too large.".into()),
        _ => Err("it is damaged or protected.".into()),
    }
}

fn decode(bytes: &[u8]) -> String {
    let wide = |bytes: &[u8], convert: fn([u8; 2]) -> u16| {
        String::from_utf16_lossy(&bytes.as_chunks::<2>().0.iter().map(|pair| convert(*pair)).collect::<Vec<_>>())
    };
    match bytes {
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into(),
        [0xff, 0xfe, rest @ ..] => wide(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => wide(rest, u16::from_be_bytes),
        // Old programs on Windows saved one byte per character.
        _ => String::from_utf8(bytes.to_vec()).unwrap_or_else(|_| bytes.iter().map(|b| match b {
            0x80 => '€', 0x82 => '‚', 0x84 => '„', 0x85 => '…', 0x91 => '‘', 0x92 => '’', 0x93 => '“', 0x94 => '”',
            0x95 => '•', 0x96 => '–', 0x97 => '—', b => char::from(*b),
        }).collect()),
    }
}

/// The text of a Word or LibreOffice document, with its headings and lists as Markdown.
fn paragraphs(xml: &str) -> String {
    let (mut result, mut line) = (String::new(), String::new());
    let (mut level, mut item, mut was_item) = (0, false, false);
    let mut headings = HashMap::new(); // LibreOffice: styles that are based on a heading
    let (mut inside, mut hidden) = (false, 0); // hidden: comments and deleted text
    for part in xml.split('<').skip(1) {
        let Some((tag, text)) = part.split_once('>') else { continue };
        let empty = tag.ends_with('/');
        let tag = tag.trim_end_matches('/').trim_end();
        let (name, attributes) = tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
        let attribute = |name: &str| attributes.split_once(&format!("{name}=\"")).and_then(|(_, rest)| rest.split('"').next()).unwrap_or("");
        match name {
            "office:annotation" | "text:tracked-changes" if !empty => hidden += 1,
            "/office:annotation" | "/text:tracked-changes" => hidden -= 1,
            _ if hidden > 0 => {}
            "style:style" => {
                if let Some(level) = attribute("style:parent-style-name").strip_prefix("Heading_20_") {
                    headings.insert(attribute("style:name").to_owned(), level.parse().unwrap_or(1));
                }
            }
            "w:p" | "text:p" | "text:h" if !empty => {
                let style = attribute("text:style-name");
                level = match (name, style.strip_prefix("Heading_20_")) {
                    ("text:h", _) => attribute("text:outline-level").parse().unwrap_or(1),
                    ("text:p", Some(level)) => level.parse().unwrap_or(1),
                    _ => headings.get(style).copied().unwrap_or(0),
                };
                inside = name != "w:p";
                line.clear();
            }
            "w:pStyle" => {
                let style = attribute("w:val").to_lowercase();
                if style.contains("heading") || style.contains("berschrift") {
                    level = style.trim_start_matches(|c: char| !c.is_ascii_digit()).parse().unwrap_or(1);
                }
            }
            "w:numPr" | "text:list-item" => item = true,
            "w:numId" if attribute("w:val") == "0" => item = false, // a list that is turned off
            "w:t" => inside = !empty,
            "/w:t" => inside = false,
            "w:tab" if attributes.is_empty() => line.push('\t'), // others are about the ruler
            "text:tab" => line.push('\t'),
            "text:s" => line.extend(std::iter::repeat_n(' ', attribute("text:c").parse().unwrap_or(1).min(100))),
            "w:br" | "text:line-break" => line.push('\n'),
            "/w:p" | "/text:p" | "/text:h" => {
                let text = line.trim();
                if !text.is_empty() {
                    if !result.is_empty() {
                        result += if item && was_item && level == 0 { "\n" } else { "\n\n" };
                    }
                    if level > 0 {
                        result += &format!("{} {}", "#".repeat(level.min(6)), text.replace('\n', " "));
                    } else {
                        result += if item { "- " } else { "" };
                        result += text;
                    }
                    was_item = item && level == 0;
                }
                (item, inside) = (false, false);
                line.clear();
            }
            _ => {}
        }
        if inside && hidden == 0 {
            line += &unescape(text);
        }
    }
    if result.is_empty() { result } else { result + "\n" }
}

fn unescape(text: &str) -> String {
    let mut parts = text.split('&');
    let mut result = parts.next().unwrap_or("").to_owned();
    for part in parts {
        let known = part.split_once(';').and_then(|(name, rest)| {
            let c = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                _ => {
                    let number = name.strip_prefix('#')?;
                    char::from_u32(number.strip_prefix('x').map_or_else(|| number.parse(), |hex| u32::from_str_radix(hex, 16)).ok()?)?
                }
            };
            Some((c, rest))
        });
        match known {
            Some((c, rest)) => {
                result.push(c);
                result += rest;
            }
            None => result += &format!("&{part}"),
        }
    }
    result
}

/// Make a page of every section, where a page has several. What is private stays private.
pub fn split(page: &Page) -> Vec<Page> {
    let body = notebook::body(&page.text);
    let front = page.text.len() - body.len();
    // Where headings are, except in code and in what Obsidian hides.
    let (mut headings, mut at, mut code, mut hidden) = (Vec::new(), front, false, false);
    for line in body.split_inclusive('\n') {
        let start = line.trim_start();
        if start.starts_with("```") || start.starts_with("~~~") {
            code = !code;
        }
        let level = line.chars().take_while(|c| *c == '#').count();
        if !code && !hidden && (1..=6).contains(&level) && line[level..].starts_with([' ', '\t']) {
            headings.push((level, at, line));
        }
        hidden ^= line.matches("%%").count() % 2 == 1;
        at += line.len();
    }
    let Some(level) = (1..=6).find(|level| headings.iter().filter(|(l, ..)| l == level).count() > 1) else { return vec![page.clone()] };
    // A title above them stays with what comes before the first section.
    let starts: Vec<_> = headings.into_iter().filter(|(l, ..)| *l == level).collect();
    let private = notebook::is_private(&page.text);
    let mut pages = Vec::new();
    let before = &page.text[..starts[0].1];
    let is_heading = |line: &str| line.starts_with('#') && line.trim_start_matches('#').starts_with(' ');
    if before[front..].lines().any(|line| !line.trim().is_empty() && !is_heading(line)) || front > 0 {
        pages.push(Page { text: before.trim_end().to_owned() + "\n", ..page.clone() });
    }
    for (i, (_, from, line)) in starts.iter().enumerate() {
        let to = starts.get(i + 1).map_or(page.text.len(), |next| next.1);
        let text = page.text[from + line.len()..to].trim();
        let title = line[level..].trim();
        let plain = title.replace(['*', '_', '`'], "");
        let mut part = Page { name: notebook::file_name(&plain), folder: page.folder.clone(), text: format!("{text}\n") };
        if private || notes::is_private(line) {
            part.text = make_private(&part.text);
        }
        pages.push(part);
    }
    pages
}

/// Mark a page as private.
pub fn make_private(text: &str) -> String {
    if notebook::is_private(text) {
        return text.into();
    }
    let body = notebook::body(text);
    let front: Vec<_> = text[..text.len() - body.len()].lines().skip(1).filter(|line| {
        let name = line.split(':').next().unwrap_or("").trim().to_lowercase();
        line.trim_end() != "---" && name != "private" && name != "secret" // it says that it isn't
    }).map(|line| format!("{line}\n")).collect();
    format!("---\nprivate: true\n{}---\n{}{}", front.concat(), if front.is_empty() { "\n" } else { "" }, body)
}

#[derive(Default, Debug, PartialEq)]
pub struct Done {
    pub added: usize,
    /// Pages that were there already, with the same text.
    pub same: usize,
    /// The new names of pages whose name was taken.
    pub renamed: Vec<String>,
}

/// Add pages to a campaign, in one of its folders if `place` is given.
pub fn add(root: &Path, campaign: &str, place: &str, pages: &[&Page]) -> io::Result<Done> {
    if !root.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("{} does not exist.", root.display())));
    }
    let folder = notebook::campaign_folder(root, campaign);
    // Links only name a page, not its folder. So no two may have the same name.
    let mut taken: HashMap<String, PathBuf> = notebook::notes(&folder).into_iter()
        .map(|path| (notebook::stem(&path).to_lowercase(), path)).collect();
    // This one is for the app to write.
    let own = notebook::file_name(campaign);
    taken.entry(own.to_lowercase()).or_insert_with(|| folder.join(format!("{own}.md")));
    let mut done = Done::default();
    for page in pages {
        for n in 1.. {
            let name = if n == 1 { page.name.clone() } else { format!("{} ({n})", page.name) };
            if let Some(path) = taken.get(&name.to_lowercase()) {
                if fs::read_to_string(path).is_ok_and(|text| text == page.text) {
                    done.same += 1;
                    break;
                }
                continue;
            }
            let path = folder.join(place).join(&page.folder).join(format!("{name}.md"));
            notebook::write(&path, &page.text)?;
            taken.insert(name.to_lowercase(), path);
            done.added += 1;
            if n > 1 {
                done.renamed.push(name);
            }
            break;
        }
    }
    Ok(done)
}
