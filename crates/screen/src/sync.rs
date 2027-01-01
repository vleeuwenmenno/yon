//! Keeps the client's screen equal to the server's over a link that loses and reorders packets.
//!
//! The server describes each update against the last screen the client confirmed. A lost update is
//! never sent again; a newer one takes its place. Make a new pair for every connection.
//!
//! While nothing gets lost, a large update may build on the last one sent instead. The last
//! confirmed screen is a round trip old, so an animation would send every change several times.

use crate::codec::DecodeError;
use crate::screen::Screen;
use crate::update::Update;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Screens remembered while waiting for a confirmation.
const MAX_WAITING: usize = 200;
/// Unconfirmed updates allowed at the start, and at most.
const FIRST_WINDOW: f64 = 4.0;
const MAX_WINDOW: f64 = 64.0;
/// Extra delay that means a queue is building up.
const QUEUE: Duration = Duration::from_millis(100);
/// Building on an unconfirmed screen must save this many bytes: if that screen got lost, the user
/// waits a round trip longer for the next one.
const WORTH_IT: usize = 100;
/// After a loss, build only on confirmed screens for this long, twice as long each time it
/// happens again, up to a limit.
const CAREFUL: Duration = Duration::from_secs(10);
const MOST_CAREFUL: Duration = Duration::from_secs(600);

struct Sent {
    id: u64,
    screen: Arc<Screen>,
    at: Instant,
}

/// The server's half.
pub struct Sender {
    next_id: u64,
    /// The newest screen the client is known to have.
    base: Option<(u64, Arc<Screen>)>,
    waiting: VecDeque<Sent>,
    /// Updates that may be under way at once: more while delay is low, fewer when it rises.
    window: f64,
    fastest: Duration,
    consecutive: u8,
    narrowed: Option<Instant>,
    /// When something was lost, and how long to be careful after that.
    lost: Option<(Instant, Duration)>,
}

impl Default for Sender {
    fn default() -> Self {
        Self { next_id: 1, base: None, waiting: VecDeque::new(), window: FIRST_WINDOW, fastest: Duration::MAX, consecutive: 0, narrowed: None, lost: None }
    }
}

impl Sender {
    /// Starts with a client that has nothing.
    pub fn new() -> Self {
        Self::default()
    }

    /// The client has screen `id`.
    pub fn confirm(&mut self, id: u64, now: Instant) {
        let Some(i) = self.waiting.iter().position(|s| s.id == id) else {
            // It had this one already, so what we sent since did not arrive, or does not fit.
            if self.base.as_ref().is_some_and(|(base, _)| *base == id) {
                self.something_was_lost(now);
            }
            return;
        };
        self.consecutive = if i == 0 { self.consecutive.saturating_add(1) } else { 0 };
        let took = now.saturating_duration_since(self.waiting[i].at);
        self.fastest = self.fastest.min(took);
        if took < self.fastest + QUEUE {
            self.window = (self.window + 2.0 / self.window).min(MAX_WINDOW);
        } else if self.narrowed.is_none_or(|at| now.saturating_duration_since(at) > took) {
            // Once per round trip: the updates already under way will report the same queue.
            self.window = (self.window / 2.0).max(1.0);
            self.narrowed = Some(now);
        }
        self.base = Some((id, self.waiting[i].screen.clone()));
        self.waiting.drain(..=i);
    }

    fn something_was_lost(&mut self, now: Instant) {
        self.consecutive = 0;
        let careful = match self.lost {
            Some((at, careful)) if now < at + careful => careful,
            Some((at, careful)) if now < at + 4 * careful => (2 * careful).min(MOST_CAREFUL),
            _ => CAREFUL,
        };
        self.lost = Some((now, careful));
    }

    /// The client is known to have `screen`.
    pub fn is_settled(&self, screen: &Screen) -> bool {
        self.base.as_ref().is_some_and(|(_, s)| **s == *screen)
    }

