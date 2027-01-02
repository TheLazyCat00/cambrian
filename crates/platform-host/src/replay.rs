//! What an app was told while it started, written down so that it can be
//! told the same again.
//!
//! A page rendered ahead of time is what its app built when it started
//! somewhere else. For the app to build the same page here, it has to be
//! given the same answers: the same random numbers, the same readings of
//! the clock, the same responses to its requests. A [`Recording`] holds
//! them. It rides in the page's document and is replayed while the app
//! starts; after that the app gets real answers.
//!
//! What the origin's store holds is not recorded: the app is always given
//! what is really there, since that is what the server could not know.
//!
//! A recording comes from the web, like the app it is for, and only ever
//! feeds that origin's own app, so it can tell the app nothing the origin
//! could not have told it some other way. An app that makes a secret out of
//! random numbers while it starts would get one its server already knows:
//! such an app should make it later, or not be rendered ahead of time.
//!
//! A [`Session`] is the same idea for an app's whole life: everything it
//! was called for and given, kept by the runtime as it happens, so that
//! the developer tools can start the app again and bring it to where it
//! was, or save what it was told for somebody else to run.

use serde::{Deserialize, Serialize};

use crate::{Event, NodeId, Request, Response};

pub use platform_core::replay::{MAX_ANSWERS, Recording};
use platform_core::replay::{MAX_CLOCK, MAX_RANDOM};

/// The most a session may hold, counted roughly in bytes. An app told
/// more than this is no longer written down, and cannot be replayed.
pub const MAX_SESSION: usize = 4 << 20;

/// What begins a file a session is saved in.
const SESSION_MAGIC: &[u8] = b"app-session 1\n";

/// Everything an app was told since it started, in order: enough to start
/// it again and bring it to where it was, or to see on another machine
/// what it did on this one.
///
/// An app learns about the world only through the browser, so this is all
/// of it: each thing it was called for, and what it was given when it
/// asked for random numbers, the time or something stored while it dealt
/// with that.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Session {
    /// The address the app was started from.
    pub url: String,
    pub steps: Vec<Step>,
}

/// One call into an app, and what it was given while it ran.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub heard: Heard,
    /// The random bytes it took, in order.
    pub random: Vec<u8>,
    /// Each reading of the clock.
    pub clock: Vec<u64>,
    /// What it found each time it read its store.
    pub storage: Vec<Option<Vec<u8>>>,
}

/// What an app was called for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Heard {
    /// To start.
    Start,
    Event(NodeId, Event),
    /// The answer to the request it numbered so.
    Response(u32, Result<Response, String>),
}

impl Heard {
    /// In a few words, for the developer tools.
    pub fn summary(&self) -> String {
        match self {
            Self::Start => "the start".to_owned(),
            Self::Event(node, event) => {
                let what = match event {
                    Event::Click => "a click",
                    Event::TextChanged(_) => "typing",
                    Event::Resized(_) => "a new size",
                    Event::PointerDown(_) => "a press",
                    Event::PointerUp(_) => "a release",
                    Event::PointerMoved(_) => "the pointer moving",
                    Event::Wheel(_) => "the wheel",
                    Event::KeyDown(_) => "a key",
                };
                format!("{what} on node {node}")
            }
            Self::Response(id, Ok(response)) => {
                format!("the answer to request {id} ({})", response.status)
            }
            Self::Response(id, Err(_)) => format!("request {id} failing"),
        }
    }
}

impl Step {
    pub fn new(heard: Heard) -> Self {
        Self {
            heard,
            random: Vec::new(),
            clock: Vec::new(),
            storage: Vec::new(),
        }
    }

    /// Roughly how many bytes the step takes to keep.
    pub fn weight(&self) -> usize {
        let heard = match &self.heard {
            Heard::Start => 0,
            Heard::Event(_, Event::TextChanged(text)) => text.len(),
            Heard::Event(_, Event::KeyDown(press)) => {
                16 + press.key.len() + press.text.as_ref().map_or(0, String::len)
            }
            Heard::Event(..) => 16,
            Heard::Response(_, Ok(response)) => {
                let headers = response.headers.iter();
                response.body.len()
                    + headers
                        .map(|(name, value)| name.len() + value.len())
                        .sum::<usize>()
            }
            Heard::Response(_, Err(error)) => error.len(),
        };
        let stored = self.storage.iter().flatten().map(Vec::len).sum::<usize>();
        32 + heard + self.random.len() + self.clock.len() * 8 + stored + self.storage.len()
    }
}

impl Session {
    /// The session as the bytes of a file.
    pub fn to_file(&self) -> Vec<u8> {
        let mut bytes = SESSION_MAGIC.to_vec();
        // Encoding these types to memory has no way to fail.
        bytes.extend(postcard::to_allocvec(self).unwrap_or_default());
        bytes
    }

