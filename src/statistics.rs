//! Who spoke for how long, from the waveforms, which stay when the audio is deleted.

use crate::capture::from_half;
use crate::session::Session;
use crate::turns::{find_turns, seconds};

#[derive(Clone, Debug, PartialEq)]
pub struct Speaker {
    pub name: String,
    /// The name with their role.
    pub label: String,
    /// Their first track.
    pub track: usize,
    pub seconds: f64,
    /// Their part of all speaking time, from 0 to 1.
    pub share: f64,
}

/// Everyone who is heard, the most talkative first. Muted tracks are left out,
/// because they are usually copies of others. `peaks` has the waveform of each track.
pub fn speakers(session: &Session, peaks: &[Vec<u16>]) -> Vec<Speaker> {
    let mut speakers: Vec<Speaker> = Vec::new();
    for (i, (track, peaks)) in session.tracks.iter().zip(peaks).enumerate().filter(|(_, (track, _))| !track.muted) {
        let peaks: Vec<f32> = peaks.iter().map(|peak| from_half(*peak)).collect();
        let time = seconds(find_turns(i, &peaks).iter().map(|turn| turn.blocks()).sum());
        let name = session.speaker(track);
        match speakers.iter_mut().find(|speaker| speaker.name == name) {
            Some(speaker) => speaker.seconds += time,
            None => speakers.push(Speaker { name: name.into(), label: session.label(track), track: i, seconds: time, share: 0.0 }),
        }
    }
    let all: f64 = speakers.iter().map(|speaker| speaker.seconds).sum();
    for speaker in speakers.iter_mut().filter(|_| all > 0.0) {
        speaker.share = speaker.seconds / all;
    }
    speakers.sort_by(|a, b| b.seconds.total_cmp(&a.seconds));
    speakers
}

/// Number of sessions in a campaign and their length together.
pub fn campaign<'a>(sessions: impl Iterator<Item = &'a Session>, name: &str) -> (usize, f64) {
    sessions.filter(|session| session.campaign.as_ref().is_some_and(|campaign| campaign.name == name))
        .fold((0, 0.0), |(count, length), session| (count + 1, length + session.length()))
}
