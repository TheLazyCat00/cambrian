//! A record of the requests made for one tab, for the developer tools.
//!
//! The browser makes every request an app or document needs, so it can
//! write each one down in full. Requests a web page makes happen inside
//! its engine, which tells the browser only that they were made.
//!
//! Whoever makes a request writes here, from whatever thread it is on; the
//! developer tools read a copy to show.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};

use platform_core::tools::network::Record;
pub use platform_core::tools::network::{
    Answer, Asked, Exchange, ExchangeId, Headers, Initiator, MAX_EXCHANGES, MAX_PREVIEW, Progress,
};
pub use platform_core::tools::speed::{SPEEDS, Speed};

struct State {
    record: Record,
    /// Whether going to another page keeps what is here.
    preserve: bool,
    began: Instant,
    /// The same moment by the clock on the wall, for what is saved.
    began_at: std::time::SystemTime,
    /// Told whenever something changes, so that it is shown.
    watcher: Option<UnboundedSender<()>>,
    /// The slower network the tab's requests are held to, if any.
    speed: Option<Speed>,
}

/// The speed a new tab's requests are held to: what `--throttle` gave.
static STARTING_SPEED: Mutex<Option<Speed>> = Mutex::new(None);

/// Has every tab opened from now on start held to `speed`.
pub fn start_at(speed: Option<Speed>) {
    *STARTING_SPEED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = speed;
}

/// One tab's record. Cloning gives another handle to the same record.
#[derive(Clone)]
pub struct NetworkLog(Arc<Mutex<State>>);

impl Default for NetworkLog {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(State {
            record: Record::new(),
            preserve: false,
            began: Instant::now(),
            began_at: std::time::SystemTime::now(),
            watcher: None,
            speed: *STARTING_SPEED
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        })))
    }
}

impl PartialEq for NetworkLog {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl NetworkLog {
    fn state(&self) -> MutexGuard<'_, State> {
        // A writer that panicked left at worst one half-written entry.
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.state();
        change(&mut state);
        if let Some(watcher) = &state.watcher
            && watcher.unbounded_send(()).is_err()
        {
            state.watcher = None;
        }
    }

    /// The slower network the tab's requests are held to, if any.
    pub fn speed(&self) -> Option<Speed> {
        self.state().speed
    }

    /// Holds the tab's requests to a slower network, or lets them go.
    /// Answers already arriving keep the speed they began at.
    pub fn set_speed(&self, speed: Option<Speed>) {
        self.change(|state| state.speed = speed);
    }

    /// Waits as long as a request takes to leave on the slower network.
    /// Whoever makes a request calls this first, off the main thread.
    pub fn leave(&self) {
        if let Some(speed) = self.speed() {
            std::thread::sleep(speed.latency);
        }
    }

    /// Waits until an answer of which `passed` bytes have crossed the
    /// network, and which began to arrive at `since`, may be handed on.
    fn pace(&self, speed: Option<Speed>, passed: u64, since: Instant) {
        if let Some(speed) = speed {
            std::thread::sleep(speed.wait(passed, since.elapsed()));
        }
    }

    /// A request is being made.
    pub fn begin(&self, asked: Asked) -> ExchangeId {
        let mut id = 0;
        self.change(|state| id = state.record.begin(state.began.elapsed(), asked));
        id
    }

    /// A request the browser would not make.
    pub fn refused(&self, asked: Asked, why: String) {
        self.change(|state| state.record.refused(state.began.elapsed(), asked, why));
    }

    /// A request an engine made by itself, for `purpose`.
    pub fn observed(&self, asked: Asked, purpose: String) {
        self.change(|state| state.record.observed(state.began.elapsed(), asked, purpose));
    }

    /// The head of the answer came.
    pub fn answered(&self, id: ExchangeId, status: u16, headers: Headers) {
        self.change(|state| {
            state
                .record
                .answered(state.began.elapsed(), id, status, headers)
        });
    }

    /// More of the answer's body came: `bytes` of it, for which `crossed`
    /// have crossed the network since it began.
    pub fn received(&self, id: ExchangeId, bytes: &[u8], crossed: u64) {
        self.change(|state| {
            state.record.received(id, bytes);
            state.record.crossed(id, crossed);
        });
    }

    /// The answer is complete.
    pub fn finished(&self, id: ExchangeId) {
        self.change(|state| state.record.finished(state.began.elapsed(), id));
    }

    /// The request could not be made, or its answer broke off.
    pub fn failed(&self, id: ExchangeId, why: String) {
        self.change(|state| state.record.failed(state.began.elapsed(), id, why));
    }

    /// The tab is going to another page: starts afresh, unless told to keep
    /// what it has.
    pub fn navigated(&self) {
        self.change(|state| {
            if !state.preserve {
                state.record.clear();
                state.began = Instant::now();
            }
        });
    }