    /// Reads a session from the bytes of a file it was saved in.
    pub fn from_file(bytes: &[u8]) -> Result<Self, String> {
        let rest = bytes
            .strip_prefix(SESSION_MAGIC)
            .ok_or("this is not a saved session")?;
        let session: Self =
            postcard::from_bytes(rest).map_err(|_| "the saved session is damaged")?;
        session.check()?;
        Ok(session)
    }

    /// Whether the session is within what one may hold.
    pub fn check(&self) -> Result<(), String> {
        let weight: usize = self.steps.iter().map(Step::weight).sum();
        match weight <= MAX_SESSION {
            true => Ok(()),
            false => Err("the session is too large".into()),
        }
    }
}

/// Where an app's answers come from.
pub(crate) enum Inputs {
    /// From the machine. The clock is read this much ahead, so that it
    /// carries on from where a replayed one left off.
    Live { clock_ahead: u64 },
    /// From the machine, and written down.
    Recording(Recording),
    /// The same every time, for the developer tools: random numbers from
    /// a fixed start, and a clock that counts its readings, each one a
    /// millisecond after the last.
    Repeatable { random: u64, readings: u64 },
    Replaying {
        recording: Recording,
        random_at: usize,
        clock_at: usize,
        /// Which answers have been given.
        given: Vec<bool>,
        clock_ahead: u64,
    },
}

impl Inputs {
    pub fn live() -> Self {
        Self::Live { clock_ahead: 0 }
    }

    pub fn replaying(recording: Recording) -> Self {
        Self::replaying_from(recording, 0)
    }

    /// As [`Inputs::replaying`], with a clock that is already ahead.
    pub fn replaying_from(recording: Recording, clock_ahead: u64) -> Self {
        Self::Replaying {
            given: vec![false; recording.answers.len()],
            recording,
            random_at: 0,
            clock_at: 0,
            clock_ahead,
        }
    }

    /// How far ahead of the machine's the clock reads.
    pub fn clock_ahead(&self) -> u64 {
        match self {
            Self::Live { clock_ahead } | Self::Replaying { clock_ahead, .. } => *clock_ahead,
            Self::Recording(_) | Self::Repeatable { .. } => 0,
        }
    }

    pub fn repeatable() -> Self {
        Self::Repeatable {
            random: 0x9e37_79b9_7f4a_7c15,
            readings: 0,
        }
    }

    /// Fills `bytes` with random bytes.
    pub fn random(&mut self, bytes: &mut [u8]) -> Result<(), getrandom::Error> {
        match self {
            Self::Live { .. } => getrandom::fill(bytes),
            Self::Repeatable { random, .. } => {
                for byte in bytes {
                    // xorshift: nothing is kept secret by these.
                    *random ^= *random << 13;
                    *random ^= *random >> 7;
                    *random ^= *random << 17;
                    *byte = (*random >> 32) as u8;
                }
                Ok(())
            }
            Self::Recording(recording) => {
                getrandom::fill(bytes)?;
                // Past what a recording may hold, the rest is not kept, and
                // a replay gets fresh bytes from there on.
                let room = MAX_RANDOM.saturating_sub(recording.random.len());
                recording
                    .random
                    .extend_from_slice(&bytes[..bytes.len().min(room)]);
                Ok(())
            }
            Self::Replaying {
                recording,
                random_at,
                ..
            } => {
                let recorded = &recording.random[*random_at..];
                let from_recording = bytes.len().min(recorded.len());
                bytes[..from_recording].copy_from_slice(&recorded[..from_recording]);
                *random_at += from_recording;
                getrandom::fill(&mut bytes[from_recording..])
            }
        }
    }

    /// What the clock reads, given what it really reads.
    pub fn clock(&mut self, now: u64) -> u64 {
        match self {
            Self::Live { clock_ahead } => now + *clock_ahead,
            Self::Repeatable { readings, .. } => {
                *readings += 1;
                *readings * 1_000_000
            }
            Self::Recording(recording) => {
                if recording.clock.len() < MAX_CLOCK {
                    recording.clock.push(now);
                }
                now
            }
            Self::Replaying {
                recording,
                clock_at,
                clock_ahead,
                ..
            } => match recording.clock.get(*clock_at) {
                Some(&recorded) => {
                    *clock_at += 1;
                    // The clock never goes back, so from here on it reads
                    // at least what the recording said.
                    *clock_ahead = (*clock_ahead).max(recorded.saturating_sub(now));
                    recorded
                }
                None => now + *clock_ahead,
            },
        }
    }

