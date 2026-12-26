//! Commands and posts, with a stand-in for Discord.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::Duration;

use pnp_bot::{Config, chat};
use pnp_recorder::discord::{Order, Report, TextChannel};
use serde_json::{Value, json};
use tungstenite::Message;

/// What was sent to Discord: the request, whether it was signed with the token, and the text.
type Seen = (String, bool, Value);

fn api() -> (String, Receiver<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (sender, seen) = channel();
    thread::spawn(move || {
        let mut slowed = false;
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let lines: Vec<String> = reader.by_ref().lines().map_while(Result::ok).take_while(|line| !line.is_empty()).collect();
            let length = lines.iter().find_map(|line| line.to_lowercase().strip_prefix("content-length: ")?.parse().ok()).unwrap_or(0);
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let request = lines[0].trim_end_matches(" HTTP/1.1").to_owned();
            let signed = lines.iter().any(|line| line.eq_ignore_ascii_case("authorization: Bot secret"));
            let (status, answer) = if request.contains("/channels/13/") {
                ("403 Forbidden", r#"{"code": 50013, "message": "Missing Permissions"}"#)
            } else if request.contains("/channels/") && !std::mem::replace(&mut slowed, true) {
                ("429 Too Many Requests", r#"{"retry_after": 0.2}"#)
            } else {
                sender.send((request, signed, serde_json::from_slice(&body).unwrap())).unwrap();
                ("200 OK", "{}")
            };
            write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len()).unwrap();
        }
    });
    (address, seen)
}

fn command(id: &str, channel: &str, name: &str, options: Value) -> (&'static str, Value) {
    ("INTERACTION_CREATE", json!({"id": id, "token": format!("t{id}"), "type": 2, "guild_id": "1", "channel_id": channel, "member": {"user": {"id": "77"}},
        "data": {"name": name, "options": options}}))
}

