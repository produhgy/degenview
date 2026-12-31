//! The hosts' schedules (`ports::http::Pace`) kept in the browser, as the app's
//! `service::net::rate_limit` keeps them natively and with the same numbers: a gap between
//! requests, or a budget a minute, and for Binance a pause after it refused this address.

use crate::spin::SpinLock;
use degenview_market::ports::http::Pace;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use web_time::Instant;

pub struct Limiter {
    kind: Kind,
    /// When each request in the span went (a budget), or when the next may go (a gap).
    slots: SpinLock<VecDeque<(Instant, usize)>>,
}

enum Kind {
    Gap(Duration),
    /// `most` moves for a host whose budget depends on who asks (Twelve Data's plans).
    Budget {
        most: AtomicUsize,
        span: Duration,
    },
}

impl Limiter {
    const fn gap(gap: Duration) -> Self {
        Self {
            kind: Kind::Gap(gap),
            slots: SpinLock::new(VecDeque::new()),
        }
    }

    const fn budget(most: usize, span: Duration) -> Self {
        Self {
            kind: Kind::Budget {
                most: AtomicUsize::new(most),
                span,
            },
            slots: SpinLock::new(VecDeque::new()),
        }
    }

    /// Changes how many requests a span holds, for the ones made from now on.
    fn set_most(&self, per_span: usize) {
        if let Kind::Budget { most, .. } = &self.kind {
            most.store(per_span.max(1), Ordering::Relaxed);
        }
    }

    /// How long a request of `weight` asked `now` must wait for its turn, its turn taken. Zero
    /// when it may go at once.
    pub fn reserve(&self, now: Instant, weight: usize) -> Duration {
        let mut slots = self.slots.lock();
        match &self.kind {
            &Kind::Gap(gap) => {
                let last = slots.back().map(|&(at, _)| at);
                let at = last.map_or(now, |last| (last + gap).max(now));
                slots.clear();
                slots.push_back((at, weight));
                at - now
            }
            Kind::Budget { most, span } => {
                let (most, span) = (most.load(Ordering::Relaxed), *span);
                while slots.front().is_some_and(|&(at, _)| at + span <= now) {
                    slots.pop_front();
                }
                let weight = weight.min(most);
                let mut used: usize = slots.iter().map(|&(_, w)| w).sum();
                let mut at = now;
                // The earliest moment enough of the span has passed for this weight to fit.
                let mut iter = slots.iter();
                while used + weight > most {
                    let Some(&(when, w)) = iter.next() else { break };
                    used -= w;
                    at = at.max(when + span);
                }
                slots.push_back((at, weight));
                at - now
            }
        }
    }

    /// Counts a request that goes now whatever the budget says (one asked where waiting is not
    /// allowed).
    pub fn count(&self, now: Instant, weight: usize) {
        self.slots.lock().push_back((now, weight));
    }
}

static COINGECKO: Limiter = Limiter::gap(Duration::from_secs(4));
static GECKOTERMINAL: Limiter = Limiter::gap(Duration::from_millis(2_200));
static KRAKEN: Limiter = Limiter::gap(Duration::from_secs(6));
static TIINGO: Limiter = Limiter::gap(Duration::from_secs(1));
static CRYPTO_CAP: Limiter = Limiter::gap(Duration::from_secs(1));
static DERIV: Limiter = Limiter::budget(200, Duration::from_secs(60));
static DERIV_HISTORY: Limiter = Limiter::budget(9, Duration::from_secs(60));
static ALPACA: Limiter = Limiter::budget(150, Duration::from_secs(60));
static BINANCE_SPOT: Limiter = Limiter::budget(4_800, Duration::from_secs(60));
static BINANCE_FUTURES: Limiter = Limiter::budget(1_800, Duration::from_secs(60));
static BINANCE_OPEN_INTEREST: Limiter = Limiter::budget(900, Duration::from_secs(300));
/// The free plan's credits until a request says what the key's plan allows.
static TWELVE_DATA: Limiter = Limiter::budget(8, Duration::from_secs(60));

