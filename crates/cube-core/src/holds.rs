//! What happens when the model provider isn't serving you: the credits ran
//! out, it refuses the key, it limits your rate, it is down
//! (`Client::unserved`). Everyone on that model waits, and one of them tries
//! again now and then; once a call is answered, all go on. Nobody guesses at
//! the cause: providers differ in what they answer when.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use cube_llm::Client;

use crate::clock;

/// The waits before each further try, and the one after them all.
const TRIES: [Duration; 6] = [
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(60),
    Duration::from_secs(120),
    Duration::from_secs(300),
    Duration::from_secs(600),
];
const AFTER: Duration = Duration::from_secs(900);

/// How long a hold lasts before you get a notification, once.
const TELL_AFTER: Duration = Duration::from_secs(60);

/// What is refused together: an endpoint, the key and the model.
type Line = (String, String, String);

fn line(client: &Client) -> Line {
    (client.endpoint.clone(), client.api_key.clone(), client.model.clone())
}

struct Hold {
    /// What the provider said.
    why: String,
    since: Instant,
    tries: usize,
    /// When it is tried again. None: only once you change something, as with
    /// a refused key.
    next: Option<Instant>,
    /// The same as the clock shows it.
    at: String,
    /// Someone is trying it now.
    trying: bool,
    told: bool,
}

/// Why nothing goes out to a model now, and when it is tried again.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Waits {
    /// In the provider's own words.
    pub(crate) why: String,
    pub(crate) then: String,
}

/// Every hold, for all agents.
#[derive(Default)]
pub(crate) struct Holds(Mutex<HashMap<Line, Hold>>);

/// Leave to send one request. Dropped with no `ended`, as when it was
/// stopped, someone else may try.
pub(crate) struct Leave {
    holds: Arc<Holds>,
    line: Line,
    /// It tries a model on hold.
    pub(crate) tries: bool,
}

impl Hold {
    /// Whether a request must wait at `now`.
    fn closed(&self, now: Instant) -> bool {
        self.trying || self.next.is_none_or(|n| n > now)
    }
}

impl Holds {
    fn all(&self) -> MutexGuard<'_, HashMap<Line, Hold>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether requests to `client`'s model wait now, and why.
    pub(crate) fn waits(&self, client: &Client, now: Instant) -> Option<Waits> {
        let all = self.all();
        let h = all.get(&line(client))?;
        h.closed(now).then(|| Waits {
            why: h.why.clone(),
            then: match h.next {
                _ if h.trying => "Trying again now.".into(),
                Some(_) => format!("Next try at {}, or when you write.", h.at),
                None => "Tried again once you change the settings, write or resume.".into(),
            },
        })
    }

    /// Whether the model is on hold, tried again right now or not.
    pub(crate) fn on(&self, client: &Client) -> bool {
        self.all().contains_key(&line(client))
    }

    /// Before each request. None: wait. While a model is on hold one caller
    /// gets through at each try.
    pub(crate) fn go(self: &Arc<Self>, client: &Client, now: Instant) -> Option<Leave> {
        let line = line(client);
        // Looked at and taken in one: several may come at the same moment.
        let tries = match self.all().get_mut(&line) {
            Some(h) if h.closed(now) => return None,
            Some(h) => {
                h.trying = true;
                true
            }
            None => false,
        };
        Some(Leave { holds: self.clone(), line, tries })
    }

    /// Try every model at the next chance: you changed the settings, wrote,
    /// or resumed.
    pub(crate) fn try_now(&self, now: Instant) {
        self.all().values_mut().for_each(|h| h.next = Some(now));
    }

    /// Forget them all: other settings, so what was refused may not be now.
    pub(crate) fn clear(&self) {
        self.all().clear();
    }

    /// What to notify you of: a hold that lasts, each once.
    pub(crate) fn to_tell(&self, now: Instant) -> Option<String> {
        let mut all = self.all();
        let h = all.values_mut().find(|h| !h.told && now.saturating_duration_since(h.since) >= TELL_AFTER)?;
        h.told = true;
        Some(h.why.clone())
    }
}

impl Leave {
    /// What came of the request: `Err` with what the client says if it failed.
    pub(crate) fn ended<T>(self, client: &Client, result: &Result<T, String>, now: Instant) {
        let mut all = self.holds.all();
        match result {
            // Not `ended` by the provider: stopped, which says nothing of it.
            Err(_) if client.is_stopped() => {}
            Err(why) if client.unserved() => {
                let h = all.entry(self.line.clone()).or_insert_with(|| Hold { why: why.clone(), since: now, tries: 0, next: Some(now), at: String::new(), trying: self.tries, told: false });
                // Several were asking when it began: only one try counts.
                if h.tries == 0 || self.tries {
                    let wait = TRIES.get(h.tries).copied().unwrap_or(AFTER);
                    h.next = (!client.auth_refused()).then(|| now + wait);
                    h.at = clock::time(clock::now_ms() + wait.as_millis() as u64);
                    h.tries += 1;
                    h.why.clone_from(why);
                }
            }
            // Answered, if only to say what is wrong with the request.
            _ => _ = all.remove(&self.line),
        }
    }
}