#[test]
fn commands_are_answered_and_summaries_posted() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let gateway = format!("ws://{}", listener.local_addr().unwrap());
    let (events, receiver) = channel::<(&str, Value)>();
    thread::spawn(move || {
        let mut socket = tungstenite::accept(listener.accept().unwrap().0).unwrap();
        let mut send = |value: Value| socket.send(Message::text(value.to_string())).unwrap();
        send(json!({"op": 10, "d": {"heartbeat_interval": 45000}}));
        for (i, (kind, data)) in receiver.into_iter().enumerate() {
            send(json!({"op": 0, "s": i + 1, "t": kind, "d": data}));
        }
        thread::sleep(Duration::from_secs(5));
    });
    events.send(("READY", json!({"user": {"id": "9"}, "application": {"id": "42"}, "session_id": "s", "guilds": [{}],
        "resume_gateway_url": gateway}))).unwrap();
    events.send(("GUILD_CREATE", json!({"id": "1", "name": "Tavern", "channels": [
        {"id": "10", "type": 0, "name": "recaps"}, {"id": "11", "type": 2, "name": "Voice"}, {"id": "13", "type": 0, "name": "locked"}]}))).unwrap();

    let (api, seen) = api();
    let (orders, receiver) = channel();
    let (sender, reports) = channel();
    let config = Config { gateway, ..Config::new("secret".into()) };
    let running = thread::spawn(move || chat::run(&config, &api, &receiver, &sender, &AtomicBool::new(false)));
    let next = || reports.recv_timeout(Duration::from_secs(5)).unwrap();
    let sent = || seen.recv_timeout(Duration::from_secs(5)).unwrap();

    let text_channel = |id, name: &str| TextChannel { id, name: name.into() };
    assert_eq!(next(), Report::Channels { channels: vec![text_channel(13, "#locked"), text_channel(10, "#recaps")] });
    let (request, signed, body) = sent();
    assert_eq!((request.as_str(), signed), ("PUT /applications/42/commands", true));
    assert_eq!((&body[0]["name"], &body[1]["name"], &body[2]["name"]), (&json!("ask"), &json!("recap"), &json!("summary")));
    assert_eq!((&body[3]["name"], &body[4]["name"]), (&json!("note"), &json!("privacy")));

    // Not in every channel.
    orders.send(Order::Listen { channels: vec![10] }).unwrap();
    thread::sleep(Duration::from_millis(200));
    events.send(command("70", "13", "ask", json!([{"name": "question", "value": "Who?"}]))).unwrap();
    let (request, _, body) = sent();
    assert_eq!((request.as_str(), &body["type"], &body["data"]["flags"]), ("POST /interactions/70/t70/callback", &json!(4), &json!(64)));

    events.send(command("69", "10", "recap", json!([{"name": "character", "value": "Thorin"}]))).unwrap();
    assert_eq!(sent().2, json!({"type": 5, "data": {"flags": 64}}), "only they see it");
    let Report::Recap { id, user: 77, channel: 10, character, .. } = next() else { panic!("no recap") };
    assert_eq!((id.as_str(), character.as_str()), ("69", "Thorin"));
    orders.send(Order::Answer { id, text: "You fought.".into() }).unwrap();
    let (request, _, body) = sent();
    assert_eq!((request.as_str(), &body["flags"]), ("PATCH /webhooks/42/t69/messages/@original", &json!(68)));

    events.send(command("67", "10", "note", json!([{"name": "text", "value": "We owe Roe"}]))).unwrap();
    assert_eq!(sent().2, json!({"type": 5, "data": {"flags": 64}}), "only they see it");
    assert_eq!(next(), Report::Note { id: "67".into(), user: 77, name: String::new(), channel: 10, text: "We owe Roe".into() });

    events.send(command("68", "10", "privacy", Value::Null)).unwrap();
    assert_eq!(sent().2, json!({"type": 5, "data": {"flags": 64}}), "only they see it");
    assert_eq!(next(), Report::Privacy { id: "68".into(), channel: 10 });

    events.send(command("71", "10", "ask", json!([{"name": "question", "value": "Who is @everyone?"}]))).unwrap();
    assert_eq!(sent().2, json!({"type": 5}));
    assert_eq!(next(), Report::Question { id: "71".into(), user: 77, channel: 10, text: "Who is @everyone?".into() });
    orders.send(Order::Answer { id: "71".into(), text: format!("Nobody @everyone\n{}", "word ".repeat(500)) }).unwrap();
    let (request, signed, body) = sent();
    assert_eq!((request.as_str(), signed), ("PATCH /webhooks/42/t71/messages/@original", false));
    assert_eq!(body["allowed_mentions"], json!({"parse": []}));
    assert!(body["content"].as_str().unwrap().starts_with("Nobody") && body["content"].as_str().unwrap().len() <= 2000);
    assert_eq!(sent().0, "POST /webhooks/42/t71"); // the rest
    orders.send(Order::Answer { id: "71".into(), text: "Again".into() }).unwrap(); // was answered

    events.send(command("72", "10", "summary", json!([{"name": "session", "value": 7}]))).unwrap();
    assert_eq!(sent().0, "POST /interactions/72/t72/callback");
    assert_eq!(next(), Report::Summary { id: "72".into(), channel: 10, number: Some(7) });

    // The first try is told to wait.
    orders.send(Order::Post { session: "/a".into(), channel: 10, text: "It began.".into() }).unwrap();
    let (request, signed, body) = sent();
    assert_eq!((request.as_str(), signed, &body["content"]), ("POST /channels/10/messages", true, &json!("It began.")));
    assert_eq!(next(), Report::Posted { session: "/a".into(), error: String::new() });
    orders.send(Order::Post { session: "/b".into(), channel: 13, text: "x".into() }).unwrap();
    let Report::Posted { error, .. } = next() else { panic!() };
    assert!(error.contains("Send Messages"), "{error}");
    orders.send(Order::Announce { channel: 13, text: "x".into() }).unwrap();
    assert_eq!(next(), Report::Unannounced { text: error });

    events.send(("CHANNEL_DELETE", json!({"id": "13", "type": 0, "guild_id": "1"}))).unwrap();
    assert_eq!(next(), Report::Channels { channels: vec![text_channel(10, "#recaps")] });
    // What was said last is still sent when the recorder quits.
    orders.send(Order::Announce { channel: 10, text: "It has stopped.".into() }).unwrap();
    drop(orders);
    assert_eq!(running.join().unwrap(), Ok(()));
    let (request, _, body) = sent();
    assert_eq!((request.as_str(), &body["content"]), ("POST /channels/10/messages", &json!("It has stopped.")));
}
