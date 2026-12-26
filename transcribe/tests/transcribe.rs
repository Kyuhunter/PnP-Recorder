//! Transcribes sessions with a simulated service.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use pnp_recorder::capture::TrackWriter;
use pnp_recorder::flac::{BLOCK, RATE};
use pnp_recorder::session::{Session, Track};
use pnp_recorder::transcript::{Engine, Transcript, allowed_host};
use pnp_transcribe::client::Client;
use pnp_transcribe::local::save_checked;
use pnp_transcribe::run;
use pnp_transcribe::speech::{MAX_BLOCKS, Piece, Said, Turn, assign, find_turns, is_sound, offsets, pack, seconds};

/// Two people taking turns, given as (from, to, pitch) in seconds, and a muted one.
fn session(name: &str) -> PathBuf {
    let library = std::env::temp_dir().join(format!("pnp-transcribe-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&library);
    let mut session = Session::create(&library, "Test", None).unwrap();
    let tracks: [(&str, bool, &[(f64, f64, f64)]); 3] = [
        ("Mic", false, &[(1.0, 3.0, 300.0), (9.0, 11.0, 300.0), (50.0, 52.0, 300.0)]),
        ("Ben", false, &[(4.0, 8.0, 500.0)]),
        ("Ana (Discord)", true, &[(1.0, 3.0, 300.0)]),
    ];
    for (i, (name, muted, tones)) in tracks.into_iter().enumerate() {
        let file = format!("{i}.flac");
        let mut writer = TrackWriter::create(&session.folder.join(&file), &session.folder.join(format!("{i}.peaks")),
            Instant::now()).unwrap();
        for block in 0..60 * 20 {
            writer.append(Box::new(std::array::from_fn(|i| {
                let time = (block * BLOCK + i / 2) as f64 / RATE as f64;
                let tone = tones.iter().find(|(from, to, _)| (*from..*to).contains(&time));
                tone.map_or(0, |(.., pitch)| ((time * pitch * std::f64::consts::TAU).sin() * 5000.0) as i16)
            })));
        }
        assert_eq!(writer.finish(60.0), "");
        session.tracks.push(Track { muted, mic: i == 0, ..Track::new(name, file, String::new()) });
    }
    session.duration = Some(60.0);
    session.save().unwrap();
    session.folder
}

struct Seen {
    head: String,
    form: String,
    samples: Vec<i16>,
}

/// Answers every request with the next status and the text "pitch 300" for a
/// 300 Hz tone. With times, there is one segment per second.
fn service(statuses: &'static [u16]) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let log = seen.clone();
    thread::spawn(move || for stream in listener.incoming() {
        let (mut stream, log) = (stream.unwrap(), log.clone());
        thread::spawn(move || {
            let mut input = BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                if input.read_line(&mut head).unwrap() == 0 { return }
            }
            let length = head.to_lowercase().split("content-length: ").nth(1).unwrap()
                .lines().next().unwrap().parse().unwrap();
            let mut body = vec![0; length];
            input.read_exact(&mut body).unwrap();
            let start = body.windows(4).position(|w| w == b"RIFF").unwrap();
            let size = u32::from_le_bytes(body[start + 40..start + 44].try_into().unwrap()) as usize;
            assert_eq!(&body[start + 24..start + 28], 16000u32.to_le_bytes());
            let samples: Vec<i16> = body[start + 44..][..size].chunks(2).map(|s| i16::from_le_bytes([s[0], s[1]])).collect();
            let pitch = |samples: &[i16]| {
                let rises = samples.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count();
                (rises as f64 * 16000.0 / samples.len() as f64 / 100.0).round() as i32 * 100
            };
            let form = String::from_utf8_lossy(&body[..start]).into_owned();
            let answer = if form.contains("verbose_json") {
                let segments: Vec<_> = samples.chunks(16000).enumerate().filter(|(_, s)| pitch(s) > 0).map(|(i, s)|
                    serde_json::json!({ "start": i, "end": i + 1, "text": format!(" {}", pitch(s)) })).collect();
                serde_json::json!({ "segments": segments })
            } else {
                // Without the padding and the silence.
                serde_json::json!({ "text": format!("pitch {}", pitch(&samples[8000..24000])) })
            };
            let status = {
                let mut log = log.lock().unwrap();
                log.push(Seen { head, form, samples });
                statuses.get(log.len() - 1).copied().unwrap_or(200)
            };
            let answer = if status == 200 { answer } else { serde_json::json!({ "error": { "message": "Nope." } }) }.to_string();
            let _ = write!(stream, "HTTP/1.1 {status} X\r\nRetry-After: 0.1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len());
        });
    });
    (url, seen)
}

fn online(url: &str, model: &str) -> Engine {
    Engine::Online { url: url.into(), model: model.into() }
}

#[test]
fn a_session_becomes_a_transcript_with_names_and_times() {
    let folder = session("names");
    let (url, seen) = service(&[500, 429]); // both are worth another try
    let client = Client::new(&url, "gpt-transcribe", "de", Some("sk-test".into()));
    let done = Mutex::new(Vec::new());
    run(&folder, &client, &online(&url, "gpt-transcribe"), "de", &[], &|p| done.lock().unwrap().push(p)).unwrap();
    let transcript = Transcript::load(&folder).unwrap();
    let lines: Vec<_> = transcript.lines.iter().map(|l| (l.start.round(), l.speaker.as_str(), l.text.as_str())).collect();
    assert_eq!(lines, [(1.0, "Ana", "pitch 300"), (4.0, "Ben", "pitch 500"), (9.0, "Ana", "pitch 300"),
        (50.0, "Ana", "pitch 300")]);
    assert_eq!(done.lock().unwrap().last(), Some(&1.0));
    let mut renamed = Session::load(&folder).unwrap();
    renamed.rename_track(1, "Thorin");
    let changed = Transcript::load_for(&renamed).unwrap().unwrap();
    assert_eq!((&*changed.lines[0].speaker, &*changed.lines[1].speaker), ("Ana", "Thorin"));
    let text = fs::read_to_string(folder.join("transcript.txt")).unwrap();
    assert!(text.contains("] Thorin: pitch 500\n") && !text.contains("Ben"), "{text}");
    Transcript::load_for(&Session::load(&folder).unwrap()).unwrap();
    let text = fs::read_to_string(folder.join("transcript.txt")).unwrap();
    assert!(text.contains("] Ben: pitch 500\n"), "{text}");
    assert!(!folder.join("transcript.partial").exists());
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 6);
    for request in seen.iter() {
        assert!(request.head.starts_with("POST /v1/audio/transcriptions ") && request.head.contains("Bearer sk-test"));
        assert!(request.form.contains("name=\"languages[]\"\r\n\r\nde\r\n") && !request.form.contains("verbose_json"));
        let loudest = request.samples.iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!((18000..21000).contains(&loudest), "quiet speech is made louder: {loudest}");
    }
}

#[test]
fn an_interrupted_transcription_continues_where_it_stopped() {
    let folder = session("resume");
    let (url, seen) = service(&[200, 401, 401, 401]);
    let engine = online(&url, "whisper-x");
    let client = Client::new(&url, "whisper-x", "", None);
    let error = run(&folder, &client, &engine, "", &[], &|_| ()).unwrap_err();
    assert_eq!(error, "The service rejected the API key. Nope.");
    assert!(Transcript::load(&folder).is_none());
    let before = seen.lock().unwrap().len();
    assert_eq!(before, 2); // one for each person
    run(&folder, &Client::new(&service(&[]).0, "whisper-x", "", None), &engine, "", &[], &|_| ()).unwrap();
    let transcript = Transcript::load(&folder).unwrap();
    assert_eq!(transcript.lines.iter().map(|l| (l.start.round(), l.speaker.as_str())).collect::<Vec<_>>(),
        [(1.0, "Ana"), (4.0, "Ben"), (9.0, "Ana"), (50.0, "Ana")]);
    assert!(transcript.lines[1].text.contains("500 500 500"));
    assert_eq!(seen.lock().unwrap().len(), before);
}

#[test]
fn speech_is_found_and_split_sensibly() {
    let mut peaks = vec![0.004f32; 200 * 20]; // a noisy microphone
    peaks[100..160].fill(0.3);
    peaks[165..200].fill(0.2); // after a short pause
    peaks[300] = 0.5; // a click
    peaks[1000..2400].fill(0.3); // 70 seconds without a break
    peaks[1500] = 0.02;
    let turns = find_turns(0, &peaks);
    assert_eq!(turns[0], Turn { track: 0, start: 96, end: 204 });
    assert!(turns[1..].iter().all(|t| t.blocks() <= MAX_BLOCKS) && turns.len() == 4, "{turns:?}");
    assert_eq!((turns[1].start, turns[1].end, turns.last().unwrap().end), (996, 1500, 2404));
    assert!(turns.windows(2).all(|t| t[0].end <= t[1].start));
    assert_eq!(find_turns(0, &[0.0; 100]), []);
    assert_eq!(pack(turns.clone(), false).len(), 4);
}

#[test]
fn text_goes_to_the_right_turn() {
    let turns: Vec<_> = [(0, 40), (100, 140), (200, 240)].map(|(start, end)| Turn { track: 0, start, end }).into();
    let request = pack(turns, true).remove(0);
    let at = offsets(&request);
    assert_eq!((request.len(), at[1], seconds(40)), (3, 2.8, 2.0));
    let piece = |start: f64, end: f64, text: &str| Piece { span: Some((start, end)), text: text.into(), unsure: vec![(text.trim().into(), 0.1)] };
    let texts = |said: Vec<Said>| said.into_iter().map(|said| said.text).collect::<Vec<_>>();
    let pieces = [piece(0.0, 1.0, " a"), piece(1.0, 2.4, " b"), piece(2.5, 4.8, " c"), piece(at[2], 9.0, " d")];
    assert_eq!(assign(&request, &pieces)[0].unsure, [("a".to_owned(), 0.1), ("b".to_owned(), 0.1)]);
    assert_eq!(texts(assign(&request, &pieces)), ["a b", "c", "d"]);
    assert_eq!(texts(assign(&request[..1], &[Piece { span: None, text: " all ".into(), unsure: Vec::new() }])), ["all"]);
    assert!(is_sound("[Music]") && is_sound(" (laughs).") && is_sound("...") && !is_sound("(He) nods (twice)"));
    assert!(!is_sound("Hallo [lacht]") && is_sound(""));
}

#[test]
fn keys_and_voices_are_only_sent_encrypted() {
    assert_eq!(allowed_host("https://api.openai.com/v1"), Some("api.openai.com"));
    assert_eq!(allowed_host("http://localhost:8080/v1"), Some("localhost:8080"));
    for bad in ["http://example.com/v1", "http://localhost.example.com", "https://a@b.com", "ftp://x", "example.com", "https://"] {
        assert_eq!(allowed_host(bad), None, "{bad}");
    }
}

#[test]
fn damaged_downloads_are_refused() {
    let path = std::env::temp_dir().join(format!("pnp-download-{}.bin", std::process::id()));
    let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"; // of "abc"
    assert!(save_checked(&b"abd"[..], &path, 3, sha, &|_| ()).unwrap_err().contains("damaged"));
    assert!(!path.exists() && !path.with_extension("part").exists());
    save_checked(&b"abc"[..], &path, 3, sha, &|_| ()).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"abc");
    fs::remove_file(path).unwrap();
}

