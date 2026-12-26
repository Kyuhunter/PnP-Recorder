//! Runs the bot for the recorder, which gives orders and gets reports.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use pnp_recorder::bot::{Order, Report, VoiceChannel, clock};
use pnp_recorder::vault::{self, Key};

use crate::record::{Players, nicknames, person_name};
use crate::{Bot, BotEvent};

struct Call {
    players: Players,
    folder: PathBuf,
    guild: u64,
    /// Whose voice the recorder already gets from the microphone.
    own: Option<u64>,
    /// The bot's nickname from before, once it has been changed.
    nickname: Option<Option<String>>,
}

fn channels(bot: &Bot) -> Vec<VoiceChannel> {
    let mut channels: Vec<_> = bot.channels.iter().map(|(id, channel)| {
        let guild = bot.guilds.get(&channel.guild).filter(|_| bot.guilds.len() > 1);
        let name = guild.map_or(channel.name.clone(), |guild| format!("{guild} / {}", channel.name));
        let members: Vec<_> = bot.people_in(*id).map(|(user, person)| (user, person.name.clone())).collect();
        VoiceChannel { id: *id, name, people: members.len(), members }
    }).collect();
    channels.sort_by(|a, b| a.name.cmp(&b.name));
    channels
}

/// When it was this time on the clock that all programs share.
fn instant(time: f64) -> Instant {
    let now = Instant::now();
    now.checked_sub(Duration::from_secs_f64((clock() - time).max(0.0))).unwrap_or(now)
}

/// Runs until `stop` is set or no more orders can come. `owner` is the bot's
/// owner, who uses the recorder unless an order says otherwise.
pub fn run(bot: &mut Bot, owner: Option<u64>, rename: &dyn Fn(u64, Option<String>), orders: &Receiver<Order>,
    report: &dyn Fn(Report), stop: &AtomicBool) -> Result<(), String> {
    let mut known = None;
    let mut call: Option<Call> = None;
    let mut fatal = None;
    let (mut next_check, mut next_levels) = (Instant::now(), Instant::now());

    let finish = |bot: &mut Bot, call: Option<Call>, duration: Option<f64>| {
        bot.leave();
        let Some(call) = call else { return report(Report::Finished { errors: Vec::new() }) };
        let duration = duration.unwrap_or(call.players.elapsed());
        let errors = call.players.finish(duration, &call.folder);
        if let Some(nickname) = call.nickname {
            rename(call.guild, nickname);
        }
        report(Report::Finished { errors });
    };

    loop {
        let order = orders.try_recv();
        if stop.load(Relaxed) || matches!(order, Err(TryRecvError::Disconnected)) {
            if call.is_some() {
                finish(bot, call, None);
            }
            return Ok(());
        }
        match order {
            Ok(Order::Record { channel, folder, started, key, own }) => {
                let encrypted = key.is_some();
                if let Some(key) = key.and_then(|key| Key::from_recovery(&key)) {
                    vault::write_with(key);
                }
                let started = instant(started);
                let guild = bot.channels.get(&channel).map_or(0, |c| c.guild);
                call = Some(Call { players: Players::new(&folder, started, encrypted), folder, guild, own: own.or(owner), nickname: None });
                if let Err(text) = bot.join(channel) {
                    report(Report::Lost { text });
                }
            }
            Ok(Order::Pause { elapsed }) => if let Some(call) = &mut call { call.players.pause(elapsed) },
            Ok(Order::Resume { started }) => if let Some(call) = &mut call { call.players.resume(instant(started)) },
            Ok(Order::Stop { duration }) => {
                finish(bot, call.take(), Some(duration));
                if let Some(error) = fatal {
                    return Err(error);
                }
            }
            Err(_) => {}
        }

        let now = Instant::now();
        if now >= next_check {
            next_check = now + Duration::from_millis(500);
            let current = channels(bot);
            if known.as_ref() != Some(&current) {
                report(Report::Channels { channels: current.clone() });
                known = Some(current);
            }
            for text in call.iter_mut().flat_map(|call| call.players.new_problems()) {
                report(Report::Problem { text });
            }
        }
        if now >= next_levels && let Some(call) = &mut call {
            next_levels = now + Duration::from_millis(100);
            report(Report::Levels { levels: call.players.take_levels() });
        }

        let event = bot.next(Duration::from_millis(if call.is_some() { 20 } else { 100 }));
        let (Some(event), Some(call)) = (event, &mut call) else {
            continue;
        };
        match event {
            BotEvent::Audio(user, packet) => match call.players.audio(bot, user, &packet) {
                Ok(Some((name, file))) => {
                    let own = call.own == Some(user);
                    report(Report::Track { user, name, file, own });
                }
                Ok(None) => {}
                Err(text) => {
                    bot.leave();
                    report(Report::Lost { text });
                }
            },
            BotEvent::Joined(user) | BotEvent::Left(user) => {
                let what = if matches!(event, BotEvent::Joined(_)) { "joined" } else { "left" };
                let name = person_name(bot, user);
                call.players.log(&format!("{name} {what}"));
                let time = call.players.elapsed();
                report(Report::Moved { time, user, name, what: what.into() });
            }
            BotEvent::Log(text) => { call.players.log(&text); }
            BotEvent::Connected => {
                call.players.log("connected");
                if call.nickname.is_none() {
                    let (before, recording) = nicknames(bot);
                    rename(call.guild, Some(recording));
                    call.nickname = Some(before);
                }
                report(Report::Connected);
            }
            BotEvent::Ended(text) | BotEvent::Fatal(text) if fatal.is_some() => { call.players.log(&text); }
            BotEvent::Ended(ref text) | BotEvent::Fatal(ref text) => {
                call.players.log(text);
                if matches!(event, BotEvent::Fatal(_)) {
                    fatal = Some(text.clone());
                }
                bot.leave();
                report(Report::Lost { text: text.clone() });
            }
        }
    }
}
