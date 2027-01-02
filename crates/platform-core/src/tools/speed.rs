//! A slower network, on purpose: how fast what a page fetches is let
//! through when the developer tools hold it back, so that a page can be
//! seen as it is on a connection worse than the one at hand.
//!
//! Nothing here waits. Whoever reads an answer asks how long what it has
//! read should have taken, and waits that long itself: the browser on the
//! thread that reads, a web page before it hands the bytes on.

use std::time::Duration;

/// A network to imitate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Speed {
    /// How it is named where it is typed.
    pub name: &'static str,
    /// How it is named where it is shown.
    pub label: &'static str,
    /// How much of an answer is let through each second, as it was sent:
    /// one that is compressed arrives sooner.
    pub bytes_per_second: u64,
    /// How long after it is asked a request is sent.
    pub latency: Duration,
}

/// The networks there are to imitate, fastest first. They are round
/// numbers for a good, a middling and a poor mobile connection, not a
/// measurement of any.
pub const SPEEDS: [Speed; 3] = [
    Speed {
        name: "fast-4g",
        label: "Fast 4G",
        bytes_per_second: 1_000_000,
        latency: Duration::from_millis(40),
    },
    Speed {
        name: "slow-4g",
        label: "Slow 4G",
        bytes_per_second: 200_000,
        latency: Duration::from_millis(150),
    },
    Speed {
        name: "3g",
        label: "3G",
        bytes_per_second: 50_000,
        latency: Duration::from_millis(400),
    },
];

impl Speed {
    /// The network typed as `name`, or what may be typed.
    pub fn named(name: &str) -> Result<Self, String> {
        let found = SPEEDS.iter().find(|speed| speed.name == name.trim());
        found.copied().ok_or_else(|| {
            let names: Vec<&str> = SPEEDS.iter().map(|speed| speed.name).collect();
            format!("A speed is one of: {}.", names.join(", "))
        })
    }

    /// How much longer to wait before handing on an answer of which
    /// `passed` bytes have crossed the network, `elapsed` after it began to arrive.
    /// Nothing, if the network itself was slower than this.
    pub fn wait(&self, passed: u64, elapsed: Duration) -> Duration {
        let micros = u128::from(passed) * 1_000_000 / u128::from(self.bytes_per_second.max(1));
        let due = Duration::from_micros(micros.min(u128::from(u64::MAX)) as u64);
        due.saturating_sub(elapsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_let_through_no_faster_than_the_speed() {
        let speed = Speed::named(" 3g ").unwrap();
        // The first 25,000 bytes are half a second's worth.
        assert_eq!(
            speed.wait(25_000, Duration::ZERO),
            Duration::from_millis(500)
        );
        // What the network took already is not waited for again.
        assert_eq!(
            speed.wait(25_000, Duration::from_millis(350)),
            Duration::from_millis(150)
        );
        assert_eq!(speed.wait(25_000, Duration::from_secs(2)), Duration::ZERO);
        // However much has passed, the sum does not overflow.
        assert!(speed.wait(u64::MAX, Duration::ZERO) > Duration::from_secs(1_000_000));
        assert!(
            Speed::named("dial-up")
                .unwrap_err()
                .contains("fast-4g, slow-4g, 3g")
        );
    }
}