pub fn limiter(pace: Pace) -> &'static Limiter {
    match pace {
        Pace::CoinGecko => &COINGECKO,
        Pace::GeckoTerminal => &GECKOTERMINAL,
        Pace::Kraken => &KRAKEN,
        Pace::Tiingo => &TIINGO,
        Pace::CryptoCap => &CRYPTO_CAP,
        Pace::Deriv => &DERIV,
        Pace::DerivHistory => &DERIV_HISTORY,
        Pace::Alpaca { .. } => &ALPACA,
        Pace::Binance { futures: true, .. } => &BINANCE_FUTURES,
        Pace::Binance { futures: false, .. } => &BINANCE_SPOT,
        Pace::BinanceOpenInterest => &BINANCE_OPEN_INTEREST,
        Pace::TwelveData { per_minute } => {
            TWELVE_DATA.set_most(usize::from(per_minute));
            &TWELVE_DATA
        }
    }
}

pub fn weight(pace: Pace) -> usize {
    match pace {
        Pace::Binance { weight, .. } => usize::from(weight),
        _ => 1,
    }
}

/// Whether a request on `pace` waits for its turn or is only counted.
pub fn waits(pace: Pace) -> bool {
    match pace {
        Pace::Alpaca { waits } => waits,
        _ => true,
    }
}

/// A host that refused this address (HTTP 418 or 429) and is left alone until the pause ends.
pub struct HostPause(SpinLock<Option<(Instant, u16)>>);

impl HostPause {
    pub const fn new() -> Self {
        Self(SpinLock::new(None))
    }

    pub fn refused(&self, now: Instant, status: u16, wait: Duration) {
        let mut until = self.0.lock();
        let end = now + wait;
        if until.is_none_or(|(old, _)| old < end) {
            *until = Some((end, status));
        }
    }

    pub fn left(&self, now: Instant) -> Option<(Duration, u16)> {
        self.0
            .lock()
            .and_then(|(end, status)| (end > now).then(|| (end - now, status)))
    }
}

static BINANCE_SPOT_PAUSE: HostPause = HostPause::new();
static BINANCE_FUTURES_PAUSE: HostPause = HostPause::new();

pub fn pause(pace: Pace) -> Option<&'static HostPause> {
    match pace {
        Pace::Binance { futures: true, .. } | Pace::BinanceOpenInterest => {
            Some(&BINANCE_FUTURES_PAUSE)
        }
        Pace::Binance { futures: false, .. } => Some(&BINANCE_SPOT_PAUSE),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn a_gap_spaces_every_request() {
        let limiter = Limiter::gap(SECOND);
        let now = Instant::now();
        assert_eq!(limiter.reserve(now, 1), Duration::ZERO);
        assert_eq!(limiter.reserve(now, 1), SECOND);
        assert_eq!(limiter.reserve(now, 1), 2 * SECOND);
        assert_eq!(limiter.reserve(now + 5 * SECOND, 1), Duration::ZERO);
    }

    #[test]
    fn a_budget_lets_requests_through_until_spent_then_waits_for_the_span() {
        let limiter = Limiter::budget(3, 60 * SECOND);
        let now = Instant::now();
        for _ in 0..3 {
            assert_eq!(limiter.reserve(now, 1), Duration::ZERO);
        }
        assert_eq!(limiter.reserve(now, 1), 60 * SECOND);
        assert_eq!(limiter.reserve(now + 61 * SECOND, 1), Duration::ZERO);
    }

    #[test]
    fn a_budget_follows_what_the_plan_allows() {
        let limiter = Limiter::budget(1, 60 * SECOND);
        let now = Instant::now();
        limiter.set_most(2);
        assert_eq!(limiter.reserve(now, 1), Duration::ZERO);
        assert_eq!(limiter.reserve(now, 1), Duration::ZERO);
        assert_eq!(limiter.reserve(now, 1), 60 * SECOND);
    }

    #[test]
    fn a_weighty_request_waits_until_all_of_it_fits() {
        let limiter = Limiter::budget(10, 60 * SECOND);
        let now = Instant::now();
        assert_eq!(limiter.reserve(now, 4), Duration::ZERO);
        assert_eq!(limiter.reserve(now + SECOND, 4), Duration::ZERO);
        assert_eq!(limiter.reserve(now + 2 * SECOND, 4), 58 * SECOND);
    }

    #[test]
    fn a_pause_holds_until_its_end_and_a_shorter_one_does_not_cut_it() {
        let pause = HostPause::new();
        let now = Instant::now();
        pause.refused(now, 418, 120 * SECOND);
        pause.refused(now, 429, 10 * SECOND);
        assert_eq!(pause.left(now + 20 * SECOND), Some((100 * SECOND, 418)));
        assert_eq!(pause.left(now + 121 * SECOND), None);
    }
}
