//! Notes for Obsidian, and what a language model is told.

use std::fs;
use std::path::PathBuf;

use pnp_recorder::pages::{self, Suggestion};
use pnp_recorder::settings::Settings;
use pnp_recorder::notebook::{Mode, Outcome, address, file_name, find, mentioned, names, with_pages, write_session};
use pnp_recorder::session::{Campaign, Session, Track};
use pnp_recorder::summary::{Material, prompt};
use pnp_recorder::transcript::Line;

/// An empty folder for notes, and two sessions of a campaign.
fn setup(name: &str) -> (PathBuf, Session, Session) {
    let folder = std::env::temp_dir().join(format!("pnp-notes-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    let root = folder.join("notes");
    fs::create_dir_all(&root).unwrap();
    let session = |number| Session::create(&folder.join("library"), "",
        Some(Campaign { name: "Curse: Strahd".into(), number })).unwrap();
    let (mut first, second) = (session(9), session(10));
    first.tracks.push(Track { renamed: Some("Thorin".into()), ..Track::new("Ben", "bot-01-ben.flac".into(), String::new()) });
    first.tracks.push(Track { mic: true, ..Track::new("Some microphone", "02.flac".into(), String::new()) });
    first.add_marker(1.0, "Ben joined");
    first.add_marker(65.0, "Boss fight");
    first.notes = "Bring dice".into();
    (root, first, second)
}

#[test]
fn a_session_becomes_a_note() {
    let (root, first, second) = setup("write");
    assert_eq!(write_session(&root, &first, "They met [[Strahd]].", Mode::Update).unwrap(), Outcome::Written);
    write_session(&root, &second, "", Mode::Update).unwrap();
    let path = find(&root, &first).unwrap();
    let date = &first.created[..10];
    assert_eq!(path, root.join(format!("Curse Strahd/Sessions/Curse Strahd 9 - {date}.md")));
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.starts_with(&format!("---\ncampaign: \"[[Curse Strahd]]\"\nsession: 9\ndate: {date}\n---\n")), "{text}");
    assert!(text.contains("**Players:** Thorin\n\n## Summary\n\nThey met [[Strahd]].\n\n## Notes\n\nBring dice\n\n\
        ## Markers\n\n- 0:01:05 Boss fight\n"), "{text}");
    let page = fs::read_to_string(root.join("Curse Strahd/Curse Strahd.md")).unwrap();
    let (a, b) = (page.find("Strahd 9 -").unwrap(), page.find("Strahd 10 -").unwrap());
    assert!(a < b, "in order: {page}");
}

#[test]
fn what_people_write_is_never_lost() {
    let (root, mut first, _) = setup("keep");
    write_session(&root, &first, "Old summary", Mode::Update).unwrap();
    first.noted = true;
    let path = find(&root, &first).unwrap();

    // Around the block, and with the note moved and renamed.
    let text = fs::read_to_string(&path).unwrap().replace("---\n\n%%", "---\nMine above\n%%") + "\nMine below\n";
    fs::remove_file(&path).unwrap();
    let path = root.join("Curse Strahd/The feast.md");
    fs::write(&path, text).unwrap();
    first.notes = "Bring more dice".into();
    assert_eq!(write_session(&root, &first, "Old summary", Mode::Update).unwrap(), Outcome::Written);
    assert_eq!(find(&root, &first).unwrap(), path);
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("Mine above") && text.contains("Mine below") && text.contains("more dice"), "{text}");
    assert!(fs::read_to_string(root.join("Curse Strahd/Curse Strahd.md")).unwrap().contains("- [[The feast]]"));

    // Other white space, as from a formatter, isn't a change.
    fs::write(&path, text.replace("## Notes\n\n", "## Notes\n")).unwrap();
    assert_eq!(write_session(&root, &first, "Old summary", Mode::Update).unwrap(), Outcome::Written);

    // Inside the block.
    fs::write(&path, fs::read_to_string(&path).unwrap().replace("Old summary", "My summary")).unwrap();
    first.notes = "No dice".into();
    for mode in [Mode::Update, Mode::Create] {
        assert_eq!(write_session(&root, &first, "Old summary", mode).unwrap(), Outcome::Left);
    }
    assert_eq!(write_session(&root, &first, "New summary", Mode::Add).unwrap(), Outcome::Written);
    let text = fs::read_to_string(&path).unwrap();
    for part in ["Mine above", "My summary", "Mine below", "New summary", "No dice"] {
        assert_eq!(text.matches(part).count(), 1, "{part}: {text}");
    }
    assert_eq!(text.matches("%% PnP Recorder").count(), 2, "{text}");
    assert_eq!(write_session(&root, &first, "Newer summary", Mode::Update).unwrap(), Outcome::Written);

    // Without the end of the block.
    fs::write(&path, fs::read_to_string(&path).unwrap().replace("%% PnP Recorder end %%", "")).unwrap();
    assert_eq!(write_session(&root, &first, "x", Mode::Update).unwrap(), Outcome::Left);

    // Deleted notes stay deleted, unless notes are set up again.
    fs::remove_file(&path).unwrap();
    assert_eq!(write_session(&root, &first, "x", Mode::Update).unwrap(), Outcome::Left);
    assert!(find(&root, &first).is_none());
    assert_eq!(write_session(&root, &first, "x", Mode::Create).unwrap(), Outcome::Written);
    // A folder that isn't there, such as on another drive, isn't made up.
    assert!(write_session(&root.join("gone"), &first, "x", Mode::Create).is_err() && !root.join("gone").exists());
}

