//! Old notes become pages, and nothing gets lost or known on the way.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use pnp_recorder::import::{Done, Page, add, make_private, read, split};
use pnp_recorder::notebook;

fn folder(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("pnp-import-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    folder
}

fn page(name: &str, text: &str) -> Page {
    Page { name: name.into(), folder: PathBuf::new(), text: text.into() }
}

fn zip(folder: &Path, name: &str, inside: &str, xml: &str) {
    let script = "import sys, zipfile; zipfile.ZipFile(sys.argv[1], 'w', zipfile.ZIP_DEFLATED).writestr(sys.argv[2], sys.argv[3])";
    assert!(Command::new("python3").args(["-I", "-c", script]).arg(folder.join(name)).args([inside, xml]).status().unwrap().success());
}

#[test]
fn files_of_many_kinds_are_read() {
    let root = folder("read");
    fs::create_dir_all(root.join("NPCs/.hidden")).unwrap();
    fs::write(root.join("NPCs/Ireena.md"), "\u{feff}A noble\r\nof Barovia").unwrap();
    fs::write(root.join("NPCs/.hidden/x.md"), "no").unwrap();
    fs::write(root.join("Old.TXT"), b"Die M\xfchle \x96 \x84kaputt\x93").unwrap();
    fs::write(root.join("Wide.txt"), "\u{feff}Schloß".encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>()).unwrap();
    fs::write(root.join("Empty.md"), " \n").unwrap();
    fs::write(root.join("Broken.docx"), "no zip").unwrap();
    fs::write(root.join("Ours.md"), "%% PnP Recorder x 1 – kept %%").unwrap();
    fs::write(root.join("map.png"), "").unwrap();
    std::os::unix::fs::symlink(&root, root.join("circle")).unwrap();
    // The name must not be taken for a pattern or an option.
    zip(&root, "-Plot [1]*.docx", "word/document.xml", r#"<?xml version="1.0"?><w:document><w:body><w:p><w:pPr><w:pStyle w:val="berschrift2"/></w:pPr><w:r><w:t>Der Graf</w:t></w:r></w:p>
        <w:p><w:pPr><w:tabs><w:tab w:val="left"/></w:tabs></w:pPr><w:r><w:t xml:space="preserve">Er &amp; sie </w:t></w:r><w:r><w:tab/><w:t>l&#252;gen</w:t></w:r><w:del><w:r><w:delText>nicht</w:delText></w:r></w:del></w:p>
        <w:p/><w:p><w:pPr><w:numPr/></w:pPr><w:r><w:t>Eins</w:t></w:r></w:p><w:p><w:pPr><w:numPr/></w:pPr><w:r><w:t>Zwei</w:t></w:r></w:p><w:p><w:pPr><w:pStyle w:val="Heading1"/><w:numPr/></w:pPr><w:r><w:t>Ende</w:t></w:r></w:p><w:p><w:pPr><w:numPr><w:numId w:val="0"/></w:numPr></w:pPr><w:r><w:t>Aus</w:t></w:r></w:p></w:body></w:document>"#);
    zip(&root, "Plan.odt", "content.xml", r#"<style:style style:name="P1" style:family="paragraph" style:parent-style-name="Heading_20_1"><style:x/></style:style><office:text><text:p text:style-name="P1">Titel</text:p><text:tracked-changes><text:p>old</text:p></text:tracked-changes><text:h text:outline-level="1">Plan</text:h>
        <text:p>Zur <text:span>M&lt;hle</text:span><office:annotation><text:p>secret</text:p></office:annotation><text:s text:c="2"/>gehen</text:p>
        <text:list><text:list-item><text:p>Seil</text:p></text:list-item></text:list></office:text>"#);

    let files = read(&[root.clone()]);
    let found: Vec<_> = files.pages.iter().map(|p| (p.name.as_str(), p.folder.to_str().unwrap(), p.text.as_str())).collect();
    assert_eq!(found, [
        ("-Plot 1", "", "## Der Graf\n\nEr & sie \tlügen\n\n- Eins\n- Zwei\n\n# Ende\n\nAus\n"),
        ("Ireena", "NPCs", "A noble\nof Barovia"),
        ("Old", "", "Die Mühle – „kaputt“"),
        ("Plan", "", "# Titel\n\n# Plan\n\nZur M<hle  gehen\n\n- Seil\n"),
        ("Wide", "", "Schloß"),
    ]);
    assert_eq!((files.others, files.problems.len()), (1, 3), "{:?}", files.problems);
    assert_eq!(read(&[root.join("Old.TXT"), root.join("gone.md")]).pages.len(), 1);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn sections_become_pages_and_stay_private() {
    let names = |pages: &[Page]| pages.iter().map(|p| p.name.clone()).collect::<Vec<_>>();
    assert_eq!(split(&page("One", "# Only\ntext\n## Below\n")), [page("One", "# Only\ntext\n## Below\n")]);
    let text = "# All\nBefore\n## **Der** Graf\nBad\n### More\nx\n```\n## code\n```\n## Plan #private\nTwist\n%% off\n## Hidden\n%%\n## [[Mühle]]\nBroken\n";
    let pages = split(&page("Log", text));
    assert_eq!(names(&pages), ["Log", "Der Graf", "Plan private", "Mühle"]);
    assert_eq!(pages[0].text, "# All\nBefore\n");
    assert_eq!(pages[1].text, "Bad\n### More\nx\n```\n## code\n```\n");
    assert!(pages[2].text.starts_with("---\nprivate: true\n---\n\nTwist") && pages[2].text.contains("Hidden"), "{}", pages[2].text);
    // Every part of a private file is private, and none is shared.
    for front in ["---\nshared: true\nprivate: true\n---\n", "---\ntags: [secret]\n---\n", "#private\n"] {
        let root = folder("private");
        let pages = split(&page("Log", &format!("{front}# A\n1\n# B\n2\n")));
        assert_eq!(names(&pages)[pages.len() - 2..], ["A", "B"]);
        add(&root, "C", "", &pages.iter().collect::<Vec<_>>()).unwrap();
        assert!(notebook::pages(&root, "C").is_empty(), "{front}");
        fs::remove_dir_all(&root).unwrap();
    }
    let open = split(&page("Log", "---\nshared: true\n---\n# A\n1\n# B\n2\n"));
    assert!(!open[1].text.contains("shared"));

    assert_eq!(make_private("Text"), "---\nprivate: true\n---\n\nText");
    assert_eq!(make_private("---\ntype: npc\nPrivate: false\n---\n\nText"), "---\nprivate: true\ntype: npc\n---\n\nText");
    assert_eq!(make_private("---\nprivate: true\n---\nText"), "---\nprivate: true\n---\nText");
}

#[test]
fn nothing_is_overwritten_or_added_twice() {
    let root = folder("add");
    fs::create_dir_all(root.join("Curse/People")).unwrap();
    fs::write(root.join("Curse/People/ireena.md"), "Mine").unwrap();
    let below = Page { folder: "Deep/Er".into(), ..page("Ismark", "Traitor") };
    let pages = [page("Ireena", "Old"), below, page("Ismark", "Brother"), page("Curse", "Log")];
    let pages: Vec<_> = pages.iter().collect();
    let done = add(&root, "Curse", "Characters", &pages).unwrap();
    assert_eq!(done, Done { added: 4, same: 0, renamed: vec!["Ireena (2)".into(), "Ismark (2)".into(), "Curse (2)".into()] });
    let text = |path: &str| fs::read_to_string(root.join("Curse").join(path)).unwrap();
    assert_eq!((text("People/ireena.md"), text("Characters/Ireena (2).md")), ("Mine".into(), "Old".into()));
    assert_eq!((text("Characters/Deep/Er/Ismark.md"), text("Characters/Ismark (2).md")), ("Traitor".into(), "Brother".into()));
    assert_eq!(add(&root, "Curse", "", &pages).unwrap(), Done { added: 0, same: 4, renamed: vec![] });
    // Old session notes can be asked about, but aren't names that someone could say.
    add(&root, "Curse", "Sessions", &[&page("Der Abend im Mai", "We met")]).unwrap();
    assert!(notebook::pages(&root, "Curse").iter().any(|p| p.name == "Der Abend im Mai"));
    assert!(!notebook::names(&root, "Curse").contains(&"Der Abend im Mai".into()));
    assert!(add(&root.join("gone"), "Curse", "", &pages).is_err());
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_model_sorts_old_notes() {
    use pnp_recorder::pages::{Sorted, batches, sort_prompt};
    let long = "Ä word. ".repeat(12_000);
    let notes = [page("Log", "Met Ireena %%she lies%%"), page("Secret", "---\nprivate: true\n---\nHIDDEN"), page("Long", &long), page("Empty", "")];
    let batches = batches(&notes.iter().collect::<Vec<_>>());
    let all = batches.concat();
    assert!(batches.len() >= 3 && batches.iter().all(|batch| batch.len() < 41_000), "{}", batches.len());
    assert_eq!(all.matches("word.").count(), 12_000, "nothing is lost");
    assert!(all.contains("<note name=\"Log\">\nMet Ireena") && !all.contains("she lies") && !all.contains("HIDDEN") && !all.contains("Empty"));
    let asked = sort_prompt("Curse", "A land", &["Strahd".into()], &batches[0]).user;
    assert!(asked.contains("A land") && asked.contains("<existing_pages>\nStrahd\n"));

    let mut sorted = Sorted { campaign: "Curse".into(), ..Default::default() };
    sorted.take(r#"{"pages": [{"name": "Ireena", "kind": "character", "text": "Is noble"}, {"name": "Strahd", "kind": "character", "text": "Hunts her"}]}"#).unwrap();
    sorted.take(r#"{"pages": [{"name": "ireena", "kind": "character", "text": "Has a brother"}]}"#).unwrap();
    assert!(sorted.take("Sorry, I can't").is_err());
    assert_eq!(sorted.pages.iter().map(|p| p.text.as_str()).collect::<Vec<_>>(), ["Is noble\n\nHas a brother", "Hunts her"]);
    let root = folder("sort");
    fs::create_dir_all(root.join("Curse")).unwrap();
    fs::write(root.join("Curse/Strahd.md"), "Mine").unwrap();
    assert_eq!(sorted.add(&root).unwrap(), 2);
    let strahd = fs::read_to_string(root.join("Curse/Strahd.md")).unwrap();
    assert!(strahd.starts_with("Mine\n") && strahd.ends_with("## Old notes\n\nHunts her\n"), "{strahd}");
    assert!(notebook::names(&root, "Curse").contains(&"Ireena".to_owned()));
    fs::remove_dir_all(root).unwrap();
}