    /// The recorded answer to a request, if there is one not yet given.
    pub fn answer(&mut self, request: &Request) -> Option<Result<Response, String>> {
        let Self::Replaying {
            recording, given, ..
        } = self
        else {
            return None;
        };
        let found = recording
            .answers
            .iter()
            .zip(given.iter())
            .position(|((asked, _), given)| !given && asked == request)?;
        given[found] = true;
        Some(recording.answers[found].1.clone())
    }

    /// Ends a replay: answers are the machine's from here on. Returns how
    /// many requests were answered from the recording.
    pub fn go_live(&mut self) -> usize {
        let (clock_ahead, answered) = match self {
            Self::Replaying {
                clock_ahead, given, ..
            } => (*clock_ahead, given.iter().filter(|given| **given).count()),
            Self::Live { clock_ahead } => (*clock_ahead, 0),
            // What is the same every time stays so.
            Self::Recording(_) | Self::Repeatable { .. } => return 0,
        };
        *self = Self::Live { clock_ahead };
        answered
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Method;

    #[test]
    fn repeatable_answers_are_the_same_every_time_and_the_clock_counts_its_readings() {
        let run = || {
            let mut inputs = Inputs::repeatable();
            let mut bytes = [0; 24];
            inputs.random(&mut bytes).unwrap();
            let clock = [inputs.clock(77_000_000), inputs.clock(5), inputs.clock(900)];
            // Going live, as an app does once it has started, changes nothing.
            assert_eq!(inputs.go_live(), 0);
            (bytes, clock, inputs.clock(123_456_789))
        };
        let (bytes, clock, later) = run();
        assert_eq!(run(), (bytes, clock, later));
        assert_eq!(clock, [1_000_000, 2_000_000, 3_000_000]);
        assert_eq!(later, 4_000_000);
        // Not all one byte, nor a count.
        assert!(bytes.windows(2).any(|pair| pair[0] != pair[1]));
        assert!(bytes.iter().collect::<std::collections::HashSet<_>>().len() > 12);
    }

    fn request(url: &str) -> Request {
        Request {
            method: Method::Get,
            url: url.into(),
            headers: Vec::new(),
            body: None,
        }
    }

    #[test]
    fn a_replay_gives_what_was_recorded_and_then_carries_on_live() {
        let mut recording = Inputs::Recording(Recording::default());
        let mut first = [0; 12];
        recording.random(&mut first).unwrap();
        assert_eq!(recording.clock(5_000_000), 5_000_000);
        assert_eq!(recording.clock(900_000_000), 900_000_000);
        let Inputs::Recording(mut recorded) = recording else {
            unreachable!()
        };
        let answer = Ok(Response {
            status: 200,
            headers: Vec::new(),
            body: b"hello".to_vec(),
        });
        recorded.answers.push((request("/a"), answer.clone()));
        recorded.answers.push((request("/a"), Err("gone".into())));
        recorded.check().unwrap();

        let mut replay = Inputs::replaying(recorded);
        // The same bytes, however they are asked for, then fresh ones.
        let mut again = [0; 8];
        replay.random(&mut again).unwrap();
        assert_eq!(again, first[..8]);
        let mut rest = [0; 8];
        replay.random(&mut rest).unwrap();
        assert_eq!(rest[..4], first[8..]);
        // The same readings, though this machine's clock has barely started.
        assert_eq!(replay.clock(1_000_000), 5_000_000);
        assert_eq!(replay.clock(2_000_000), 900_000_000);
        // Then real time, carrying on from the last one: never backwards.
        assert_eq!(replay.clock(3_000_000), 901_000_000);
        // Each answer is given once, in the order it was recorded.
        assert_eq!(replay.answer(&request("/b")), None);
        assert_eq!(replay.answer(&request("/a")), Some(answer));
        assert_eq!(replay.answer(&request("/a")), Some(Err("gone".into())));
        assert_eq!(replay.answer(&request("/a")), None);
        assert_eq!(replay.go_live(), 2);
        assert_eq!(replay.clock(4_000_000), 902_000_000);
        assert_eq!(replay.answer(&request("/a")), None);
    }

    #[test]
    fn a_recording_is_bounded() {
        let mut recording = Recording::default();
        recording.check().unwrap();
        assert!(recording.is_empty());
        recording.clock = vec![0; MAX_CLOCK + 1];
        assert!(recording.check().is_err());
        let mut recording = Inputs::Recording(Recording::default());
        for _ in 0..MAX_CLOCK + 10 {
            recording.clock(1);
        }
        let mut bytes = vec![0; MAX_RANDOM + 10];
        recording.random(&mut bytes).unwrap();
        let Inputs::Recording(recorded) = recording else {
            unreachable!()
        };
        recorded.check().unwrap();
    }
}
