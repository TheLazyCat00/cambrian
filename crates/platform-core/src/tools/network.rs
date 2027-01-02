//! The record of one page's requests, for the developer tools: what was
//! asked, what came back, and how long each took. Whoever makes the
//! requests says what happened and when; this keeps it.

use std::collections::VecDeque;
use std::time::Duration;

/// The most requests kept; older ones are dropped.
pub const MAX_EXCHANGES: usize = 1000;
/// How much of a body is kept to look at.
pub const MAX_PREVIEW: usize = 64 << 10;

pub type ExchangeId = u64;
pub type Headers = Vec<(String, String)>;

/// Why a request was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Initiator {
    /// The browser asking what an address serves before choosing an engine.
    Probe,
    /// The browser downloading the app or document the tab shows.
    Navigation,
    /// An app, through the browser.
    App,
    /// A web page, inside its engine.
    Page,
}

impl Initiator {
    pub fn name(self) -> &'static str {
        match self {
            Initiator::Probe => "probe",
            Initiator::Navigation => "navigation",
            Initiator::App => "app",
            Initiator::Page => "page",
        }
    }
}

/// How far a request has got.
#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    /// Sent, with no answer yet.
    Waiting,
    /// The answer's head has come and its body is arriving.
    Receiving,
    Finished,
    /// It could not be made, or broke off. Says why.
    Failed(String),
    /// The browser refused to make it. Says why.
    Refused(String),
    /// Made inside an engine, which does not say what came back.
    Unobserved,
}

/// The head of an answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub status: u16,
    pub headers: Headers,
    /// How long after the request was sent it came.
    pub after: Duration,
}

/// One request and what came of it.
#[derive(Debug, Clone)]
pub struct Exchange {
    pub id: ExchangeId,
    pub initiator: Initiator,
    pub method: String,
    pub url: String,
    /// What the engine says the request is for, for a page's requests.
    pub purpose: Option<String>,
    pub request_headers: Headers,
    /// The start of the body sent, and its whole length.
    pub request_body: Vec<u8>,
    pub request_size: u64,
    /// When it was sent, from when the log began.
    pub started: Duration,
    pub progress: Progress,
    pub answer: Option<Answer>,
    /// The start of the body received, and how much has come in all.
    pub body: Vec<u8>,
    pub received: u64,
    /// How much of the network that took, where it is known: less than
    /// `received` if the answer was sent compressed.
    pub crossed: Option<u64>,
    /// How long it took from being sent, once it is over.
    pub took: Option<Duration>,
}

impl Exchange {
    /// The answer's media type, without parameters.
    pub fn media_type(&self) -> Option<&str> {
        let headers = &self.answer.as_ref()?.headers;
        let (_, value) = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))?;
        Some(value.split(';').next().unwrap_or("").trim())
    }

    /// How much of the network the answer's body took, as far as is known.
    pub fn transferred(&self) -> u64 {
        self.crossed.unwrap_or(self.received)
    }

    /// Whether it went wrong: not made, refused, or answered with an error.
    pub fn is_error(&self) -> bool {
        matches!(self.progress, Progress::Failed(_) | Progress::Refused(_))
            || self
                .answer
                .as_ref()
                .is_some_and(|answer| answer.status >= 400)
    }

    /// The last part of the address's path, with any query: what tells one
    /// request from another in a list.
    pub fn name(&self) -> &str {
        let rest = self
            .url
            .split_once("://")
            .map_or(self.url.as_str(), |(_, rest)| rest);
        let path = rest.split('#').next().unwrap_or(rest);
        let (before_query, _) = path.split_once('?').unwrap_or((path, ""));
        match before_query.trim_end_matches('/').rfind('/') {
            Some(slash) if slash + 1 < path.len() => &path[slash + 1..],
            // Nothing after the host: show the host.
            _ => path,
        }
    }

    /// The request as a `curl` command that makes it again.
    pub fn as_curl(&self) -> String {
        let quote = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
        let mut command = format!("curl -X {} {}", self.method, quote(&self.url));
        for (name, value) in &self.request_headers {
            command.push_str(&format!(" -H {}", quote(&format!("{name}: {value}"))));
        }
        if self.request_size > 0 {
            match std::str::from_utf8(&self.request_body) {
                Ok(body) if self.request_body.len() as u64 == self.request_size => {
                    command.push_str(&format!(" --data-raw {}", quote(body)));
                }
                // Not text, or not all kept: it cannot be written out.
                _ => command.push_str(" # the body is not shown"),
            }
        }
        command
    }
}

/// What is asked, for [`NetworkLog::begin`].
pub struct Asked<'a> {
    pub initiator: Initiator,
    pub method: &'a str,
    pub url: &'a str,
    pub headers: Headers,
    pub body: &'a [u8],
}

/// The requests of one page, oldest first. Every time is how long the
/// record had been running when the thing happened.
#[derive(Default)]
pub struct Record {
    exchanges: VecDeque<Exchange>,
    next: ExchangeId,
}

impl Record {
    pub fn new() -> Self {
        Self::default()
    }