#[test]
fn pages_give_names_and_material() {
    let (root, first, _) = setup("pages");
    write_session(&root, &first, "", Mode::Update).unwrap();
    fs::create_dir_all(root.join("Curse Strahd/People")).unwrap();
    fs::create_dir_all(root.join("Curse Strahd/.trash")).unwrap();
    fs::write(root.join("Curse Strahd/People/Ireena.md"), "A noble").unwrap();
    fs::write(root.join("Curse Strahd/.trash/Old.md"), "").unwrap();
    fs::write(root.join("House rules.md"), "Crits hurt").unwrap();
    assert_eq!(names(&root, "Curse: Strahd"), ["Ireena"]); // no session notes, and nothing from outside
    let text = with_pages("Gothic. [[ireena|She]] and [[House rules#Combat]], [[Ireena]]", Some(&root), "Curse: Strahd").unwrap();
    assert!(text.starts_with("Gothic.") && text.matches("A noble").count() == 1 && text.contains("Crits hurt"), "{text}");
    assert!(with_pages("[[Nobody]]", Some(&root), "Curse: Strahd").unwrap_err().contains("“Nobody”"));
    assert_eq!(with_pages("[[Nobody]]", None, "").unwrap(), "[[Nobody]]");

    let line = |speaker: &str, text: &str| Line { npc: String::new(), unsure: Vec::new(), fixed: false, other: None, start: 0.0, end: 1.0, speaker: speaker.into(), track: String::new(), text: text.into() };
    let lines = [line("Thorin", "Hello."), line("Thorin", "Who is there?"), line("Ana", "Me.")];
    let pages = names(&root, "Curse: Strahd");
    let material = Material { system: "", session: &first, lines: &lines, instructions: "Rhyme", setting: "Gothic", previous: "", pages: Some(&pages) };
    let asked = prompt(&material);
    assert!(asked.system.contains("[[Name]]") && asked.user.starts_with("<instructions>\nRhyme\n"), "{asked:?}");
    for part in ["<campaign>\nGothic\n", "<existing_pages>\nIreena\n", "<notes_taken>\nBring dice\n",
        "<transcript>\nThorin: Hello. Who is there?\nAna: Me.\n</transcript>", "Boss fight"] {
        assert!(asked.user.contains(part), "{part} in {}", asked.user);
    }
    assert!(!asked.user.contains("previous_session"));
    assert!(!prompt(&Material { pages: None, ..material }).system.contains("[["));
}

#[test]
fn names_of_files_work_as_links() {
    assert_eq!(file_name("Curse of Strahd #12 - 2026-12-24"), "Curse of Strahd 12 - 2026-12-24");
    assert_eq!(file_name("../a/b [c]|d"), "ab cd");
    assert_eq!(file_name(" .. "), "Untitled");
    assert_eq!(address("/a b/ö.md".as_ref()), "obsidian://open?path=%2Fa%20b%2F%C3%B6.md");
}