    pub fn clear(&self) {
        self.change(|state| {
            state.record.clear();
            state.began = Instant::now();
        });
    }

    pub fn preserves(&self) -> bool {
        self.state().preserve
    }

    pub fn set_preserve(&self, preserve: bool) {
        self.change(|state| state.preserve = preserve);
    }

    /// How long the log has been running: the time its entries count from.
    pub fn elapsed(&self) -> Duration {
        self.state().began.elapsed()
    }

    /// A copy of everything recorded, oldest first.
    /// Everything here as a HAR file, which other tools read.
    pub fn as_har(&self) -> String {
        let began = self.state().began_at;
        crate::har::har(&self.exchanges(), began)
    }

    pub fn exchanges(&self) -> Vec<Exchange> {
        self.state().record.exchanges().cloned().collect()
    }

    /// Told of every change from now on, in place of whoever watched before.
    pub fn watch(&self) -> UnboundedReceiver<()> {
        let (watcher, changes) = unbounded();
        self.state().watcher = Some(watcher);
        changes
    }
}

/// An answer's body on its way, which may be unpacked as it is read.
pub trait Arriving: std::io::Read {
    /// How many bytes have crossed the network for what was read so far.
    fn crossed(&self) -> u64;
}

/// Reads an answer's body while writing down what passes: how much, the
/// start of it, and how it ended.
pub struct Recorded<R> {
    body: R,
    log: NetworkLog,
    id: ExchangeId,
    over: bool,
    /// The slower network it is held to, and when it began.
    speed: Option<Speed>,
    began: Instant,
}

impl<R> Recorded<R> {
    pub fn new(body: R, log: NetworkLog, id: ExchangeId) -> Self {
        Self {
            body,
            speed: log.speed(),
            log,
            id,
            over: false,
            began: Instant::now(),
        }
    }
}

impl<R: Arriving> std::io::Read for Recorded<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = self.body.read(buffer);
        // Counted however the read went: the end of a compressed body takes
        // some of the network and unpacks to nothing. It is held back here,
        // before it is shown as having come.
        let crossed = self.body.crossed();
        self.log.pace(self.speed, crossed, self.began);
        let came = read.as_ref().map_or(0, |read| *read);
        self.log.received(self.id, &buffer[..came], crossed);
        match read {
            Ok(0) if !buffer.is_empty() => {
                self.over = true;
                self.log.finished(self.id);
                Ok(0)
            }
            Ok(read) => Ok(read),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => Err(error),
            Err(error) => {
                self.over = true;
                self.log.failed(self.id, error.to_string());
                Err(error)
            }
        }
    }
}