/// Answers with these JSON texts in turn, and passes on what was asked.
fn answers(texts: &'static [&'static str]) -> (String, std::sync::mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (sender, seen) = std::sync::mpsc::channel();
    thread::spawn(move || for (stream, text) in listener.incoming().zip(texts) {
        let mut stream = stream.unwrap();
        let mut input = BufReader::new(stream.try_clone().unwrap());
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            if input.read_line(&mut head).unwrap() == 0 { return }
        }
        let length = head.to_lowercase().split("content-length: ").nth(1).map_or(0, |rest| rest.lines().next().unwrap().parse().unwrap());
        let mut body = vec![0; length];
        input.read_exact(&mut body).unwrap();
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len()).unwrap();
        sender.send(head + &String::from_utf8(body).unwrap()).unwrap();
    });
    (url, seen)
}

#[test]
fn summaries_come_from_either_kind_of_service() {
    use pnp_recorder::summary::Prompt;
    use pnp_transcribe::chat::ask;
    let prompt = Prompt { system: "Be brief".into(), user: "word ".repeat(1000) };
    let (url, seen) = answers(&[
        r#"{"content": [{"type": "thinking", "thinking": "hm"}, {"type": "text", "text": "They won."}], "stop_reason": "end_turn"}"#,
        r#"{"content": [{"type": "text", "text": "They"}], "stop_reason": "max_tokens", "usage": {"input_tokens": 1200, "output_tokens": 32000}}"#,
        r#"{"choices": [{"message": {"content": "<think>hm</think>\nThey lost."}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 1010, "completion_tokens": 7}}"#,
        r#"{"choices": [{"message": {"content": "They"}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 300}}"#,
        r#"{"choices": [{"message": {"content": ""}, "finish_reason": "stop"}]}"#,
        r#"{"choices": [{"message": {"content": [{"type": "thinking", "thinking": [{"type": "text", "text": "hm"}]},
            {"type": "text", "text": "They fled."}]}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 1010}}"#,
    ]);
    let claude = format!("{url}/anthropic/v1");
    assert_eq!(ask(&claude, "claude-x", Some("sk-a"), &prompt, &|_, _| {}).unwrap(), "They won.");
    let request = seen.recv().unwrap();
    assert!(request.starts_with("POST /anthropic/v1/messages ") && request.to_lowercase().contains("anthropic-version: "), "{request}");
    assert!(request.contains("Bearer sk-a") && request.contains(r#""system":"Be brief""#), "{request}");
    let used = std::cell::Cell::new((0, 0));
    assert!(ask(&claude, "claude-x", Some("sk-a"), &prompt, &|sent, received| used.set((sent, received))).unwrap_err().contains("before its text was complete"));
    assert_eq!(used.get(), (1200, 32000)); // costs something all the same
    let other = format!("{url}/v1");
    assert_eq!(ask(&other, "x", None, &prompt, &|sent, received| used.set((sent, received))).unwrap(), "They lost.");
    assert_eq!(used.get(), (1010, 7));
    let request = seen.recv().and_then(|_| seen.recv()).unwrap();
    assert!(request.starts_with("POST /v1/chat/completions ") && !request.to_lowercase().contains("authorization"), "{request}");
    assert!(ask(&other, "x", None, &prompt, &|_, _| {}).unwrap_err().contains("only read a part"));
    assert!(ask(&other, "x", None, &prompt, &|_, _| {}).unwrap_err().contains("nothing"));
    assert_eq!(ask(&other, "mistral-x", Some("k"), &prompt, &|_, _| {}).unwrap(), "They fled.");
}

#[test]
fn names_are_passed_on_as_hints() {
    let folder = session("hints");
    let names: Vec<String> = ["Strahd", "a <b>", "Barovia"].into_iter().map(Into::into).chain((0..200).map(|i| format!("Name {i}"))).collect();
    for (model, hint) in [("whisper-x", "name=\"prompt\"\r\n\r\nStrahd, Barovia, Name 0, "),
        ("gpt-transcribe", "name=\"keywords[]\"\r\n\r\nBarovia\r\n"),
        ("voxtral-x", "name=\"context_bias\"\r\n\r\nBarovia\r\n")] {
        let (url, seen) = service(&[]);
        run(&folder, &Client::new(&url, model, "de", None).expect(&names), &online(&url, model), "de", &[], &|_| ()).unwrap();
        let seen = seen.lock().unwrap();
        assert!(seen[0].form.contains(hint) && !seen[0].form.contains("<b>") && !seen[0].form.contains("Name 100"), "{}", seen[0].form);
    }
}

#[test]
fn mistral_gets_what_it_understands() {
    let (url, seen) = answers(&[
        r#"{"model": "x", "text": "One. Two.", "language": null, "segments": [{"text": "One.", "start": 0.1, "end": 0.9},
            {"text": " Two.", "start": 1.0, "end": 1.5}], "usage": {}}"#,
        r#"{"model": "x", "text": "One.", "language": null, "segments": [], "usage": {}}"#,
    ]);
    let client = Client::new(&format!("{url}/v1"), "voxtral-x", "de", Some("k".into()));
    let pieces = client.transcribe(b"RIFF").unwrap();
    assert_eq!(pieces.iter().map(|p| p.span).collect::<Vec<_>>(), [Some((0.1, 0.9)), Some((1.0, 1.5))]);
    let request = seen.recv().unwrap();
    assert!(request.contains("name=\"timestamp_granularities\"\r\n\r\nsegment\r\n"), "{request}");
    assert!(request.contains("name=\"language\"\r\n\r\nde\r\n") && !request.contains("response_format"), "{request}");
    assert_eq!(client.transcribe(b"RIFF").unwrap()[0].text, "One."); // the text isn't lost without segments
}

