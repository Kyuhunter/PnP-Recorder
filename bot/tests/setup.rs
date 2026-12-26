//! Setting the bot up, with stand-ins for Discord and the password store.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;

use pnp_bot::setup;

#[test]
fn only_working_tokens_are_saved() {
    let folder = std::env::temp_dir().join(format!("pnp-setup-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (tool, secret) = (folder.join("secret-tool"), folder.join("secret"));
    std::fs::write(&tool, format!("#!/bin/sh\nif [ $1 = store ]; then cat > '{0}'; else cat '{0}'; fi\n",
        secret.display())).unwrap();
    std::fs::set_permissions(&tool, PermissionsExt::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", folder.display(), std::env::var("PATH").unwrap());
    // SAFETY: this is the only test in this program, and no other thread runs yet.
    unsafe { std::env::set_var("PATH", path) };

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let api = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || for stream in listener.incoming() {
        let mut stream = stream.unwrap();
        let lines: Vec<String> = BufReader::new(&stream).lines().map_while(Result::ok)
            .take_while(|line| !line.is_empty()).collect();
        let good = lines.iter().any(|line| line.eq_ignore_ascii_case("authorization: Bot good.token"));
        let (status, body) = match lines[0].split(' ').nth(1).unwrap() {
            _ if !good => ("401 Unauthorized", "{}"),
            "/applications/@me" => ("200 OK", r#"{"id": "42", "name": "Scribe", "bot_public": true}"#),
            "/users/@me/guilds" => ("200 OK", r#"[{"id": "1", "name": "Tavern"}, {"id": "2", "name": "Keep"}]"#),
            path => panic!("{path}"),
        };
        write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    });

    let none = setup::run(&api, "\n");
    assert!(!none.saved && none.error.is_empty());
    let bad = setup::run(&api, "bad.token");
    assert!(!bad.saved && bad.error.contains("doesn't accept") && !secret.exists(), "{bad:?}");
    assert!(!setup::run(&api, "two words").error.is_empty());

    let good = setup::run(&api, " Bot good.token\n");
    assert!(good.saved && good.error.is_empty(), "{good:?}");
    assert_eq!((good.name.as_str(), good.servers.as_slice()), ("Scribe", ["Tavern".to_owned(), "Keep".into()].as_slice()));
    assert!(good.public);
    assert_eq!(good.invite, "https://discord.com/oauth2/authorize?client_id=42&scope=bot&permissions=68160512");
    assert_eq!(std::fs::read_to_string(&secret).unwrap(), "good.token");

    setup::run(&api, "bad.token"); // doesn't replace the good one
    assert_eq!(setup::run(&api, ""), good);
    let offline = setup::run("http://127.0.0.1:1", "");
    assert!(offline.saved && offline.name.is_empty() && !offline.error.is_empty(), "{offline:?}");
    std::fs::write(&secret, "old.token").unwrap();
    assert!(setup::run(&api, "").error.contains("no longer accepts"));
    std::fs::remove_dir_all(&folder).unwrap();
}
