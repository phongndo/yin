//! The pages of a review, as data: which are open, which were asked for and may still come, and
//! when the review ends if nothing else happens. `see` and `due` alone change it, at the instant
//! they are given, so it is the same at any speed and is tested without waiting. The server holds
//! one, and keeps one timer for its `ending`.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// How a review ended for want of a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ends {
    /// Its pages closed, or went quiet for too long.
    Closed,
    /// Nobody opened it in time.
    Unopened,
}

/// How long each wait is.
#[derive(Clone, Copy, Debug)]
pub struct Graces {
    /// After a tab closed: no time for the reader, enough for messages that pass each other.
    pub close: Duration,
    /// The same with comments unsent, so a tab reopened at once still has its review.
    pub unsent: Duration,
    /// From a page being asked for to its connecting: one that leaves while another is on its
    /// way was reloaded, not closed.
    pub load: Duration,
    /// After a page went quiet without a word. Pages asked for are not waited for on top of it.
    pub silent: Duration,
}

/// When the review ends, unless a page connects first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ending {
    pub at: Instant,
    pub ends: Ends,
    /// Whether a page asked for that may still come holds it: one being reloaded.
    waits: bool,
}

/// What the server saw.
#[derive(Clone, Copy, Debug)]
pub enum Seen<'a> {
    /// The page was asked for: one is on its way.
    Asked,
    /// A page opened an event stream.
    Connected(&'a str),
    /// One of a page's streams ended: by itself that says only that the page went quiet.
    Disconnected(&'a str),
    /// A page said it is going: its tab closed, or it was reloaded.
    Left { page: &'a str, unsent: bool },
    /// The review started, and ends if no page opens within this.
    Started(Duration),
}

#[derive(Debug, Default)]
pub struct Presence {
    /// The streams each page holds. One that dropped without a word stays, with none.
    pages: HashMap<String, usize>,
    /// When each page was asked for that has not connected or left yet.
    coming: Vec<Instant>,
    ending: Option<Ending>,
}

impl Presence {
    /// Whether any page holds a stream open.
    pub fn connected(&self) -> bool {
        self.pages.values().any(|streams| *streams > 0)
    }

    /// Whether this page holds a stream open.
    pub fn holds(&self, page: &str) -> bool {
        self.pages.get(page).is_some_and(|streams| *streams > 0)
    }

    /// When the review ends if nothing else happens.
    pub fn ending(&self) -> Option<Ending> {
        self.ending
    }

    /// Whether a page asked for may still connect.
    pub fn expected(&mut self, now: Instant, graces: &Graces) -> bool {
        self.still_coming(now, graces).is_some()
    }

    /// Until when the last page asked for may still connect, if any is on its way.
    fn still_coming(&mut self, now: Instant, graces: &Graces) -> Option<Instant> {
        self.coming.retain(|asked| now < *asked + graces.load);
        self.coming.iter().map(|asked| *asked + graces.load).max()
    }

    /// Takes one page off those on their way.
    fn arrived(&mut self) {
        if !self.coming.is_empty() {
            self.coming.remove(0);
        }
    }

    /// The review ends after `grace` unless a page is open, or connects first.
    fn end_after(&mut self, now: Instant, grace: Duration, ends: Ends, graces: &Graces) {
        if self.connected() {
            return;
        }
        self.ending = Some(Ending { at: now + grace, ends, waits: grace < graces.silent });
    }

    pub fn see(&mut self, seen: Seen, now: Instant, graces: &Graces) {
        match seen {
            Seen::Asked => self.coming.push(now),
            Seen::Connected(page) => {
                if !self.pages.contains_key(page) {
                    self.arrived();
                }
                *self.pages.entry(page.to_string()).or_default() += 1;
                self.ending = None;
            }
            Seen::Disconnected(page) => {
                // A page that left is counted no more.
                let Some(streams) = self.pages.get_mut(page) else { return };
                *streams = streams.saturating_sub(1);
                self.end_after(now, graces.silent, Ends::Closed, graces);
            }
            Seen::Left { page, unsent } => {
                if self.pages.remove(page).is_none() {
                    self.arrived(); // It goes before it ever connected.
                }
                let grace = if unsent { graces.unsent } else { graces.close };
                self.end_after(now, grace, Ends::Closed, graces);
            }
            Seen::Started(grace) => self.end_after(now, grace, Ends::Unopened, graces),
        }
    }

    /// The ending's moment came: how the review ends, or nothing yet. A page asked for that may
    /// still come (one being reloaded) is waited for as long as a page may take to load, and no
    /// longer: one that never runs (a tab closed while it loaded) does not hold the review.
    pub fn due(&mut self, now: Instant, graces: &Graces) -> Option<Ends> {
        let ending = self.ending?;
        if now < ending.at {
            return None;
        }
        if ending.waits
            && let Some(until) = self.still_coming(now, graces)
        {
            self.ending = Some(Ending { at: until + Duration::from_millis(10), ..ending });
            return None;
        }
        self.ending = None;
        Some(ending.ends)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRACES: Graces = Graces {
        close: Duration::from_millis(500),
        unsent: Duration::from_secs(8),
        load: Duration::from_secs(60),
        silent: Duration::from_secs(7 * 24 * 3600),
    };
    const fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    /// Runs the review's timer to its end, or until `until`: how it ended, and when.
    fn run_until(presence: &mut Presence, until: Instant) -> Option<(Ends, Instant)> {
        // Bounded: an ending that never comes fails here rather than hanging.
        for _ in 0..1000 {
            let ending = presence.ending()?;
            if ending.at > until {
                return None;
            }
            if let Some(ends) = presence.due(ending.at, &GRACES) {
                return Some((ends, ending.at));
            }
        }
        panic!("the review's timer went on and on");
    }

    #[test]
    fn a_closed_tab_ends_its_review_at_once() {
        let t = Instant::now();
        let mut p = Presence::default();
        p.see(Seen::Asked, t, &GRACES);
        p.see(Seen::Connected("a"), t, &GRACES);
        p.see(Seen::Left { page: "a", unsent: false }, t + secs(1), &GRACES);
        assert_eq!(run_until(&mut p, t + secs(10)), Some((Ends::Closed, t + secs(1) + GRACES.close)));
    }

    #[test]
    fn a_reload_keeps_its_review() {
        let t = Instant::now();
        let mut p = Presence::default();
        p.see(Seen::Asked, t, &GRACES);
        p.see(Seen::Connected("a"), t, &GRACES);
        // As a browser does it: the new page is asked for, then the old one goes.
        p.see(Seen::Asked, t + secs(5), &GRACES);
        p.see(Seen::Left { page: "a", unsent: false }, t + secs(5), &GRACES);
        assert_eq!(run_until(&mut p, t + secs(30)), None);
        p.see(Seen::Connected("b"), t + secs(30), &GRACES);
        assert_eq!(p.ending(), None);
    }

    #[test]
    fn a_page_asked_for_that_never_comes_holds_a_review_only_while_it_could_load() {
        let t = Instant::now();
        let mut p = Presence::default();
        p.see(Seen::Asked, t, &GRACES);
        p.see(Seen::Asked, t, &GRACES);
        p.see(Seen::Connected("a"), t, &GRACES);
        p.see(Seen::Left { page: "a", unsent: false }, t + secs(1), &GRACES);
        let (ends, at) = run_until(&mut p, t + GRACES.silent).unwrap();
        assert_eq!(ends, Ends::Closed);
        assert!(at > t + GRACES.load && at < t + GRACES.load + secs(1), "{:?}", at - t);
    }

    #[test]
    fn a_page_that_goes_quiet_is_waited_for_long_and_not_on_top_of_pages_asked_for() {
        let t = Instant::now();
        let mut p = Presence::default();
        p.see(Seen::Connected("a"), t, &GRACES);
        p.see(Seen::Disconnected("a"), t, &GRACES);
        assert_eq!(run_until(&mut p, t + secs(3600)), None);
        // A page asked for just before the end, which never connects, does not hold it longer.
        p.see(Seen::Asked, t + GRACES.silent - secs(1), &GRACES);
        assert_eq!(run_until(&mut p, t + GRACES.silent + GRACES.load), Some((Ends::Closed, t + GRACES.silent)));
    }

    #[test]
    fn one_page_closing_ends_nothing_while_another_is_open() {
        let t = Instant::now();
        let mut p = Presence::default();
        p.see(Seen::Connected("a"), t, &GRACES);
        p.see(Seen::Connected("b"), t, &GRACES);
        p.see(Seen::Left { page: "a", unsent: false }, t, &GRACES);
        assert_eq!(p.ending(), None);
        p.see(Seen::Left { page: "b", unsent: true }, t, &GRACES);
        assert_eq!(run_until(&mut p, t + secs(60)), Some((Ends::Closed, t + GRACES.unsent)));
    }

    #[test]
    fn a_review_nobody_opens_ends_unopened_and_one_opened_does_not() {
        let t = Instant::now();
        let mut p = Presence::default();
        p.see(Seen::Started(secs(30)), t, &GRACES);
        assert_eq!(run_until(&mut p, t + secs(60)), Some((Ends::Unopened, t + secs(30))));
        let mut p = Presence::default();
        p.see(Seen::Started(secs(30)), t, &GRACES);
        p.see(Seen::Connected("a"), t + secs(1), &GRACES);
        assert_eq!(p.ending(), None);
    }

    #[test]
    fn a_page_that_leaves_before_it_connects_is_on_its_way_no_more() {
        let t = Instant::now();
        let mut p = Presence::default();
        p.see(Seen::Asked, t, &GRACES);
        p.see(Seen::Left { page: "a", unsent: false }, t, &GRACES);
        assert!(!p.expected(t, &GRACES));
        assert_eq!(run_until(&mut p, t + secs(10)), Some((Ends::Closed, t + GRACES.close)));
    }

    #[test]
    fn whatever_happens_an_open_page_holds_its_review_and_every_wait_ends() {
        let mut seed: u64 = 5;
        let mut random = |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) % n
        };
        let start = Instant::now();
        for _ in 0..2000 {
            let mut p = Presence::default();
            let mut now = start;
            for _ in 0..30 {
                let page = ["a", "b", "c"][random(3) as usize];
                let seen = match random(6) {
                    0 => Seen::Asked,
                    1 => Seen::Connected(page),
                    2 => Seen::Disconnected(page),
                    3 => Seen::Left { page, unsent: random(2) == 0 },
                    4 => Seen::Started(secs(random(120))),
                    _ => {
                        now += secs(random(100));
                        if let Some(ending) = p.ending()
                            && ending.at <= now
                        {
                            p.due(now, &GRACES);
                        }
                        continue;
                    }
                };
                p.see(seen, now, &GRACES);
                // An open page holds the review: nothing ends it while one is.
                if p.connected() {
                    assert_eq!(p.ending(), None);
                }
                // The review never ends sooner than any wait it began.
                if let Some(ending) = p.ending() {
                    assert!(ending.at >= now);
                }
            }
            // Left alone, it ends within the longest wait there is, whatever it waits for.
            if !p.connected() && p.ending().is_some() {
                let ended = run_until(&mut p, now + GRACES.silent + GRACES.load + secs(1));
                assert!(ended.is_some());
            }
        }
    }
}
