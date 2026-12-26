//! What is private stays private: tags in notes, and what players get to see.

use std::collections::BTreeMap;
use std::fs;

use pnp_recorder::ask::{self, Question};
use pnp_recorder::discord::{message, parts};
use pnp_recorder::notes::{is_private, shared, tagged};
use pnp_recorder::session::{Campaign, Session};
use pnp_recorder::{notebook, players, summary, threads};

#[test]
fn tags_tell_what_is_private() {
    assert_eq!(tagged(" Met Ireena ", 1, false), "Met Ireena #character");
    assert_eq!(tagged("Met Ireena #Character", 1, true), "Met Ireena #Character #private");
    assert_eq!(tagged("She lies", 8, true), "She lies #secret");
    assert_eq!(tagged("", 0, false), "");
    for line in ["x #private", "#Private x", "(#secret)", "x #private/npc", "x #private."] {
        assert!(is_private(line), "{line}");
    }
    for line in ["private", "x #privateer", "x #secret-door", "a#private", "x #quest"] {
        assert!(!is_private(line), "{line}");
    }
    assert_eq!(shared("- a\n- b #private\n  - c\n\n  - d\n- e\n\tf"), "- a\n\n- e\n\tf");
    assert_eq!(shared("# One\na\n## Plans #secret\nb\n### More\nc\n\n## Two\nd"), "# One\na\n## Two\nd");
}

#[test]
fn messages_suit_discord() {
    assert_eq!(message("### A\n#### B\n[[Strahd|the count]] and [[Ireena]] %%psst%%\n- plan #private\n[[x"),
        "### A\n**B**\nthe count and Ireena \n[[x");
    let long = format!("{}\n\n{}", "ä ".repeat(800), "b".repeat(4000));
    let cut = parts(&long);
    assert_eq!(cut.len(), 4);
    assert!(cut.iter().all(|part| part.chars().count() <= 1900 && !part.is_empty()));
    assert_eq!(cut.concat().replace(' ', ""), long.replace([' ', '\n'], ""));
    assert!(parts(" \n").is_empty());
}