    fn update(
        &mut self,
        now: Duration,
        id: ExchangeId,
        change: impl FnOnce(&mut Exchange, Duration),
    ) {
        if let Some(exchange) = self.exchanges.iter_mut().find(|entry| entry.id == id) {
            let since = now.saturating_sub(exchange.started);
            change(exchange, since);
        }
    }

    fn add(
        &mut self,
        now: Duration,
        asked: Asked,
        progress: Progress,
        purpose: Option<String>,
    ) -> ExchangeId {
        let id = self.next;
        self.next += 1;
        if self.exchanges.len() >= MAX_EXCHANGES {
            self.exchanges.pop_front();
        }
        let over = matches!(progress, Progress::Refused(_) | Progress::Failed(_));
        self.exchanges.push_back(Exchange {
            id,
            initiator: asked.initiator,
            method: asked.method.to_owned(),
            url: asked.url.to_owned(),
            purpose,
            request_headers: asked.headers,
            request_body: asked.body[..asked.body.len().min(MAX_PREVIEW)].to_vec(),
            request_size: asked.body.len() as u64,
            started: now,
            progress,
            answer: None,
            body: Vec::new(),
            received: 0,
            crossed: None,
            took: over.then_some(Duration::ZERO),
        });
        id
    }

    /// A request is being made.
    pub fn begin(&mut self, now: Duration, asked: Asked) -> ExchangeId {
        self.add(now, asked, Progress::Waiting, None)
    }

    /// A request the browser would not make.
    pub fn refused(&mut self, now: Duration, asked: Asked, why: String) {
        self.add(now, asked, Progress::Refused(why), None);
    }

    /// A request an engine made by itself, for `purpose`.
    pub fn observed(&mut self, now: Duration, asked: Asked, purpose: String) {
        self.add(now, asked, Progress::Unobserved, Some(purpose));
    }

    /// The head of the answer came.
    pub fn answered(&mut self, now: Duration, id: ExchangeId, status: u16, headers: Headers) {
        self.update(now, id, |exchange, after| {
            exchange.progress = Progress::Receiving;
            exchange.answer = Some(Answer {
                status,
                headers,
                after,
            });
        });
    }

    /// More of the answer's body came.
    pub fn received(&mut self, id: ExchangeId, bytes: &[u8]) {
        self.update(Duration::ZERO, id, |exchange, _| {
            exchange.received += bytes.len() as u64;
            let room = MAX_PREVIEW.saturating_sub(exchange.body.len());
            exchange
                .body
                .extend_from_slice(&bytes[..bytes.len().min(room)]);
        });
    }

    /// The answer's body has taken `bytes` of the network so far, which
    /// is not what was received if it is sent compressed.
    pub fn crossed(&mut self, id: ExchangeId, bytes: u64) {
        self.update(Duration::ZERO, id, |exchange, _| {
            exchange.crossed = Some(bytes);
        });
    }

    /// The answer is complete.
    pub fn finished(&mut self, now: Duration, id: ExchangeId) {
        self.update(now, id, |exchange, took| {
            exchange.progress = Progress::Finished;
            exchange.took = Some(took);
        });
    }

    /// The request could not be made, or its answer broke off.
    pub fn failed(&mut self, now: Duration, id: ExchangeId, why: String) {
        self.update(now, id, |exchange, took| {
            // Something that ended well is not undone by a late complaint.
            if exchange.progress != Progress::Finished {
                exchange.progress = Progress::Failed(why);
                exchange.took = Some(took);
            }
        });
    }

    pub fn clear(&mut self) {
        self.exchanges.clear();
    }

    /// Everything recorded, oldest first.
    pub fn exchanges(&self) -> impl ExactSizeIterator<Item = &Exchange> {
        self.exchanges.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(url: &str) -> Asked<'_> {
        Asked {
            initiator: Initiator::App,
            method: "GET",
            url,
            headers: Vec::new(),
            body: b"",
        }
    }

    #[test]
    fn a_request_is_followed_to_its_end() {
        let mut record = Record::new();
        let ms = Duration::from_millis;
        let id = record.begin(ms(10), asked("https://example.test/a/b?c"));
        record.answered(
            ms(30),
            id,
            404,
            vec![("Content-Type".into(), "text/plain; x".into())],
        );
        record.received(id, b"nope");
        record.finished(ms(50), id);
        record.failed(ms(60), id, "late".into());
        let kept = record.exchanges().next().unwrap();
        assert_eq!(kept.started, ms(10));
        assert_eq!(kept.answer.as_ref().unwrap().after, ms(20));
        assert_eq!(kept.took, Some(ms(40)));
        assert_eq!(kept.progress, Progress::Finished);
        assert_eq!((kept.received, kept.body.as_slice()), (4, &b"nope"[..]));
        assert_eq!(kept.transferred(), 4);
        assert_eq!(kept.media_type(), Some("text/plain"));
        assert_eq!(kept.name(), "b?c");
        assert!(kept.is_error());
    }

    #[test]
    fn only_so_many_are_kept() {
        let mut record = Record::new();
        for _ in 0..MAX_EXCHANGES + 5 {
            record.refused(Duration::ZERO, asked("https://example.test/"), "no".into());
        }
        assert_eq!(record.exchanges().len(), MAX_EXCHANGES);
        assert_eq!(record.exchanges().next().unwrap().id, 5);
    }
}
