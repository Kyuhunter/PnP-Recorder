//! What happens by itself: warnings while recording, and steps afterwards.

use std::fs;
use std::time::{Duration, Instant};

use pnp_recorder::after::{After, Step};
use pnp_recorder::session::{Campaign, Session};
use pnp_recorder::settings::Settings;
use pnp_recorder::watch::{State, Watch};
use pnp_recorder::{pages, summary};

#[test]
fn silent_and_missing_sources_are_noticed() {
    let start = Instant::now();
    let mut watch = Watch::default();
    let mut at = |seconds: u64, mic: State, bot: State| {
        let sources = [("mic".into(), "Scarlett".into(), mic), ("bot".into(), "Discord".into(), bot)];
        watch.update(start + Duration::from_secs(seconds), Duration::from_secs(120), &sources)
    };
    let none = (Vec::<String>::new(), Vec::<String>::new());
    use State::{Gone, Heard, Quiet};
    assert_eq!(at(0, Quiet, Heard), none);
    assert_eq!(at(119, Quiet, Heard), none);
    let text = vec!["Scarlett has been silent for 2 minutes.".to_owned()];
    assert_eq!(at(120, Quiet, Heard), (text.clone(), text.clone()));
    assert_eq!(at(121, Quiet, Heard), (text, vec![])); // still shown, but only told once
    assert_eq!(at(130, Heard, Heard), none);
    assert_eq!(at(200, Quiet, Heard), none);
    // Unplugged: for a moment, then for longer.
    assert_eq!(at(201, Gone, Heard), none);
    assert_eq!(at(203, Quiet, Heard), none);
    assert_eq!(at(210, Gone, Heard), none);
    let text = vec!["Scarlett is not being recorded. Is it connected?".to_owned()];
    assert_eq!(at(215, Gone, Heard), (text.clone(), text.clone()));
    assert_eq!(at(330, Gone, Quiet), (text, vec![]));
    // Back again, the time starts over.
    assert_eq!(at(341, Quiet, Heard), none);
    assert_eq!(at(460, Quiet, Heard), none);
    assert_eq!(at(461, Quiet, Heard).1.len(), 1);
}

#[test]
fn steps_follow_from_what_is_there() {
    let folder = std::env::temp_dir().join(format!("pnp-after-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    let mut session = Session::create(&folder, "", Some(Campaign { name: "Strahd".into(), number: 1 })).unwrap();
    let all = After { transcribe: true, summarize: true, pages: true };
    let some = After { pages: false, ..all };
    assert_eq!(After::default().next(&session, true), None);
    assert_eq!(After { transcribe: false, ..all }.next(&session, true), None);
    assert_eq!(all.next(&session, true), Some(Step::Transcribe));
    let transcript = |lines: &str| fs::write(session.folder.join("transcript.json"), format!("{{\"model\": \"\", \"lines\": [{lines}]}}")).unwrap();
    transcript("");
    assert_eq!(all.next(&session, true), None, "nothing was said");
    transcript(r#"{"start": 0, "end": 1, "speaker": "Ben", "text": "Hi"}"#);
    assert_eq!(After { summarize: false, ..all }.next(&session, true), None);
    assert_eq!(all.next(&session, true), Some(Step::Summarize));
    summary::save(&session.folder, "They met.").unwrap();
    assert_eq!((all.next(&session, true), all.next(&session, false), some.next(&session, true)), (Some(Step::Pages), None, None));
    pages::save(&session.folder, &[]).unwrap();
    assert_eq!(all.next(&session, true), None);
    pages::forget(&session.folder);
    session.campaign = None;
    assert_eq!(all.next(&session, true), None);
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn both_have_sensible_defaults() {
    let settings = Settings::read(b"{}").unwrap();
    assert_eq!((settings.silence(), settings.after), (Some(Duration::from_secs(300)), After::default()));
    assert_eq!(Settings::read(br#"{"silence": 0, "after": {"transcribe": true}}"#).unwrap().silence(), None);
}