#[test]
fn pages_only_grow() {
    let (root, first, _) = setup("grow");
    write_session(&root, &first, "They met.", Mode::Update).unwrap();
    let folder = root.join("Curse Strahd");
    fs::create_dir_all(folder.join("People")).unwrap();
    let ireena = "---\ntype: npc\n---\nA noble %%secretly a queen%% of Barovia";
    fs::write(folder.join("People/Ireena.md"), ireena).unwrap();
    fs::write(folder.join("Villain.md"), "---\nprivate: true\n---\nIs Ben's father").unwrap();
    fs::write(folder.join("Ire.md"), "Anger").unwrap();
    let found = mentioned(&root, "Curse: Strahd", "IREENAs brother saw the villain, not Curse Strahd");
    assert_eq!(found.iter().map(|page| page.name.as_str()).collect::<Vec<_>>(), ["Ireena"]);
    assert!(found[0].text.contains("A noble  of Barovia") && !found[0].text.contains("queen"), "{found:?}");

    let suggestions = pages::parse("Sure!\n```json\n{\"pages\": [{\"name\": \"[[ireena]]\", \"kind\": \"character\", \"text\": \"Fled.\"},
        {\"name\": \"../Vallaki\", \"kind\": \"place\\nx: y\", \"text\": \"A town.\"}, {\"name\": \"Curse: Strahd\", \"text\": \"Hm\"},
        {\"name\": \"Ireena\", \"text\": \"Hid.\"}, {\"name\": \"Empty\", \"text\": \" \"}]}\n```", &[]).unwrap();
    assert_eq!(suggestions.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["ireena", "Vallaki", "Curse Strahd"]);
    let campaign = fs::read_to_string(folder.join("Curse Strahd.md")).unwrap();
    assert_eq!(pages::add(&root, &first, &suggestions).unwrap(), 2); // not the app's own page
    assert_eq!(pages::add(&root, &first, &suggestions).unwrap(), 0); // and nothing twice
    assert_eq!(fs::read_to_string(folder.join("Curse Strahd.md")).unwrap(), campaign);
    let note = format!("## [[Curse Strahd 9 - {}]]", &first.created[..10]);
    assert_eq!(fs::read_to_string(folder.join("People/Ireena.md")).unwrap(), format!("{ireena}\n\n{note}\n\nFled.\n\nHid.\n"));
    assert_eq!(fs::read_to_string(folder.join("Vallaki.md")).unwrap(), format!("---\ntype: placex y\n---\n\n{note}\n\nA town.\n"));

    assert!(pages::parse("I can't do that", &[]).is_err() && pages::parse("} {", &[]).is_err());
    assert_eq!(pages::parse("{\"pages\": []}", &[]).unwrap(), Vec::<Suggestion>::new());
    let gone = root.join("gone");
    assert!(pages::add(&gone, &first, &suggestions).is_err() && !gone.exists());
}

#[test]
fn campaigns_keep_what_was_said_before() {
    let settings = Settings::read(br#"{"campaign_texts": {"Curse": "Gothic", "": "One-shots"}}"#).unwrap();
    assert_eq!(settings.campaign_about["Curse"].setting, "Gothic");
    let saved = serde_json::to_vec(&settings).unwrap();
    let mut settings = Settings::read(&saved).unwrap();
    assert_eq!(settings.campaign_about[""].text(), "Setting:\nOne-shots");
    settings.campaign_about.get_mut("").unwrap().characters = "Ana leads".into();
    assert_eq!(settings.campaign_about[""].text(), "Setting:\nOne-shots\n\nWho plays whom:\nAna leads");
}

#[test]
fn questions_find_what_fits() {
    use pnp_recorder::ask::{Exchange, Question, clean, prompt};
    use pnp_recorder::transcript::Transcript;
    let (root, first, second) = setup("ask");
    first.save().unwrap();
    let mut other = Session::create(&root.join("../library"), "Elsewhere", Some(Campaign { name: "Other".into(), number: 1 })).unwrap();
    other.notes = "Ireena sings".into();
    other.save().unwrap();
    let folder = root.join("Curse Strahd");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("Ireena.md"), "A noble %%secret queen%%").unwrap();
    fs::write(folder.join("Villain.md"), "---\nprivate: true\n---\nBen's father").unwrap();
    pnp_recorder::summary::save(&second.folder, "The group promised to protect Ireena.").unwrap();
    // Long small talk, with one passage that matters.
    let mut lines: Vec<_> = (0..4000).map(|i| Line { npc: String::new(), unsure: Vec::new(), fixed: false, other: None, start: f64::from(i), end: f64::from(i) + 1.0, speaker: "Ana".into(),
        track: String::new(), text: "Und dann würfeln wir noch einmal zusammen".into() }).collect();
    lines[2000].text = "Wir haben dem Müller versprochen, die Mühle zu reparieren".into();
    fs::write(first.folder.join("transcript.json"), serde_json::to_vec(&Transcript { npcs: false, lines, ..Default::default() }).unwrap()).unwrap();

    let mut question = Question { library: root.join("../library"), notes: Some(root.clone()), player: false, campaign: "Curse: Strahd".into(),
        about: "Gothic".into(), before: Vec::new(), text: "Was war mit der Mühlen-Sache?".into() };
    let (asked, found) = prompt(&question, "").unwrap();
    assert!(asked.user.contains("die Mühle zu reparieren") && asked.user.contains(", 0:33:"), "{}", asked.user);
    for part in ["Gothic", "<page name=\"Ireena\">\nA noble", "promised to protect", "Bring dice", "<question>\nWas war mit"] {
        assert!(asked.user.contains(part), "{part} in {}", asked.user);
    }
    for part in ["queen", "father", "sings", "conversation"] {
        assert!(!asked.user.contains(part), "{part} in {}", asked.user);
    }
    assert!(asked.user.len() < 60_000, "{}", asked.user.len());
    assert!(found.starts_with("Looked at 1 page, 2 session records and "), "{found}");
    assert!(asked.user.find("Bring dice") < asked.user.find("promised to protect"), "oldest first");

    // A follow-up question is understood from the one before.
    question.before.push(Exchange { question: "Wer ist der Müller?".into(), answer: "Jemand mit einer Mühle.".into() });
    question.text = "Hat er noch etwas gesagt?".into();
    let asked = prompt(&question, "").unwrap().0;
    assert!(asked.user.contains("die Mühle zu reparieren") && asked.user.contains("Answer: Jemand mit"), "{}", asked.user);
    assert_eq!(clean(" **[[Ireena]]** fled. "), "Ireena fled.");
}

#[test]
fn names_come_from_who_plays_whom() {
    let about = |text: &str| pnp_recorder::summary::About { characters: text.into(), ..Default::default() }.names();
    assert_eq!(about("Ben plays Thorin Eisenfaust, a dwarf.\nAna is the game master"), ["Ben", "Thorin Eisenfaust", "Ana"]);
    assert_eq!(about("- Ana: Mira von Barovia (Elfe)\n- Der Spieler Ben spielt D'Artagnan"), ["Ana", "Mira", "Barovia", "Elfe", "Ben", "D'Artagnan"]);
    assert!(about("").is_empty());
}

#[test]
fn notes_follow_a_campaign_with_a_new_name() {
    use pnp_recorder::notebook::rename_campaign;
    let (root, mut first, second) = setup("rename");
    for session in [&first, &second] {
        write_session(&root, session, "", Mode::Create).unwrap();
    }
    let old = root.join("Curse Strahd");
    fs::write(old.join("Ireena.md"), "Lives in [[Curse Strahd]], see [[Curse Strahd|here]] and [[Curse Strahd 9]]").unwrap();
    rename_campaign(&root, "Curse: Strahd", "Barovia").unwrap();
    let new = root.join("Barovia");
    assert!(!old.exists() && new.join("Barovia.md").exists() && !new.join("Curse Strahd.md").exists());
    assert_eq!(fs::read_to_string(new.join("Ireena.md")).unwrap(), "Lives in [[Barovia]], see [[Barovia|here]] and [[Curse Strahd 9]]");
    first.move_to(Some(Campaign { name: "Barovia".into(), number: 9 }));
    assert!(first.title.starts_with("Barovia #9 - 20"), "{}", first.title);
    assert!(fs::read_to_string(find(&root, &first).unwrap()).unwrap().contains("campaign: \"[[Barovia]]\""));
    first.notes = "New".into();
    assert_eq!(write_session(&root, &first, "", Mode::Update).unwrap(), Outcome::Written, "not taken for edited");
    // Nothing is mixed with a folder that is already there.
    fs::create_dir(root.join("Other")).unwrap();
    assert!(rename_campaign(&root, "Barovia", "Other").is_err() && new.exists());
    rename_campaign(&root, "Unknown", "Whatever").unwrap();
}

#[test]
fn a_note_follows_its_session() {
    use pnp_recorder::notebook::move_session;
    let (root, first, second) = setup("move");
    for session in [&first, &second] {
        write_session(&root, session, "", Mode::Create).unwrap();
    }
    let path = find(&root, &first).unwrap();
    fs::write(&path, fs::read_to_string(&path).unwrap() + "\nMine\n").unwrap();
    let mut moved = first.clone();
    moved.move_to(Some(Campaign { name: "Other".into(), number: 3 }));
    move_session(&root, &first, &moved).unwrap();
    let text = fs::read_to_string(root.join("Other/Sessions").join(path.file_name().unwrap())).unwrap();
    assert!(text.starts_with("---\ncampaign: \"[[Other]]\"\nsession: 3\n") && text.contains("Mine"), "{text}");
    assert!(!path.exists());
    let page = fs::read_to_string(root.join("Curse Strahd/Curse Strahd.md")).unwrap();
    assert!(!page.contains("Strahd 9 -") && page.contains("Strahd 10 -"), "{page}");
    assert_eq!(write_session(&root, &moved, "", Mode::Update).unwrap(), Outcome::Written);
    assert!(fs::read_to_string(root.join("Other/Other.md")).unwrap().contains("Strahd 9 -"));
    // Titles given by hand stay.
    moved.title = "The feast".into();
    moved.move_to(None);
    assert_eq!((moved.title.as_str(), moved.campaign), ("The feast", None));
}

#[test]
fn open_threads_are_kept_in_a_list() {
    use pnp_recorder::threads::{open, page};
    let (root, first, second) = setup("threads");
    let campaign = "Curse: Strahd";
    assert!(open(&root, campaign).is_empty());
    for session in [&first, &second] {
        write_session(&root, session, "", Mode::Create).unwrap();
    }
    let answer = r#"{"pages": [], "new_threads": [{"kind": "quest", "text": "Find [[Ireena]]'s\nbrother"}, {"text": "Who rang the bell?"}, {"text": " "}]}"#;
    let suggestions = pages::parse(answer, &[]).unwrap();
    assert_eq!(pages::add(&root, &first, &suggestions).unwrap(), 2);
    assert_eq!(pages::add(&root, &second, &suggestions).unwrap(), 0, "nothing twice");
    let (a, b) = (find(&root, &first).unwrap(), find(&root, &second).unwrap());
    let (a, b) = (a.file_stem().unwrap().to_str().unwrap(), b.file_stem().unwrap().to_str().unwrap());
    let path = page(&root, campaign).unwrap();
    assert_eq!(path, root.join("Curse Strahd/Open threads.md"));
    let list = format!("- [ ] Find [[Ireena]]'s brother (quest, [[{a}]])\n- [ ] Who rang the bell? ([[{a}]])\n");
    assert_eq!(fs::read_to_string(&path).unwrap(), format!("---\ntype: open threads\n---\n\n{list}"));

    // People rename it and add their own, also hidden ones.
    let path = path.with_file_name("Offene Fäden.md");
    fs::rename(root.join("Curse Strahd/Open threads.md"), &path).unwrap();
    let text = fs::read_to_string(&path).unwrap() + "Mine:\n* [ ] Buy rope\n%%- [ ] The butler did it%%\n- [x] Old";
    fs::write(&path, &text).unwrap();
    let threads = open(&root, campaign);
    assert_eq!(threads.len(), 3, "{threads:?}");
    assert_eq!(threads[2], "Buy rope");
    assert!(names(&root, campaign).is_empty(), "it's no name to spell right");

    let answer = r#"{"pages": [], "done_threads": [{"number": 1, "text": "He is dead."}, {"number": 3}, {"number": 3}, {"number": 9}, {"number": 0}]}"#;
    let suggestions = pages::parse(answer, &threads).unwrap();
    assert_eq!(suggestions.len(), 2);
    assert_eq!(pages::add(&root, &second, &suggestions).unwrap(), 2);
    assert_eq!(fs::read_to_string(&path).unwrap(), text
        .replace(&format!("- [ ] Find [[Ireena]]'s brother (quest, [[{a}]])"), &format!("- [x] Find [[Ireena]]'s brother (quest, [[{a}]]) – done in [[{b}]]: He is dead."))
        .replace("* [ ] Buy rope", &format!("* [x] Buy rope – done in [[{b}]]")));
    assert_eq!(pages::add(&root, &second, &suggestions).unwrap(), 0, "done already");
    assert_eq!(open(&root, campaign).len(), 1);
    fs::write(&path, "---\nprivate: true\ntype: open threads\n---\n- [ ] Secret").unwrap();
    assert!(open(&root, campaign).is_empty() && page(&root, campaign).is_some());
}

#[test]
fn a_recap_looks_back_from_the_latest_summary() {
    use pnp_recorder::recap::{self, Kind};
    let (_, first, second) = setup("recap");
    let library = first.folder.parent().unwrap();
    let sessions = |running| recap::sessions(library, "Curse: Strahd", running);
    assert!(sessions(None).0.is_empty());
    pnp_recorder::summary::save(&first.folder, "They fled.").unwrap();
    let (found, missing) = sessions(None);
    assert_eq!((found.len(), missing.as_deref()), (1, Some(second.title.as_str())));
    assert_eq!(sessions(Some(&second.folder)).1, None, "it's being recorded");
    pnp_recorder::summary::save(&second.folder, "They hid.").unwrap();
    let (found, missing) = sessions(None);
    assert_eq!((found.len(), missing), (2, None));
    let asked = recap::prompt(Kind::Recap, "Curse", "A land", &found, &["Find him".into()], &[], "short").user;
    let at = |text: &str| asked.find(text).unwrap_or_else(|| panic!("{text} in {asked}"));
    assert!(at("A land") < at("They fled.") && at("They fled.") < at("<latest_session") && at("<latest_session") < at("They hid."));
    assert!(at("They hid.") < at("<open_threads>\nFind him") && at("Find him") < at("<wishes>\nshort"));

    // The preparation also gets notes and pages, but not what is private.
    let mut found = found;
    found[0].notes = "- LOUD bells\n- a TRAP #private".into();
    let page = pnp_recorder::notebook::Page { name: "Strahd".into(), text: "Proud".into() };
    let look = |kind| recap::prompt(kind, "Curse", "", &found, &[], std::slice::from_ref(&page), "");
    let asked = look(Kind::Preparation);
    assert!(asked.user.contains("LOUD") && !asked.user.contains("TRAP") && asked.user.contains("<page name=\"Strahd\">\nProud\n"), "{}", asked.user);
    assert!(asked.system.contains("game master") && !look(Kind::Recap).user.contains("Proud"));
    let folder = &first.folder;
    Kind::Preparation.save(folder, "Plan").unwrap();
    Kind::Recap.save(folder, "Before").unwrap();
    assert_eq!((Kind::Preparation.load(folder).as_str(), Kind::Recap.load(folder).as_str()), ("Plan", "Before"));
}

#[test]
fn a_structure_is_created_around_what_is_there() {
    use pnp_recorder::notebook::create_structure;
    let (root, first, _) = setup("structure");
    let (campaign, folder) = ("Curse: Strahd", root.join("Curse Strahd"));
    fs::create_dir_all(folder.join("Places")).unwrap();
    fs::write(folder.join("Places/Curse Strahd.md"), "Mine").unwrap();
    assert_eq!(create_structure(&root, campaign).unwrap(),
        ["Characters", "Factions", "Items", "Lore", "Sessions", "Curse Strahd", "Open threads"]);
    let page = fs::read_to_string(folder.join("Curse Strahd.md")).unwrap();
    fs::write(folder.join("Curse Strahd.md"), format!("My words\n{page}")).unwrap();
    assert!(create_structure(&root, campaign).unwrap().is_empty());
    // Sessions are still linked there, and new pages go where they belong.
    write_session(&root, &first, "", Mode::Create).unwrap();
    let page = fs::read_to_string(folder.join("Curse Strahd.md")).unwrap();
    assert!(page.starts_with("My words\n") && page.contains("- [[Curse Strahd 9 - "), "{page}");
    let suggest = |name: &str, kind: &str| Suggestion { name: name.into(), kind: kind.into(), text: "New".into(), ..Default::default() };
    pages::add(&root, &first, &[suggest("Ireena", "Character"), suggest("Bell", "sound")]).unwrap();
    assert!(folder.join("Characters/Ireena.md").exists() && folder.join("Bell.md").exists());
    assert_eq!(fs::read_to_string(folder.join("Places/Curse Strahd.md")).unwrap(), "Mine");
    assert!(create_structure(&root.join("gone"), campaign).is_err());
}

#[test]
fn searches_find_more_than_the_same_words() {
    use pnp_recorder::ask::{Question, answer, prompt, search_prompt};
    use pnp_recorder::transcript::{Line, Transcript};
    let (root, first, second) = setup("search");
    first.save().unwrap();
    let question = |text: &str| Question { library: root.join("../library"), notes: None, player: false, campaign: "Curse: Strahd".into(),
        about: String::new(), before: Vec::new(), text: text.into() };
    assert!(search_prompt(&question("Wer hat uns verraten?")).is_none(), "there is nothing to choose from");
    let mut lines: Vec<_> = (0..4000).map(|i| Line { npc: String::new(), unsure: Vec::new(), fixed: false, other: None, start: f64::from(i), end: f64::from(i) + 1.0, speaker: "Ana".into(),
        track: String::new(), text: "Und dann würfeln wir noch einmal zusammen".into() }).collect();
    lines[1000].text = "An der alten Wassermühle liegt ein Toter".into();
    lines[2000].text = "Es gibt drei Schlösser im Tal".into();
    lines[3000].text = "Für etwas Gold verkaufte Ismark die Gruppe".into();
    fs::write(second.folder.join("transcript.json"), serde_json::to_vec(&Transcript { npcs: false, lines, ..Default::default() }).unwrap()).unwrap();
    let finds = |text: &str, suggested: &str, wanted: &str| prompt(&question(text), suggested).unwrap().0.user.contains(wanted);
    assert!(finds("Was ist bei der Mühle?", "", "Wassermühle"), "a part of a word");
    assert!(finds("Wo steht das Schloss?", "", "drei Schlösser"), "another form");
    assert!(!finds("Wer hat uns verraten?", "", "verkaufte Ismark"));
    assert!(finds("Wer hat uns verraten?", "hintergangen, verkaufen, Verräter", "verkaufte Ismark"), "another word");

    // The model is asked twice. Without suggestions, it goes on with what there is.
    let asked = std::cell::RefCell::new(Vec::new());
    let ask = |suggest: Result<&str, &str>| answer(&question("Wer hat uns verraten?"), &|prompt| {
        asked.borrow_mut().push(prompt.user.clone());
        if prompt.system.contains("separated by commas") { suggest.map(Into::into).map_err(Into::into) } else { Ok("**Er**".into()) }
    }).unwrap().0;
    assert_eq!(ask(Ok("verkauft")), "Er");
    assert_eq!(asked.borrow().len(), 2);
    assert!(asked.borrow()[0].contains("Wer hat uns") && !asked.borrow()[0].contains("Wassermühle") && asked.borrow()[1].contains("verkaufte Ismark"));
    assert_eq!(ask(Err("busy")), "Er");
    assert_eq!(answer(&question("Wer?"), &|_| Err("No credit".into())), Err("No credit".into()));
}

#[test]
fn pages_are_looked_up() {
    use pnp_recorder::lookup::{find, load};
    let (root, ..) = setup("lookup");
    let folder = root.join("Curse Strahd/Characters");
    fs::create_dir_all(&folder).unwrap();
    for (name, text) in [("Ismark", "---\nprivate: true\n---\nBrother of [[Ireena|her]]"), ("Müller Ismar", "Bakes"), ("Der Turm", "Ismark hid here. Ismark!"),
        ("Inn", "Ismark drinks"), ("Schismarken", "x")] {
        fs::write(folder.join(name.to_owned() + ".md"), text).unwrap();
    }
    let entries = load(&root, "Curse: Strahd");
    let names = |query: &str| find(&entries, query).iter().map(|i| entries[*i].name.clone()).collect::<Vec<_>>();
    assert_eq!(names("ISMARK "), ["Ismark", "Schismarken", "Der Turm", "Inn"]);
    assert_eq!(names("ism"), ["Ismark", "Müller Ismar", "Schismarken", "Der Turm", "Inn"]);
    assert_eq!(names("muller"), ["Müller Ismar"]);
    assert!(names(" ").is_empty() && names("nobody").is_empty() && load(&root, "Other").is_empty());
    let ismark = entries.iter().find(|entry| entry.name == "Ismark").unwrap();
    assert!(ismark.private && ismark.text.starts_with("Brother of Ireena"), "{}", ismark.text);
}

#[test]
fn the_story_is_continued() {
    use pnp_recorder::recap::{Kind, story, summarized, told};
    use pnp_recorder::summary::save;
    let (_, first, second) = setup("story");
    let library = first.folder.parent().unwrap();
    let sessions = || summarized(library, "Curse: Strahd", None);
    assert!(sessions().is_empty());
    save(&first.folder, "They fled.\n- A TRAP #private").unwrap();
    assert_eq!((sessions().len(), told(&sessions())), (1, None));
    let asked = story("Curse", "A land", &sessions(), "short").user;
    assert!(asked.contains("A land") && asked.contains("They fled.") && !asked.contains("TRAP") && !asked.contains("<story_so_far>") && asked.contains("short"));
    Kind::Story.save(&first.folder, "Long ago").unwrap();
    save(&second.folder, "They hid.").unwrap();
    assert_eq!(told(&sessions()), Some(1));
    let asked = story("Curse", "", &sessions(), "").user; // only what is new
    assert!(asked.contains("<story_so_far>\nLong ago") && asked.contains("They hid.") && !asked.contains("They fled."), "{asked}");
    Kind::Story.save(&second.folder, "Since then").unwrap();
    assert_eq!(told(&sessions()), Some(0));
    let asked = story("Curse", "", &sessions(), "").user; // all of it, anew
    assert!(asked.contains("They fled.") && asked.contains("They hid.") && !asked.contains("Since then"), "{asked}");
    assert!(summarized(library, "Curse: Strahd", Some(&second.folder)).len() == 1 && summarized(library, "Other", None).is_empty());
}

#[test]
fn npcs_have_an_overview() {
    use pnp_recorder::npcs::write_overview;
    use pnp_recorder::transcript::Transcript;
    let (root, first, second) = setup("npcs");
    let (library, campaign) = (first.folder.parent().unwrap(), "Curse: Strahd");
    let page = root.join("Curse Strahd/NPCs.md");
    write_overview(&root, library, campaign).unwrap();
    assert!(!page.exists(), "nobody was found yet");
    write_session(&root, &first, "", Mode::Update).unwrap();
    let line = |speaker: &str, npc: &str| Line { start: 0.0, end: 1.0, speaker: speaker.into(), track: String::new(), text: "x".into(), npc: npc.into(), unsure: Vec::new(), fixed: false, other: None };
    let save = |session: &Session, lines| Transcript { lines, ..Default::default() }.save(&session.folder).unwrap();
    save(&first, vec![line("GM as Ilse", "Ilse"), line("GM", ""), line("GM as Ilse", "Ilse"), line("GM as Bat", "Bat"), line("Thorin", "Nobody")]);
    save(&second, vec![line("GM as ilse", "ilse")]);
    write_overview(&root, library, campaign).unwrap();
    let text = fs::read_to_string(&page).unwrap();
    assert!(text.contains(&format!("- [[Bat]]: 1 line in [[Curse Strahd 9 - {}]]\n", &first.created[..10])), "{text}");
    assert!(text.contains("- [[Ilse]]: 2 lines in [[Curse Strahd 9") && text.contains(&format!("]], 1 line in {}\n", second.title)) && !text.contains("Nobody"), "{text}");
    // It's no page for models, and no session.
    assert!(names(&root, campaign).is_empty());
    write_session(&root, &second, "", Mode::Update).unwrap();
    assert!(!fs::read_to_string(root.join("Curse Strahd/Curse Strahd.md")).unwrap().contains("NPCs"));
    // What people change is theirs.
    fs::write(&page, text.replace("2 lines", "Two lines")).unwrap();
    write_overview(&root, library, campaign).unwrap();
    assert!(fs::read_to_string(&page).unwrap().contains("Two lines"));
}

#[test]
fn words_are_found_everywhere() {
    use pnp_recorder::search::{Place, Query, Target, find};
    use pnp_recorder::transcript::Transcript;
    let (root, mut first, mut second) = setup("exact");
    let library = first.folder.parent().unwrap().to_owned();
    first.notes = "- 0:00:05 Die MÜHLE brennt\nBen war da".into();
    first.save().unwrap();
    second.campaign = None;
    second.save().unwrap();
    let line = |start: f64, text: &str| Line { start, end: start + 1.0, speaker: "Thorin".into(), track: String::new(), text: text.into(), npc: String::new(),
        unsure: Vec::new(), fixed: false, other: None };
    let long = format!("{} die Wassermühle {}", "vorher ".repeat(20), "nachher ".repeat(60));
    Transcript { lines: vec![line(1.0, "Wir haben Hunger"), line(7.0, &long)], ..Default::default() }.save(&first.folder).unwrap();
    pnp_recorder::summary::save(&first.folder, "They saw the [[Mühle]].").unwrap();
    pnp_recorder::summary::save(&second.folder, "Noch eine Mühle").unwrap();
    write_session(&root, &first, "They saw the [[Mühle]].", Mode::Update).unwrap();
    fs::write(root.join("Curse Strahd/Mühle.md"), "---\nprivate: true\n---\nSteht am Fluss.\nDie Mühle knarrt.").unwrap();
    let search = |text: &str, whole_words, campaign: Option<&str>| find(&Query { library: library.clone(), notes: Some(root.clone()),
        campaigns: vec!["Curse: Strahd".into()], campaign: campaign.map(Into::into), text: text.into(), whole_words });

    let found = search(" mühle ", false, Some("Curse: Strahd"));
    let places: Vec<_> = found.hits.iter().map(|h| (h.heading.as_str(), h.place.as_str(), h.hit.as_str())).collect();
    let title = first.title.as_str();
    assert_eq!(places, [("Mühle", "Private page", "Mühle"), ("Mühle", "Private page", "Mühle"), (title, "Notes", "MÜHLE"),
        (title, "Summary", "Mühle"), (title, "Thorin, 0:00:07", "mühle")], "what the app copied into the note isn't there twice");
    let last = &found.hits[4];
    assert!(last.before.starts_with("…") && last.before.ends_with(" die Wasser") && last.after.starts_with(" nachher") && last.after.len() < 200);
    assert_eq!(last.target, Target::Session(first.folder.clone(), Place::Line(7.0)));
    assert_eq!(search("mühle", true, Some("Curse: Strahd")).total, 4);
    assert_eq!(search("mühle", false, None).total, 6);
    assert_eq!((search("ben", false, None).total, search("ben", true, None).hits[1].place.as_str()), (3, "Notes")); // also "Ben joined"
    assert_eq!((search("steht am", false, None).total, search(" ", false, None).total, search("xyz", false, None).total), (1, 0, 0));

    // What people change in a session's note is only there.
    let note = find_note(&root, &first);
    fs::write(&note, fs::read_to_string(&note).unwrap().replace("They saw", "They burned")).unwrap();
    assert_eq!(search("burned", false, None).hits[0].place, "Page");
}

fn find_note(root: &std::path::Path, session: &Session) -> PathBuf {
    pnp_recorder::notebook::find(root, session).unwrap()
}