#[test]
fn players_only_learn_what_is_approved_or_shared() {
    let base = std::env::temp_dir().join(format!("pnp-players-{}", std::process::id()));
    let (library, root) = (base.join("library"), base.join("notes"));
    fs::create_dir_all(root.join("Curse/Characters")).unwrap();
    let make = |number, text: &str, notes: &str| {
        let mut session = Session::create(&library, "", Some(Campaign { name: "Curse".into(), number })).unwrap();
        session.notes = notes.into();
        session.duration = Some(1.0);
        summary::save(&session.folder, text).unwrap();
        fs::write(session.folder.join("transcript.json"),
            r#"{"model": "x", "lines": [{"start": 0, "end": 1, "speaker": "GM", "text": "The vampire WHISPERED"}]}"#).unwrap();
        session.save().unwrap();
        session
    };
    let mut first = make(1, "The vampire [[Strahd]] INVITED us.\nTRAPLINE #private", "- the vampire was POLITE\n- the vampire is WEAK #secret");
    make(2, "The vampire UNAPPROVED", "the vampire UNSEEN");
    assert!(players::summary(&library, "Curse", None).contains("no approved summary yet"));
    first.approved = summary::checksum(&summary::load(&first.folder));
    first.approved_notes = summary::checksum(&shared(&first.notes));
    first.save().unwrap();
    fs::write(root.join("Curse/Strahd.md"), "---\nshared: true\n---\nThe vampire is OLD\nThe vampire FEARS sun #private").unwrap();
    fs::write(root.join("Curse/Plan.md"), "The vampire PLANS").unwrap();
    fs::write(root.join("Curse/Both.md"), "---\nshared: true\nprivate: true\n---\nThe vampire BOTH").unwrap();
    fs::write(root.join("Curse/Twin.md"), "---\nshared: true\n---\nThe vampire TWIN").unwrap();
    fs::write(root.join("Curse/Characters/Twin.md"), "The vampire TWIN").unwrap();

    let mut question = Question { library: library.clone(), notes: Some(root.clone()), campaign: "Curse".into(),
        about: "The vampire WINS. [[Plan]]".into(), player: true, before: Vec::new(), text: "What about the vampire?".into() };
    let user = ask::prompt(&question, "").unwrap().0.user;
    for known in ["INVITED", "POLITE", "OLD"] {
        assert!(user.contains(known), "{known}: {user}");
    }
    let private = ["TRAPLINE", "WEAK", "FEARS", "BOTH"]; // from everyone
    for hidden in ["UNAPPROVED", "UNSEEN", "PLANS", "TWIN", "WHISPERED", "WINS"].iter().chain(&private) {
        assert!(!user.contains(hidden), "{hidden}: {user}");
    }
    assert!(ask::search_prompt(&question).is_none()); // so transcripts don't count for players
    fs::write(root.join("Curse/Long.md"), format!("---\nshared: true\n---\n{}", "The sun is bright. ".repeat(2000))).unwrap();
    let user = ask::search_prompt(&question).unwrap().user;
    assert!(user.contains("Strahd") && user.contains("Long") && !["Plan", "Both", "Twin"].iter().any(|page| user.contains(page)), "{user}");
    fs::remove_file(root.join("Curse/Long.md")).unwrap();
    question.player = false;
    let user = ask::prompt(&question, "").unwrap().0.user;
    assert!(["UNAPPROVED", "UNSEEN", "PLANS", "WHISPERED", "WINS"].iter().all(|known| user.contains(known)), "{user}");
    assert!(!private.iter().any(|hidden| user.contains(hidden)), "{user}");

    let shown = players::summary(&library, "Curse", None);
    assert!(shown.starts_with("## Curse #1") && shown.ends_with("The vampire Strahd INVITED us."), "{shown}");
    assert_eq!(players::summary(&library, "Curse", Some(1)), shown);
    assert!(players::summary(&library, "Curse", Some(2)).contains("no approved summary of session 2"));
    assert!(!players::summary(&library, "Other", None).contains("INVITED"));

    // The note has everything, but a link to it doesn't give it away.
    notebook::write_session(&root, &first, &summary::load(&first.folder), notebook::Mode::Create).unwrap();
    let note = notebook::find(&root, &first).unwrap();
    assert!(fs::read_to_string(&note).unwrap().contains("the vampire is WEAK #secret"));
    let linked = notebook::with_pages(&format!("[[{}]]", note.file_stem().unwrap().to_str().unwrap()), Some(&root), "Curse").unwrap();
    assert!(linked.contains("POLITE") && !linked.contains("WEAK"), "{linked}");
    threads::add(&root, &first, "quest", "Find the sword").unwrap();
    threads::add(&root, &first, "quest", "Betray them #private").unwrap();
    assert_eq!(threads::open(&root, "Curse").len(), 1);

    // A note that was added later waits for its own approval, but the summary stays. Private ones don't matter.
    question.player = true;
    first.notes += "\n- the vampire LATER #private";
    first.save().unwrap();
    assert!(ask::prompt(&question, "").unwrap().0.user.contains("POLITE"));
    first.notes += "\n- the vampire AFTERWARDS";
    first.save().unwrap();
    let user = ask::prompt(&question, "").unwrap().0.user;
    assert!(user.contains("INVITED") && !user.contains("POLITE") && !user.contains("AFTERWARDS"), "{user}");
    assert_eq!(players::summary(&library, "Curse", None), shown);

    // Any change needs a new look.
    summary::save(&first.folder, "The vampire CHANGED").unwrap();
    assert!(!first.is_approved() && !players::summary(&library, "Curse", None).contains("CHANGED"));
    fs::remove_dir_all(&base).unwrap();
}

#[test]
fn pages_can_be_marked_in_many_ways() {
    let root = std::env::temp_dir().join(format!("pnp-marks-{}", std::process::id()));
    fs::create_dir_all(root.join("C")).unwrap();
    let seen = |text: &str| {
        fs::write(root.join("C/P.md"), text).unwrap();
        (notebook::pages(&root, "C").len() == 1, notebook::shared_pages(&root, "C").len() == 1)
    };
    for private in ["---\nprivate: true\n---\nX", "---\nPrivate: True\n---\nX", "---\nprivate: \"true\"\n---\nX", "---\nprivate: yes # really\n---\nX",
        "---\nprivate:\n---\nX", "---\r\nshared: true\r\nprivate: true\r\n---\r\nX", "\u{feff}---\nprivate: true\n---\nX",
        "---\ntags:\n  - npc\n  - private\n---\nX", "---\ntags: [npc, \"#secret\"]\n---\nX", "---\ntags: npc private/plot\n---\nX",
        "---\nshared: true\ntag: Secret\n---\nX", "---\na: b\n---\n\n#npc #private\n\nX", "#secret\nX"] {
        assert_eq!(seen(private), (false, false), "{private:?}");
    }
    for open in ["X", "---\nprivate: false\n---\nX", "---\nprivate: No\n---\nX", "---\ntags: [privateer]\n---\nprivate: true", "X\n---\nprivate: true\n---",
        "---\nshared: maybe\n---\nX", "---\nshared:\n---\nX"] {
        assert_eq!(seen(open), (true, false), "{open:?}");
    }
    for shared in ["---\nshared: true\n---\nX", "---\r\nshared: True\r\ntags: [npc]\r\n---\r\nX"] {
        assert_eq!(seen(shared), (true, true), "{shared:?}");
    }
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_channel_belongs_to_a_campaign() {
    let channels = BTreeMap::from([("A".to_owned(), 1), ("B".to_owned(), 1), ("C".to_owned(), 2)]);
    assert_eq!(players::campaign_of(&channels, 1, Some("B")), Some("B"));
    assert_eq!(players::campaign_of(&channels, 1, Some("C")), Some("A"));
    assert_eq!(players::campaign_of(&channels, 3, None), None);
}

#[test]
fn a_recap_knows_whose_it_is() {
    use pnp_recorder::session::{Track, discord_identity};
    let library = std::env::temp_dir().join(format!("pnp-own-recap-{}", std::process::id()));
    let mut session = Session::create(&library, "", Some(Campaign { name: "Curse".into(), number: 1 })).unwrap();
    session.tracks.push(Track { renamed: Some("Ben".into()), ..Track::new("xX_ben_Xx", "a.flac".into(), discord_identity(7)) });
    let about = summary::About { characters: "Ben plays Thorin, a dwarf. Ireena is Tatyana\nCleo spielt Mira".into(), ..Default::default() };
    let names = |campaign, user, name| players::names_of(std::slice::from_ref(&session), campaign, &about, user, name);
    assert_eq!(names("Curse", 7, "ben"), ["Ben", "xX_ben_Xx", "Thorin"]);
    assert_eq!(names("Curse", 8, "Cleo"), ["Cleo", "Mira"]);
    let mut entered = session.clone(); // what is entered at the track counts more
    entered.set_role(0, "Balin", false);
    assert_eq!(players::names_of(&[entered], "Curse", &about, 7, "ben"), ["Ben", "xX_ben_Xx", "Balin"]);
    assert_eq!(names("Curse", 8, "Ireena"), ["Ireena"], "that would tell a secret");
    assert_eq!(names("Other", 7, "benny"), ["benny"]);
    let asked = players::recap(&["A\n\nB".into(), "Thorin".into()]);
    assert!(asked.starts_with("A B / Thorin: "), "{asked}");
    fs::remove_dir_all(library).unwrap();
}

#[test]
fn players_can_check_where_everything_goes() {
    use pnp_recorder::settings::Settings;
    let read = |json: &str| Settings::read(json.as_bytes()).unwrap();
    let mistral = r#""summary": {"url": "https://api.mistral.ai/v1", "model": "mistral-5-flash"}"#;

    let text = players::privacy(&read(&format!(r#"{{{mistral}}}"#)), None);
    assert!(text.contains("Privacy level: Worldwide") && text.contains("**Recording:** not running"), "{text}");
    assert!(text.contains("**Transcripts are made by:** the computer that records\n"), "{text}");
    assert!(text.contains("answers are made by:** Mistral, in the EU. Gets text, but no audio"), "{text}");
    assert!(text.contains("not encrypted") && text.contains("kept until someone deletes it"), "{text}");

    // A service that isn't allowed gets nothing.
    let text = players::privacy(&read(&format!(r#"{{"privacy": "germany", "recorder": "Dana", {mistral}, "encryption": {{"on": true, "key": "SECRET", "store": "system"}},
        "cleanup": {{"mode": "sessions", "days": 30, "sessions": 3, "wait": true}}}}"#)), Some(false));
    assert!(text.contains("may only run in Germany") && text.contains("**running**") && !text.contains("Mistral"), "{text}");
    assert!(text.contains("answers are made by:** nobody at the moment"), "{text}");
    assert!(text.contains(" encrypted on Dana's computer") && !text.contains("game master") && !text.contains("not encrypted") && !text.contains("SECRET"), "{text}");
    assert!(text.contains("latest 3 sessions") && text.contains("not before there is a transcript"), "{text}");

    // Own addresses are not told, and voices are mentioned when they leave.
    let text = players::privacy(&read(r#"{"transcribe": {"online": true, "local_model": "", "url": "https://secret.example.com/v1",
        "online_model": "whisper", "language": "de"}}"#), Some(true));
    assert!(text.contains("another service, possibly outside the EU. It gets everyone's voices") && !text.contains("example"), "{text}");
    assert!(text.contains("paused, nothing is being recorded"), "{text}");
    assert_eq!(parts(&message(&text)).len(), 1, "fits into one message");
}

#[test]
fn players_are_told_about_recordings() {
    assert!(players::announcement("Strahd", None).contains("**Recording has started** for Strahd") && players::announcement("Strahd", None).contains("`/privacy`"));
    assert!(players::announcement("Strahd", Some(3725.0)).ends_with("for Strahd after 1:02:05."));
}