impl<R> Drop for Recorded<R> {
    fn drop(&mut self) {
        if !self.over {
            self.log
                .failed(self.id, "it was dropped before it had all arrived".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;

    fn get(url: &str) -> Asked<'_> {
        Asked {
            initiator: Initiator::App,
            method: "GET",
            url,
            headers: Vec::new(),
            body: &[],
        }
    }

    #[test]
    fn a_request_is_followed_from_being_sent_to_its_end() {
        let log = NetworkLog::default();
        let id = log.begin(get("https://a.example/data.json?page=2"));
        assert_eq!(log.exchanges()[0].progress, Progress::Waiting);

        let headers = vec![(
            "Content-Type".into(),
            "application/json; charset=utf-8".into(),
        )];
        log.answered(id, 200, headers);
        log.received(id, b"{\"a\":", 5);
        log.received(id, b"1}", 7);
        let exchange = &log.exchanges()[0];
        assert_eq!(exchange.progress, Progress::Receiving);
        assert_eq!(exchange.took, None);

        log.finished(id);
        let exchange = &log.exchanges()[0];
        assert_eq!(exchange.progress, Progress::Finished);
        assert_eq!(exchange.media_type(), Some("application/json"));
        assert_eq!(
            (exchange.received, &exchange.body[..]),
            (7, &b"{\"a\":1}"[..])
        );
        assert!(exchange.took.is_some() && !exchange.is_error());
        assert_eq!(exchange.name(), "data.json?page=2");
        // A failure reported after the end changes nothing.
        log.failed(id, "late".into());
        assert_eq!(log.exchanges()[0].progress, Progress::Finished);
    }

    #[test]
    fn errors_are_refusals_failures_and_error_statuses() {
        let log = NetworkLog::default();
        log.refused(get("https://other.example/"), "another origin".into());
        let failed = log.begin(get("https://a.example/x"));
        log.failed(failed, "connection refused".into());
        let missing = log.begin(get("https://a.example/y"));
        log.answered(missing, 404, Vec::new());
        log.finished(missing);
        let fine = log.begin(get("https://a.example/z"));
        log.answered(fine, 204, Vec::new());
        log.finished(fine);
        let errors: Vec<bool> = log.exchanges().iter().map(Exchange::is_error).collect();
        assert_eq!(errors, [true, true, true, false]);
        assert_eq!(log.exchanges()[0].name(), "other.example/");
    }

    #[test]
    fn only_the_start_of_a_body_and_the_newest_requests_are_kept() {
        let log = NetworkLog::default();
        let id = log.begin(get("https://a.example/big"));
        log.answered(id, 200, Vec::new());
        for _ in 0..3 {
            log.received(id, &vec![7; MAX_PREVIEW / 2 + 1], 9);
        }
        let exchange = &log.exchanges()[0];
        assert_eq!(exchange.body.len(), MAX_PREVIEW);
        assert_eq!(exchange.received, 3 * (MAX_PREVIEW as u64 / 2 + 1));

        for _ in 0..MAX_EXCHANGES + 5 {
            log.begin(get("https://a.example/"));
        }
        let kept = log.exchanges();
        assert_eq!(kept.len(), MAX_EXCHANGES);
        assert_eq!(kept[0].id, 6);
    }

    #[test]
    fn going_elsewhere_starts_afresh_unless_told_to_keep_the_log() {
        let log = NetworkLog::default();
        log.begin(get("https://a.example/"));
        log.navigated();
        assert!(log.exchanges().is_empty());

        log.set_preserve(true);
        log.begin(get("https://a.example/"));
        log.navigated();
        assert_eq!(log.exchanges().len(), 1);
        log.clear();
        assert!(log.exchanges().is_empty());
    }

    /// A body that took half its size of the network, or a little more.
    struct Halved(&'static [u8]);

    impl std::io::Read for Halved {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            self.0.read(buffer)
        }
    }

    impl Arriving for Halved {
        fn crossed(&self) -> u64 {
            6 - self.0.len() as u64 / 2
        }
    }

    #[test]
    fn a_slower_network_holds_back_what_crosses_it_and_not_what_it_unpacks_to() {
        let log = NetworkLog::default();
        // 50 bytes at 1000 a second, which unpack to 100,000.
        log.set_speed(Some(Speed {
            bytes_per_second: 1000,
            latency: Duration::ZERO,
            ..platform_core::tools::speed::SPEEDS[0]
        }));
        struct Small(std::io::Take<std::io::Repeat>);
        impl std::io::Read for Small {
            fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                self.0.read(buffer)
            }
        }
        impl Arriving for Small {
            fn crossed(&self) -> u64 {
                50
            }
        }
        let id = log.begin(get("https://a.example/app.wasm"));
        let body = Small(std::io::Read::take(std::io::repeat(0), 100_000));
        let began = Instant::now();
        Recorded::new(body, log.clone(), id)
            .read_to_end(&mut Vec::new())
            .unwrap();
        let took = began.elapsed();
        assert!(took >= Duration::from_millis(50), "{took:?}");
        // By what it unpacks to it would be 100 seconds.
        assert!(took < Duration::from_secs(20), "{took:?}");
    }

    #[test]
    fn a_body_is_recorded_as_it_is_read() {
        let log = NetworkLog::default();
        let id = log.begin(get("https://a.example/doc"));
        log.answered(id, 200, Vec::new());
        let mut body = Recorded::new(Halved(b"hello there"), log.clone(), id);
        let mut start = [0; 5];
        body.read_exact(&mut start).unwrap();
        assert_eq!(log.exchanges()[0].received, 5);
        assert_eq!(log.exchanges()[0].transferred(), 3);
        let mut rest = Vec::new();
        body.read_to_end(&mut rest).unwrap();
        assert_eq!(log.exchanges()[0].progress, Progress::Finished);
        assert_eq!(log.exchanges()[0].body, b"hello there");

        // A body that is given up on is said to have failed.
        let id = log.begin(get("https://a.example/abandoned"));
        drop(Recorded::new(Halved(b"unread"), log.clone(), id));
        assert!(matches!(log.exchanges()[1].progress, Progress::Failed(_)));
    }

    #[test]
    fn a_watcher_hears_of_changes_and_a_request_can_be_written_as_curl() {
        let log = NetworkLog::default();
        let mut changes = log.watch();
        let id = log.begin(Asked {
            initiator: Initiator::App,
            method: "POST",
            url: "https://a.example/it's",
            headers: vec![("Content-Type".into(), "text/plain".into())],
            body: b"hi",
        });
        assert!(changes.try_recv().is_ok());
        assert_eq!(
            log.exchanges()[0].as_curl(),
            r"curl -X POST 'https://a.example/it'\''s' -H 'Content-Type: text/plain' --data-raw 'hi'"
        );
        let _ = id;
    }
}