impl Drop for Leave {
    fn drop(&mut self) {
        if self.tries
            && let Some(h) = self.holds.all().get_mut(&self.line)
        {
            h.trying = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(c: &Client, status: u16) -> Result<(), String> {
        c.fail_with(status);
        Err(format!("HTTP {status}"))
    }

    /// A client, and the hold that began when it was refused with `status`.
    fn held(status: u16) -> (Client, Arc<Holds>, Instant) {
        let (c, holds, t) = (Client::new("http://x", "k", "m"), Arc::new(Holds::default()), Instant::now());
        holds.go(&c, t).unwrap().ended(&c, &refused(&c, status), t);
        (c, holds, t)
    }

    /// One caller tries at each time, each later than the last; the others
    /// wait, and all go on once a call is answered.
    #[test]
    fn one_tries_again_while_the_others_wait() {
        let holds = Arc::new(Holds::default());
        let (a, b) = (Client::new("http://x", "k", "m"), Client::new("http://x", "k", "m"));
        let other = Client::new("http://x", "k", "another");
        let t = Instant::now();
        let secs = Duration::from_secs;
        let (one, two) = (holds.go(&a, t).unwrap(), holds.go(&b, t).unwrap());
        assert!(!one.tries && holds.waits(&a, t).is_none());
        one.ended(&a, &refused(&a, 402), t);
        // Its call was out when the hold began: the wait stays as it was.
        two.ended(&b, &refused(&b, 429), t + secs(1));
        assert!(holds.waits(&b, t + secs(1)).is_some_and(|w| w.why == "HTTP 402" && w.then.starts_with("Next try at ")));
        let next = |now| holds.all().values().next().unwrap().next.unwrap().duration_since(now);
        assert_eq!(next(t), secs(5));
        assert!(holds.go(&a, t + secs(1)).is_none() && holds.go(&b, t + secs(1)).is_none());
        assert!(holds.waits(&other, t).is_none(), "another model isn't held");
        let mut now = t + secs(5);
        for wait in [30, 60, 120, 300, 600, 900, 900] {
            let tries = holds.go(&b, now).unwrap();
            assert!(tries.tries && holds.go(&a, now).is_none(), "one at a time");
            assert_eq!(holds.waits(&a, now).unwrap().then, "Trying again now.");
            tries.ended(&b, &refused(&b, 429), now);
            assert_eq!(next(now), secs(wait));
            now += secs(wait);
        }
        // One that was stopped leaves the try to the next.
        drop(holds.go(&a, now).unwrap());
        let tries = holds.go(&b, now).unwrap();
        b.fail_with(0);
        tries.ended(&b, &Ok(()), now);
        assert!(!holds.on(&a) && holds.go(&a, now).is_some_and(|l| !l.tries));
    }

    #[test]
    fn of_many_at_once_only_one_tries() {
        let holds = Arc::new(Holds::default());
        let c = Client::new("http://x", "k", "m");
        let t = Instant::now();
        for _ in 0..50 {
            holds.go(&c, t).unwrap().ended(&c, &refused(&c, 402), t);
            holds.try_now(t);
            let start = std::sync::Barrier::new(8);
            let leaves: Vec<_> = std::thread::scope(|s| {
                let all: Vec<_> = (0..8).map(|_| s.spawn(|| { start.wait(); holds.go(&Client::new("http://x", "k", "m"), t) })).collect();
                all.into_iter().filter_map(|t| t.join().unwrap()).collect()
            });
            assert_eq!(leaves.len(), 1);
            holds.clear();
        }
    }

    #[test]
    fn a_refused_key_waits_for_you() {
        let (c, holds, t) = held(401);
        let day = t + Duration::from_secs(86_400);
        let waits = || holds.waits(&c, day).unwrap().then;
        assert!(waits().contains("change the settings"));
        holds.try_now(day);
        holds.go(&c, day).unwrap().ended(&c, &refused(&c, 403), day);
        assert!(waits().contains("change the settings"), "not on a timer after that either");
        // A request refused for what is in it says the provider is there.
        holds.try_now(day);
        holds.go(&c, day).unwrap().ended(&c, &refused(&c, 400), day);
        assert!(!holds.on(&c));
    }

    #[test]
    fn a_hold_that_lasts_is_told_once() {
        let (_, holds, t) = held(503);
        assert_eq!(holds.to_tell(t + Duration::from_secs(59)), None);
        assert_eq!(holds.to_tell(t + Duration::from_secs(60)), Some("HTTP 503".into()));
        assert_eq!(holds.to_tell(t + Duration::from_secs(600)), None);
    }
}