#[test]
fn models_that_fit_are_listed() {
    use pnp_transcribe::models::list;
    const OPENAI: &str = r#"{"data": [{"id": "gpt-old", "created": 1}, {"id": "gpt-new", "created": 9}, {"id": "gpt-transcribe", "created": 5},
        {"id": "text-embedding-x", "created": 6}, {"id": "whisper-off", "created": 7, "active": false}]}"#;
    const MISTRAL: &str = r#"{"data": [{"id": "large", "capabilities": {"completion_chat": true, "audio_transcription": false}},
        {"id": "scribe", "capabilities": {"completion_chat": false, "audio_transcription": true}}, {"id": "large", "capabilities": {"completion_chat": true}},
        {"id": "gone", "deprecation": "2026-01-01", "capabilities": {"completion_chat": true}}]}"#;
    let (url, seen) = answers(&[OPENAI, OPENAI, MISTRAL, MISTRAL, r#"{"data": [{"id": "claude-x"}]}"#, r#"{"data": [{"id": "my-model"}]}"#, "{}"]);
    assert_eq!(list(&url, Some("k"), true).unwrap(), ["gpt-transcribe"]);
    let head = seen.recv().unwrap().to_lowercase();
    assert!(head.starts_with("get /models http") && head.contains("authorization: bearer k\r\n"), "{head}");
    assert_eq!(list(&url, Some("k"), false).unwrap(), ["gpt-new", "gpt-old"]);
    assert_eq!(list(&url, Some("k"), true).unwrap(), ["scribe"]);
    assert_eq!(list(&url, Some("k"), false).unwrap(), ["large"]);
    assert_eq!(list(&format!("{url}/anthropic/v1"), Some("k"), false).unwrap(), ["claude-x"]);
    let head = seen.iter().nth(3).unwrap().to_lowercase();
    assert!(head.starts_with("get /anthropic/v1/models?limit=1000 ") && head.contains("anthropic-version: "), "{head}");
    assert_eq!(list(&url, None, true).unwrap(), ["my-model"]); // nothing looks right, so all of them
    assert!(list(&url, None, true).is_err());
}

#[test]
fn the_helper_refuses_services_that_the_privacy_setting_forbids() {
    let ask = |privacy: &str| {
        let folder = std::env::temp_dir().join(format!("pnp-privacy-{}", std::process::id()));
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_pnp-transcribe")).env("XDG_CONFIG_HOME", &folder)
            .env("PATH", &folder) // no password store
            .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
        writeln!(child.stdin.take().unwrap(), r#"{{{privacy}"session":"/nowhere","language":"de","engine":{{"online":{{"url":"https://api.mistral.ai/v1","model":"m"}}}}}}"#).unwrap();
        String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
    };
    for level in ["germany", "local"] {
        let said = ask(&format!(r#""privacy":"{level}","#));
        assert!(said.contains("Your privacy setting is"), "{said}");
    }
    assert!(ask(r#""privacy":"eu","#).contains("There is no API key"));
    let said = ask(""); // must not be taken for "worldwide"
    assert!(!said.contains("There is no API key"), "{said}");
}

#[test]
fn doubts_are_about_words_if_possible() {
    use pnp_transcribe::client::doubts;
    use serde_json::json;
    let word = |text: &str, sure: f64| json!({ "word": text, "probability": sure });
    let segment = json!({ "text": " Hallo Barowja, das ist gut.", "avg_logprob": -2.0, "words": [word(" Hallo", 0.9), word(" Bar", 0.8),
        word("owja", 0.2), word(",", 0.1), word(" das", 0.1), word(" ist", 0.9), word(" gute", 0.9), word(".", 0.1)] });
    assert_eq!(doubts(&segment), [("Barowja".to_owned(), 0.2)]);
    assert_eq!(doubts(&json!({ "text": " All of it ", "avg_logprob": -2.0 }))[0].0, "All of it");
    assert!(doubts(&json!({ "text": "Fine", "avg_logprob": -0.2 })).is_empty() && doubts(&json!({ "text": "Unknown" })).is_empty());
}

#[test]
fn corrections_stay_when_transcribing_again() {
    let folder = session("again");
    let again = |corrections: &[(String, String)]| {
        let (url, _) = service(&[]);
        run(&folder, &Client::new(&url, "gpt-transcribe", "de", None), &online(&url, "gpt-transcribe"), "de", corrections, &|_| ()).unwrap();
        Transcript::load(&folder).unwrap()
    };
    let mut transcript = again(&[]);
    transcript.correct(0, "Hello there");
    transcript.correct(3, "");
    transcript.replace_for_good("500", "five");
    transcript.save(&folder).unwrap();
    let transcript = again(&[("300".into(), "three".into()), ("Hello".into(), "Bye".into())]);
    let texts: Vec<_> = transcript.lines.iter().map(|l| (l.start.round(), l.speaker.as_str(), l.text.as_str())).collect();
    assert_eq!(texts, [(1.0, "Ana", "Hello there"), (4.0, "Ben", "pitch five"), (9.0, "Ana", "pitch three")]);
    assert!(transcript.lines[0].fixed && !transcript.lines[1].fixed && transcript.removed.len() == 1);
    assert_eq!(again(&[]).lines[0].text, "Hello there"); // every time
}

#[test]
fn a_better_model_hears_doubtful_lines_only() {
    let folder = session("opinion");
    let (url, _) = service(&[]);
    run(&folder, &Client::new(&url, "gpt-transcribe", "de", None), &online(&url, "gpt-transcribe"), "de", &[], &|_| ()).unwrap();
    let mut transcript = Transcript::load(&folder).unwrap();
    assert!(!transcript.wants_opinion());
    for i in [0, 1, 3] {
        transcript.lines[i].unsure = vec![("pitch".into(), 0.1)];
    }
    transcript.lines[1].text = "Pitsch 500".into();
    transcript.save(&folder).unwrap();
    assert!(transcript.wants_opinion());
    let (url, seen) = service(&[]);
    pnp_transcribe::second_opinion(&folder, &Client::new(&url, "gpt-transcribe", "de", None), &[("300".into(), "three".into())], &|_| ()).unwrap();
    assert_eq!(seen.lock().unwrap().len(), 3);
    let transcript = Transcript::load(&folder).unwrap();
    assert_eq!(transcript.lines[1].other.as_deref(), Some("pitch 500"));
    assert_eq!(transcript.lines[0].other.as_deref(), Some("pitch three"));
    assert_eq!(transcript.lines[1].text, "Pitsch 500", "people decide");
    assert!(transcript.lines[2].other.is_none() && !transcript.wants_opinion());
}