    /// The next update to send, if one is needed and the link has room. `round_trip` is the
    /// connection's current estimate.
    pub fn next(&mut self, screen: &Arc<Screen>, round_trip: Duration, now: Instant) -> Option<Vec<u8>> {
        let patience = round_trip * 3 / 2 + QUEUE;
        let age = |s: &Sent| now.saturating_duration_since(s.at);
        let newest = self.waiting.back().map(|s| &s.screen).or(self.base.as_ref().map(|(_, s)| s));
        let is_new = newest.is_none_or(|s| !Arc::ptr_eq(s, screen) && **s != **screen);
        // On a long link a redraw can fill the window just before a key arrives.
        // Allow one extra answer, independent of any unconfirmed redraw.
        let in_flight = self.waiting.iter().filter(|s| age(s) < patience).count();
        let priority = round_trip > QUEUE * 2 && newest.is_some_and(|s| screen.meta.seen > s.meta.seen);
        let has_room = in_flight < self.window as usize + usize::from(priority);
        let was_lost = self.waiting.back().is_some_and(|s| age(s) >= patience);
        if !(is_new && has_room || was_lost) {
            return None;
        }
        if was_lost {
            self.something_was_lost(now);
        }
        let id = self.next_id;
        self.next_id += 1;
        let (base_id, base) = self.base.as_ref().map_or((0, None), |(id, s)| (*id, Some(&**s)));
        let mut update = Update::between(id, base_id, base, screen).encode();
        let is_careful = self.lost.is_some_and(|(at, careful)| now < at + careful);
        // Smaller savings are worthwhile on a link with a steady run of confirmations.
        let threshold = if self.consecutive >= 24 { 48 } else { WORTH_IT };
        if let Some(last) = self.waiting.back().filter(|_| !priority && !is_careful && update.len() > threshold) {
            let mut smaller = Update::between(id, last.id, Some(&last.screen), screen);
            smaller.keep = base_id;
            let smaller = smaller.encode();
            if smaller.len() + threshold < update.len() {
                update = smaller;
            }
        }
        self.waiting.push_back(Sent { id, screen: screen.clone(), at: now });
        if self.waiting.len() > MAX_WAITING {
            self.waiting.pop_front();
        }
        Some(update)
    }

    /// When [`next`](Self::next) should be asked again even if nothing changes.
    pub fn retry_at(&self, round_trip: Duration) -> Option<Instant> {
        self.waiting.back().map(|s| s.at + round_trip * 3 / 2 + QUEUE)
    }
}

/// The client's half.
#[derive(Default)]
pub struct Receiver {
    /// Screens the server may still build on.
    screens: BTreeMap<u64, Arc<Screen>>,
}

impl Receiver {
    /// Starts with nothing.
    pub fn new() -> Self {
        Self::default()
    }

    /// Handles an update. Returns the new screen, or `None` if the update was old news.
    /// Afterwards, always send [`confirmation`](Self::confirmation), also for old news: the
    /// earlier confirmation may have been lost.
    pub fn receive(&mut self, bytes: &[u8]) -> Result<Option<Arc<Screen>>, DecodeError> {
        let update = Update::decode(bytes)?;
        if update.id <= self.confirmation() {
            return Ok(None);
        }
        let base = match update.base {
            0 => None,
            id => match self.screens.get(&id) {
                Some(screen) => Some(&**screen),
                None => return Ok(None),
            },
        };
        let screen = Arc::new(update.apply(base));
        // The server never goes back further than this.
        self.screens = self.screens.split_off(&update.keep);
        if self.screens.len() > MAX_WAITING {
            let second = self.screens.keys().nth(1).copied();
            second.and_then(|id| self.screens.remove(&id));
        }
        self.screens.insert(update.id, screen.clone());
        Ok(Some(screen))
    }

    /// Number of the newest screen we have. Only this one is ever confirmed: confirming an update
    /// that arrived late, and was therefore not kept, would leave the server building on a screen
    /// we do not have.
    pub fn confirmation(&self) -> u64 {
        self.screens.last_key_value().map_or(0, |(id, _)| *id)
    }
}
