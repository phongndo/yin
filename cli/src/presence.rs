//! The pages of a review, as data: which are open, which were asked for and may still come, and
//! when the review ends if nothing else happens. Requests, events and timers change it at the instant
//! they are given, so it is the same at any speed and is tested without waiting. The server holds
//! one, and keeps one timer for its `ending`.

use std::collections::{BTreeMap, HashMap};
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
    cause: Cause,
}

/// A page being loaded can hold a review that would end unopened or after a tab left.
/// A silent tab has already had its whole wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cause {
    Unopened,
    Left,
    Silent,
}

/// What the server saw.
#[derive(Clone, Copy, Debug)]
pub enum Seen<'a> {
    /// A page opened an event stream.
    Connected(&'a str),
    /// One of a page's streams ended: by itself that says only that the page went quiet.
    Disconnected(&'a str),
    /// A page said it is going: its tab closed, or it was reloaded.
    Left { page: &'a str, unsent: bool },
    /// The review started, and ends if no page opens within this.
    Started(Duration),
}

#[derive(Debug)]
enum Page {
    Loading(u64),
    Connected(usize),
}

#[derive(Debug, Default)]
pub struct Presence {
    /// Documents loading, and pages that hold at least one stream. The last disconnect removes a page.
    pages: HashMap<String, Page>,
    /// Loading documents in request order, so the newest deadline is available without scanning the pages.
    coming: BTreeMap<u64, (Instant, String)>,
    serial: u64,
    ending: Option<Ending>,
}

impl Presence {
    /// Registers a document before sending it, so even a leave before its first stream names the right request.
    pub fn asked(&mut self, session: &str, now: Instant, graces: &Graces) -> String {
        while let Some(first) = self.coming.first_entry() {
            if first.get().0 + graces.load > now {
                break;
            }
            let (_, page) = first.remove();
            self.pages.remove(&page);
        }
        self.serial += 1;
        let page = format!("{session}-{}", self.serial);
        self.pages.insert(page.clone(), Page::Loading(self.serial));
        self.coming.insert(self.serial, (now, page.clone()));
        page
    }

    /// The document `page` came from is on its way no more. A page is named for its document and
    /// itself, `document.page`: a browser shows one document as several pages, as when a tab is
    /// duplicated from its cache.
    fn loaded(&mut self, page: &str) {
        let document = page.split_once('.').map_or(page, |(document, _)| document);
        if let Some(Page::Loading(serial)) = self.pages.get(document) {
            self.coming.remove(serial);
            self.pages.remove(document);
        }
    }

    /// Whether any page holds a stream open.
    pub fn connected(&self) -> bool {
        self.pages.len() > self.coming.len()
    }

    /// Whether this page holds a stream open.
    pub fn holds(&self, page: &str) -> bool {
        matches!(self.pages.get(page), Some(Page::Connected(_)))
    }

    /// When the review ends if nothing else happens.
    pub fn ending(&self) -> Option<Ending> {
        self.ending
    }

    /// Whether a page asked for may still connect.
    pub fn expected(&self, now: Instant, graces: &Graces) -> bool {
        self.still_coming(now, graces).is_some()
    }

    /// Until when the last page asked for may still connect, if any is on its way.
    fn still_coming(&self, now: Instant, graces: &Graces) -> Option<Instant> {
        self.coming.last_key_value().map(|(_, (asked, _))| *asked + graces.load).filter(|until| now < *until)
    }

    /// The review ends after `grace` unless a page is open, or connects first.
    fn end_after(&mut self, now: Instant, grace: Duration, cause: Cause) {
        if self.connected() {
            return;
        }
        self.ending = Some(Ending { at: now + grace, cause });
    }

    pub fn see(&mut self, seen: Seen, now: Instant, graces: &Graces) {
        match seen {
            Seen::Connected(page) => {
                if let Some(Page::Connected(streams)) = self.pages.get_mut(page) {
                    *streams += 1;
                } else {
                    // Its document's first page, a copy of one, or a reconnect.
                    self.loaded(page);
                    self.pages.insert(page.to_string(), Page::Connected(1));
                }
                self.ending = None;
            }
            Seen::Disconnected(page) => {
                // A page that left is counted no more.
                let Some(Page::Connected(streams)) = self.pages.get_mut(page) else { return };
                *streams -= 1;
                if *streams == 0 {
                    self.pages.remove(page);
                }
                self.end_after(now, graces.silent, Cause::Silent);
            }
            Seen::Left { page, unsent } => {
                self.loaded(page);
                self.pages.remove(page);
                let grace = if unsent { graces.unsent } else { graces.close };
                self.end_after(now, grace, Cause::Left);
            }
            Seen::Started(grace) => self.end_after(now, grace, Cause::Unopened),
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
        if ending.cause != Cause::Silent
            && let Some(until) = self.still_coming(now, graces)
        {
            self.ending = Some(Ending { at: until + Duration::from_millis(10), ..ending });
            return None;
        }
        self.ending = None;
        Some(match ending.cause {
            Cause::Unopened => Ends::Unopened,
            Cause::Left | Cause::Silent => Ends::Closed,
        })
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
        let a = p.asked("run", t, &GRACES);
        p.see(Seen::Connected(&a), t, &GRACES);
        p.see(Seen::Left { page: &a, unsent: false }, t + secs(1), &GRACES);
        assert_eq!(run_until(&mut p, t + secs(10)), Some((Ends::Closed, t + secs(1) + GRACES.close)));
    }

    #[test]
    fn a_reload_keeps_its_review() {
        let t = Instant::now();
        let mut p = Presence::default();
        let a = p.asked("run", t, &GRACES);
        p.see(Seen::Connected(&a), t, &GRACES);
        // As a browser does it: the new page is asked for, then the old one goes.
        let b = p.asked("run", t + secs(5), &GRACES);
        p.see(Seen::Left { page: &a, unsent: false }, t + secs(5), &GRACES);
        assert_eq!(run_until(&mut p, t + secs(30)), None);
        p.see(Seen::Connected(&b), t + secs(30), &GRACES);
        assert_eq!(p.ending(), None);
    }

    #[test]
    fn a_page_asked_for_that_never_comes_holds_a_review_only_while_it_could_load() {
        let t = Instant::now();
        let mut p = Presence::default();
        p.asked("run", t, &GRACES);
        let a = p.asked("run", t, &GRACES);
        p.see(Seen::Connected(&a), t, &GRACES);
        p.see(Seen::Left { page: &a, unsent: false }, t + secs(1), &GRACES);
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
        p.asked("run", t + GRACES.silent - secs(1), &GRACES);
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
        let a = p.asked("run", t, &GRACES);
        p.see(Seen::Left { page: &a, unsent: false }, t, &GRACES);
        assert!(!p.expected(t, &GRACES));
        assert_eq!(run_until(&mut p, t + secs(10)), Some((Ends::Closed, t + GRACES.close)));
    }

    #[test]
    fn reading_status_preserves_the_next_arrival_and_its_deadline() {
        let t = Instant::now();
        for observed in [true, false] {
            for arrives in [true, false] {
                let mut p = Presence::default();
                p.asked("run", t, &GRACES);
                let now = t + GRACES.load;
                let new = p.asked("run", now, &GRACES);
                if observed {
                    assert!(p.expected(now, &GRACES));
                }
                if arrives {
                    p.see(Seen::Connected(&new), now, &GRACES);
                }
                p.see(Seen::Left { page: &new, unsent: false }, now, &GRACES);
                assert_eq!(run_until(&mut p, now + GRACES.close), Some((Ends::Closed, now + GRACES.close)));
                assert!(!p.expected(now + GRACES.close, &GRACES));
            }
        }
    }

    #[test]
    fn a_late_leave_cannot_consume_the_replacement_pages_load() {
        let t = Instant::now();
        let mut p = Presence::default();
        let old = p.asked("run", t, &GRACES);
        let now = t + GRACES.load;
        let replacement = p.asked("run", now, &GRACES);
        p.see(Seen::Left { page: &old, unsent: false }, now, &GRACES);
        assert_eq!(run_until(&mut p, now + GRACES.close), None);
        assert!(p.expected(now + GRACES.close, &GRACES));
        p.see(Seen::Connected(&replacement), now + GRACES.close, &GRACES);
        assert!(!p.expected(now + GRACES.close, &GRACES));
        assert_eq!(p.ending(), None);
    }

    #[test]
    fn a_duplicated_tab_is_a_page_of_its_own() {
        let t = Instant::now();
        let mut p = Presence::default();
        let document = p.asked("run", t, &GRACES);
        let [first, copy] = ["a", "b"].map(|page| format!("{document}.{page}"));
        p.see(Seen::Connected(&first), t, &GRACES);
        assert!(!p.expected(t, &GRACES));
        // From the browser's cache: the document is not asked for again.
        p.see(Seen::Connected(&copy), t, &GRACES);
        p.see(Seen::Left { page: &copy, unsent: false }, t, &GRACES);
        assert!(p.holds(&first) && !p.holds(&copy));
        assert_eq!(p.ending(), None);
        p.see(Seen::Left { page: &first, unsent: false }, t, &GRACES);
        assert_eq!(run_until(&mut p, t + secs(10)), Some((Ends::Closed, t + GRACES.close)));
    }

    #[test]
    fn a_page_holds_the_review_until_its_last_stream_drops() {
        let t = Instant::now();
        let mut p = Presence::default();
        let page = p.asked("run", t, &GRACES);
        p.see(Seen::Connected(&page), t, &GRACES);
        p.see(Seen::Connected(&page), t, &GRACES);
        let next = p.asked("run", t, &GRACES);
        p.see(Seen::Disconnected(&page), t, &GRACES);
        assert!(p.connected() && p.holds(&page) && !p.holds(&next));
        assert_eq!(p.ending(), None);
        p.see(Seen::Disconnected(&page), t, &GRACES);
        assert!(!p.connected() && !p.holds(&page));
        assert!(p.expected(t, &GRACES));
    }

    #[test]
    fn timer_cause_determines_whether_a_loading_page_can_hold_the_review() {
        let t = Instant::now();
        // Equal durations distinguish a timer's policy from its length.
        for grace in [secs(1), secs(2), secs(3)] {
            let graces = Graces { close: grace, unsent: grace, silent: secs(2), load: secs(10) };
            for event in [
                Seen::Started(grace),
                Seen::Left { page: "old", unsent: false },
                Seen::Left { page: "old", unsent: true },
                Seen::Disconnected("old"),
            ] {
                let mut p = Presence::default();
                if !matches!(event, Seen::Started(_)) {
                    p.see(Seen::Connected("old"), t, &graces);
                }
                p.see(event, t, &graces);
                let silent = matches!(event, Seen::Disconnected(_));
                let deadline = t + if silent { graces.silent } else { grace };
                p.asked("run", deadline - Duration::from_millis(1), &graces);
                assert_eq!(p.ending().unwrap().at, deadline);
                if silent {
                    assert_eq!(p.due(deadline, &graces), Some(Ends::Closed));
                } else {
                    assert_eq!(p.due(deadline, &graces), None, "{event:?} with {grace:?}");
                    let until = deadline + graces.load + secs(1);
                    let ends = if matches!(event, Seen::Started(_)) { Ends::Unopened } else { Ends::Closed };
                    assert_eq!(p.due(until, &graces), Some(ends));
                }
            }
        }
    }

    #[test]
    #[ignore = "optimized timing for bun run scoreboard"]
    fn pending_pages_benchmark() {
        let t = Instant::now();
        let mut samples = Vec::new();
        for run in 0..10 {
            let mut p = Presence::default();
            let pages: Vec<_> = (0..4096).map(|_| p.asked("run", t, &GRACES)).collect();
            let start = Instant::now();
            for page in &pages {
                assert!(std::hint::black_box(&mut p).expected(t, &GRACES));
                p.see(Seen::Connected(page), t, &GRACES);
            }
            let elapsed = start.elapsed().as_nanos();
            assert!(!p.expected(t, &GRACES));
            if run > 0 {
                samples.push(elapsed);
            }
        }
        samples.sort_unstable();
        eprintln!("pending_pages_ns={}", samples[samples.len() / 2]);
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
            let mut names = ["a", "b", "c"].map(String::from);
            for _ in 0..30 {
                let slot = random(3) as usize;
                let page = names[slot].as_str();
                let seen = match random(6) {
                    0 => {
                        names[slot] = p.asked("run", now, &GRACES);
                        continue;
                    }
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
