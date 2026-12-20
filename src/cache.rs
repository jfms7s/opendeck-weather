//! A small keyed TTL cache in front of Open-Meteo, so any number of keys
//! and dials showing the same place share one request per refresh window.
//!
//! - Fresh values (younger than `ttl`) are returned without a request.
//! - Concurrent callers with nothing usable for a key wait on one in-flight
//!   fetch instead of each firing their own (per-key async fetch guard);
//!   callers with a usable value get it at once, so a press never waits
//!   behind a refresh that hangs.
//! - A failed fetch falls back to the last good value while it is younger
//!   than `stale_after`, so a network blip doesn't blank every key.
//! - After a failure, the key isn't retried for `retry_after` (counted from
//!   when the failed attempt started), so a dead network doesn't turn every
//!   render into a request storm.
//! - Every value comes back as `Cached`, which says whether it is past its
//!   TTL (a fallback after a failed refresh), so the card can say so.
//! - `refresh` fetches even when the value is fresh (a "refresh now"
//!   gesture), but keeps everything else: the backoff, the stale fallback,
//!   and not waiting behind an in-flight fetch.
//! - `peek` never fetches or waits: it answers with what a `get` could
//!   serve now, and whether a `get` would fetch, so a caller can fetch in
//!   the background (IPMA warnings, which must never delay a card).
//! - A key nobody has used for longer than `stale_after` is dropped the
//!   next time a new key arrives, so searched-and-abandoned places don't
//!   stay resident for the life of the process.

use std::collections::HashMap;
use std::fmt::Display;
use std::hash::Hash;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Mutex as AsyncMutex;
use tokio::time::Instant;

#[derive(Debug, Clone, Copy)]
pub struct CachePolicy {
    pub ttl: Duration,
    pub retry_after: Duration,
    pub stale_after: Duration,
}

struct Slot<V, E> {
    value: Option<(Instant, Arc<V>)>,
    last_error: Option<(Instant, E)>,
    /// Finished fetch attempts, so a refresh that waited on another
    /// caller's fetch can tell it already has a newer answer.
    attempts: u64,
}

/// One key's state and its fetch guard. `state` is a std mutex, only ever
/// locked briefly and never across an `.await`; `fetching` is held for the
/// whole fetch, so at most one request per key is in flight.
struct SlotCell<V, E> {
    state: Mutex<Slot<V, E>>,
    fetching: AsyncMutex<()>,
}

impl<V, E> SlotCell<V, E> {
    fn state(&self) -> std::sync::MutexGuard<'_, Slot<V, E>> {
        self.state.lock().expect("cache slot lock poisoned")
    }
}

type SharedSlot<V, E> = Arc<SlotCell<V, E>>;

/// A value from the cache, and whether it is older than the TTL - served
/// only because refreshing it failed - so callers can mark it as old.
#[derive(Debug)]
pub struct Cached<V> {
    pub value: Arc<V>,
    pub stale: bool,
}

pub struct Cache<K, V, E> {
    policy: CachePolicy,
    slots: Mutex<HashMap<K, SharedSlot<V, E>>>,
}

impl<K: Eq + Hash + Clone, V, E: Clone + Display> Cache<K, V, E> {
    pub fn new(policy: CachePolicy) -> Self {
        Self {
            policy,
            slots: Mutex::new(HashMap::new()),
        }
    }

    fn slot(&self, key: &K) -> SharedSlot<V, E> {
        let mut slots = self.slots.lock().expect("cache map lock poisoned");
        if !slots.contains_key(key) {
            self.evict_abandoned(&mut slots);
        }
        slots
            .entry(key.clone())
            .or_insert_with(|| {
                Arc::new(SlotCell {
                    state: Mutex::new(Slot {
                        value: None,
                        last_error: None,
                        attempts: 0,
                    }),
                    fetching: AsyncMutex::new(()),
                })
            })
            .clone()
    }

    /// Drops slots nobody holds whose value and last error are both older
    /// than `stale_after`: places no instance shows any more. A key in use
    /// is refreshed every few minutes (or keeps a recent error), so only
    /// abandoned ones go, and only when a new key arrives.
    fn evict_abandoned(&self, slots: &mut HashMap<K, SharedSlot<V, E>>) {
        let now = Instant::now();
        let recent = |at: Instant| now.duration_since(at) < self.policy.stale_after;
        slots.retain(|_, cell| {
            if Arc::strong_count(cell) > 1 {
                return true;
            }
            let state = cell.state();
            state.value.as_ref().is_some_and(|(at, _)| recent(*at))
                || state.last_error.as_ref().is_some_and(|(at, _)| recent(*at))
        });
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.slots.lock().expect("cache map lock poisoned").len()
    }

    /// The last good value, if it is still young enough to show at `now`.
    fn usable(&self, slot: &Slot<V, E>, now: Instant, stale: bool) -> Option<Cached<V>> {
        slot.value
            .as_ref()
            .filter(|(at, _)| now.duration_since(*at) < self.policy.stale_after)
            .map(|(_, v)| Cached {
                value: v.clone(),
                stale,
            })
    }

    /// The answer when no fetch is due: the value is fresh (unless
    /// `refreshing`), or the key is backing off after a failure. `None`
    /// means it's time to fetch.
    fn settled(
        &self,
        slot: &Slot<V, E>,
        now: Instant,
        refreshing: bool,
    ) -> Option<Result<Cached<V>, E>> {
        if !refreshing
            && let Some((at, v)) = &slot.value
            && now.duration_since(*at) < self.policy.ttl
        {
            return Some(Ok(Cached {
                value: v.clone(),
                stale: false,
            }));
        }
        if let Some((at, e)) = &slot.last_error
            && now.duration_since(*at) < self.policy.retry_after
        {
            return Some(self.usable(slot, now, true).ok_or_else(|| e.clone()));
        }
        None
    }

    pub async fn get<F, Fut>(&self, key: &K, fetch: F) -> Result<Cached<V>, E>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<V, E>>,
    {
        self.fetch_unless_settled(key, fetch, false).await
    }

    /// Like `get`, but fetches even while the value is fresh. Still backs
    /// off after a failure, and still answers with the previous value when
    /// the fetch fails or another caller's fetch is in flight.
    pub async fn refresh<F, Fut>(&self, key: &K, fetch: F) -> Result<Cached<V>, E>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<V, E>>,
    {
        self.fetch_unless_settled(key, fetch, true).await
    }

    /// What `key` holds without fetching or waiting, and whether a fetch is
    /// due (past the TTL, outside the backoff, none in flight). The value is
    /// `stale` only when the last attempt failed - one merely past its TTL,
    /// still to be refreshed, is not, as for callers of an in-flight `get`.
    pub fn peek(&self, key: &K) -> (Option<Cached<V>>, bool) {
        let cell = self.slot(key);
        let state = cell.state();
        let now = Instant::now();
        match self.settled(&state, now, false) {
            Some(answer) => (answer.ok(), false),
            None => {
                let in_flight = cell.fetching.try_lock().is_err();
                let stale = state.last_error.is_some();
                (self.usable(&state, now, stale), !in_flight)
            }
        }
    }

    async fn fetch_unless_settled<F, Fut>(
        &self,
        key: &K,
        fetch: F,
        refreshing: bool,
    ) -> Result<Cached<V>, E>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<V, E>>,
    {
        let cell = self.slot(key);

        let (guard, attempts_seen) = {
            let state = cell.state();
            let now = Instant::now();
            if let Some(answer) = self.settled(&state, now, refreshing) {
                return answer;
            }
            let guard = match cell.fetching.try_lock() {
                Ok(guard) => Some(guard),
                Err(_) => {
                    // Someone else is fetching. Don't wait for them if there
                    // is something to show; it's gray only if the previous
                    // attempt failed, so a healthy refresh doesn't flash gray.
                    let stale = state.last_error.is_some();
                    if let Some(cached) = self.usable(&state, now, stale) {
                        return Ok(cached);
                    }
                    None
                }
            };
            (guard, state.attempts)
        };
        let _guard = match guard {
            Some(guard) => guard,
            None => cell.fetching.lock().await,
        };

        // Another caller may have just finished a fetch while we waited;
        // its answer is new enough for a refresh too.
        let started = {
            let state = cell.state();
            let now = Instant::now();
            let still_refreshing = refreshing && state.attempts == attempts_seen;
            if let Some(answer) = self.settled(&state, now, still_refreshing) {
                return answer;
            }
            now
        };

        // Back off from when this attempt started: a request that hangs until
        // its timeout must not push the next retry past the next refresh.
        let result = fetch().await;
        let mut state = cell.state();
        state.attempts += 1;
        match result {
            Ok(v) => {
                let v = Arc::new(v);
                state.value = Some((Instant::now(), v.clone()));
                state.last_error = None;
                Ok(Cached {
                    value: v,
                    stale: false,
                })
            }
            Err(e) => {
                state.last_error = Some((started, e.clone()));
                let fallback = self.usable(&state, started, true);
                // Logged here, once per real attempt (at most once per
                // `retry_after` per key), rather than by every render that
                // gets the error back: the backoff path above stays silent.
                // The key isn't named, so no place reaches the log.
                log::warn!("{}", failure_message(&e, fallback.is_some()));
                fallback.ok_or(e)
            }
        }
    }
}

/// The log line for a failed fetch attempt.
fn failure_message(e: &impl Display, has_fallback: bool) -> String {
    if has_fallback {
        format!("refresh failed, showing older data: {e}")
    } else {
        format!("refresh failed, no data to fall back on: {e}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    const POLICY: CachePolicy = CachePolicy {
        ttl: Duration::from_secs(600),
        retry_after: Duration::from_secs(60),
        stale_after: Duration::from_secs(3600),
    };

    type TestCache = Cache<&'static str, u32, String>;

    async fn get(
        cache: &TestCache,
        calls: &AtomicU32,
        result: Result<u32, String>,
    ) -> Result<u32, String> {
        cache
            .get(&"k", || async {
                calls.fetch_add(1, Ordering::SeqCst);
                result
            })
            .await
            .map(|c| *c.value)
    }

    #[tokio::test(start_paused = true)]
    async fn peek_never_fetches_and_says_when_a_fetch_is_due() {
        let cache = TestCache::new(POLICY);
        let calls = AtomicU32::new(0);
        let peek = |cache: &TestCache| {
            let (v, due) = cache.peek(&"k");
            (v.map(|c| (*c.value, c.stale)), due)
        };
        // Empty: nothing to show, a fetch is due.
        assert_eq!(peek(&cache), (None, true));
        get(&cache, &calls, Ok(1)).await.unwrap();
        // Fresh: served, nothing due.
        assert_eq!(peek(&cache), (Some((1, false)), false));
        // Past the TTL: still served, a fetch is due.
        tokio::time::advance(POLICY.ttl).await;
        assert_eq!(peek(&cache), (Some((1, false)), true));
        // A failure: inside the backoff the old value, nothing due.
        get(&cache, &calls, Err("down".into())).await.unwrap();
        assert_eq!(peek(&cache), (Some((1, true)), false));
        tokio::time::advance(POLICY.retry_after).await;
        assert_eq!(peek(&cache), (Some((1, true)), true));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn peek_reports_nothing_due_while_a_fetch_is_in_flight() {
        let cache = Arc::new(TestCache::new(POLICY));
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let fetching = {
            let cache = cache.clone();
            tokio::spawn(async move {
                cache
                    .get(&"k", || async {
                        released.await.ok();
                        Ok(7)
                    })
                    .await
            })
        };
        tokio::task::yield_now().await;
        assert!(matches!(cache.peek(&"k"), (None, false)));
        release.send(()).unwrap();
        fetching.await.unwrap().unwrap();
        assert!(matches!(cache.peek(&"k"), (Some(_), false)));
    }

    #[test]
    fn a_failure_says_whether_older_data_is_shown() {
        assert_eq!(
            failure_message(&"timed out", true),
            "refresh failed, showing older data: timed out"
        );
        assert_eq!(
            failure_message(&"timed out", false),
            "refresh failed, no data to fall back on: timed out"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn renders_inside_the_backoff_reuse_the_error_without_another_attempt() {
        // The failure is logged where the fetch ran, so one attempt is one
        // log line however many renders ask in the meantime.
        let cache = TestCache::new(POLICY);
        let calls = AtomicU32::new(0);
        for _ in 0..5 {
            assert_eq!(
                get(&cache, &calls, Err("down".into())).await,
                Err("down".into())
            );
            tokio::time::advance(Duration::from_secs(10)).await;
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1, "one attempt in 50 s");
        tokio::time::advance(Duration::from_secs(11)).await;
        assert_eq!(
            get(&cache, &calls, Err("down".into())).await,
            Err("down".into())
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2, "retried after 60 s");
    }

    #[tokio::test(start_paused = true)]
    async fn abandoned_keys_are_evicted_when_a_new_key_arrives() {
        let cache = TestCache::new(POLICY);
        let fetch = |v: u32| move || async move { Ok::<u32, String>(v) };
        let fail = || async { Err::<u32, String>("down".into()) };
        cache.get(&"old", fetch(1)).await.unwrap();
        cache.get(&"failing", fail).await.unwrap_err();
        tokio::time::advance(Duration::from_secs(3000)).await;
        cache.get(&"recent", fetch(2)).await.unwrap();
        tokio::time::advance(Duration::from_secs(601)).await;
        // "old" and "failing" are now past stale_after; "recent" is not.
        cache.get(&"new", fetch(3)).await.unwrap();
        assert_eq!(cache.len(), 2, "old and failing evicted");
        let calls = AtomicU32::new(0);
        let again = cache
            .get(&"recent", || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(9)
            })
            .await
            .unwrap();
        assert_eq!(
            *again.value, 9,
            "past its TTL, so refetched; the slot survived"
        );
        assert_eq!(cache.len(), 2, "an existing key evicts nothing");
        // A key with a recent error is kept, so its backoff holds.
        cache.get(&"down", fail).await.unwrap_err();
        tokio::time::advance(Duration::from_secs(30)).await;
        cache.get(&"another", fetch(4)).await.unwrap();
        assert_eq!(cache.len(), 4);
        let calls = AtomicU32::new(0);
        assert_eq!(get_key(&cache, "down", &calls).await, Err("down".into()));
        assert_eq!(calls.load(Ordering::SeqCst), 0, "still backing off");
    }

    #[tokio::test(start_paused = true)]
    async fn a_key_in_use_is_not_evicted_however_old() {
        let cache = TestCache::new(POLICY);
        let held = cache.slot(&"held"); // never fetched: nothing recent
        cache.get(&"idle", || async { Ok(1) }).await.unwrap();
        tokio::time::advance(POLICY.stale_after * 2).await;
        cache.get(&"new", || async { Ok(2) }).await.unwrap();
        assert_eq!(cache.len(), 2, "idle evicted, held and new kept");
        drop(held);
        cache.get(&"newer", || async { Ok(3) }).await.unwrap();
        assert_eq!(cache.len(), 2, "released, the empty slot goes too");
    }

    #[tokio::test(start_paused = true)]
    async fn a_value_or_error_exactly_stale_after_old_is_abandoned() {
        let nanosecond = Duration::from_nanos(1);
        for fail in [false, true] {
            let cache = TestCache::new(POLICY);
            let put = async |key: &'static str| {
                let _ = cache
                    .get(&key, move || async move {
                        if fail { Err("down".to_string()) } else { Ok(1) }
                    })
                    .await;
            };
            put("a").await;
            tokio::time::advance(POLICY.stale_after - nanosecond).await;
            put("b").await;
            assert_eq!(
                cache.len(),
                2,
                "just inside stale_after: kept (fail={fail})"
            );
            tokio::time::advance(nanosecond).await;
            put("c").await;
            assert_eq!(
                cache.len(),
                2,
                "exactly stale_after: a evicted (fail={fail})"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_value_exactly_stale_after_old_is_not_served_as_a_fallback() {
        let nanosecond = Duration::from_nanos(1);
        let (cache, calls) = expired().await;
        tokio::time::advance(POLICY.stale_after - Duration::from_secs(601) - nanosecond).await;
        assert_eq!(
            get(&cache, &calls, Err("down".into())).await,
            Ok(1),
            "just inside stale_after"
        );
        let (cache, calls) = expired().await;
        tokio::time::advance(POLICY.stale_after - Duration::from_secs(601)).await;
        assert_eq!(
            get(&cache, &calls, Err("down".into())).await,
            Err("down".into()),
            "exactly stale_after"
        );
    }

    async fn get_key(
        cache: &TestCache,
        key: &'static str,
        calls: &AtomicU32,
    ) -> Result<u32, String> {
        cache
            .get(&key, || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(1)
            })
            .await
            .map(|c| *c.value)
    }

    #[tokio::test(start_paused = true)]
    async fn fresh_values_are_served_without_refetching() {
        let cache = TestCache::new(POLICY);
        let calls = AtomicU32::new(0);
        assert_eq!(get(&cache, &calls, Ok(1)).await, Ok(1));
        tokio::time::advance(Duration::from_secs(599)).await;
        assert_eq!(get(&cache, &calls, Ok(2)).await, Ok(1));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    /// A cache that fetched 1 for `"k"` (one call), now just past its TTL.
    async fn expired() -> (TestCache, AtomicU32) {
        let cache = TestCache::new(POLICY);
        let calls = AtomicU32::new(0);
        get(&cache, &calls, Ok(1)).await.unwrap();
        tokio::time::advance(Duration::from_secs(601)).await;
        (cache, calls)
    }

    /// `expired`, then a refetch that failed and fell back to the stale 1
    /// (two calls); the cache is now backing off.
    async fn failed_after_expiry() -> (TestCache, AtomicU32) {
        let (cache, calls) = expired().await;
        assert_eq!(get(&cache, &calls, Err("down".into())).await, Ok(1));
        (cache, calls)
    }

    #[tokio::test(start_paused = true)]
    async fn expired_values_are_refetched() {
        let (cache, calls) = expired().await;
        assert_eq!(get(&cache, &calls, Ok(2)).await, Ok(2));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    async fn refresh(
        cache: &TestCache,
        calls: &AtomicU32,
        result: Result<u32, String>,
    ) -> Result<u32, String> {
        cache
            .refresh(&"k", || async {
                calls.fetch_add(1, Ordering::SeqCst);
                result
            })
            .await
            .map(|c| *c.value)
    }

    #[tokio::test(start_paused = true)]
    async fn refresh_fetches_even_inside_the_ttl() {
        let cache = TestCache::new(POLICY);
        let calls = AtomicU32::new(0);
        get(&cache, &calls, Ok(1)).await.unwrap();
        tokio::time::advance(Duration::from_secs(5)).await;
        assert_eq!(refresh(&cache, &calls, Ok(2)).await, Ok(2));
        assert_eq!(
            get(&cache, &calls, Ok(3)).await,
            Ok(2),
            "the new value is cached"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn refresh_keeps_the_backoff_after_a_failure() {
        let (cache, calls) = failed_after_expiry().await;
        tokio::time::advance(Duration::from_secs(30)).await;
        let stale = cache.refresh(&"k", || async { Ok(9) }).await.unwrap();
        assert_eq!((*stale.value, stale.stale), (1, true));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "no fetch while backing off"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_refresh_keeps_serving_the_previous_value() {
        let cache = TestCache::new(POLICY);
        let calls = AtomicU32::new(0);
        get(&cache, &calls, Ok(1)).await.unwrap();
        assert_eq!(refresh(&cache, &calls, Err("down".into())).await, Ok(1));
        assert_eq!(get(&cache, &calls, Ok(2)).await, Ok(1));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_refresh_that_waited_on_a_fetch_uses_its_result() {
        let cache = Arc::new(TestCache::new(POLICY));
        let calls = Arc::new(AtomicU32::new(0));
        let slow = {
            let (cache, calls) = (cache.clone(), calls.clone());
            tokio::spawn(async move {
                cache
                    .get(&"k", || async {
                        calls.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        Ok(1)
                    })
                    .await
                    .map(|c| *c.value)
            })
        };
        tokio::task::yield_now().await;
        // Nothing to show yet, so the refresh waits on the get's fetch.
        assert_eq!(refresh(&cache, &calls, Ok(2)).await, Ok(1));
        assert_eq!(slow.await.unwrap(), Ok(1));
        assert_eq!(calls.load(Ordering::SeqCst), 1, "one request, not two");
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_refresh_falls_back_to_the_stale_value() {
        let (cache, calls) = expired().await;
        assert_eq!(get(&cache, &calls, Err("down".into())).await, Ok(1));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn while_backing_off_the_stale_value_is_served_without_refetching() {
        // Every render during an outage after the first failure goes here.
        let (cache, calls) = failed_after_expiry().await;
        tokio::time::advance(Duration::from_secs(30)).await;
        assert_eq!(get(&cache, &calls, Ok(2)).await, Ok(1));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "no fetch while backing off"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn while_backing_off_a_value_past_stale_after_is_not_served() {
        let cache = TestCache::new(POLICY);
        let calls = AtomicU32::new(0);
        get(&cache, &calls, Ok(1)).await.unwrap();
        tokio::time::advance(Duration::from_secs(3590)).await;
        assert_eq!(get(&cache, &calls, Err("down".into())).await, Ok(1));
        tokio::time::advance(Duration::from_secs(20)).await;
        assert_eq!(get(&cache, &calls, Ok(2)).await, Err("down".into()));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_failure_backs_off_from_when_the_fetch_started() {
        // A request that hangs until its timeout: the next attempt is due
        // `retry_after` after the attempt began, not after it gave up, or a
        // once-a-minute refresh would only retry every other minute.
        let cache = TestCache::new(POLICY);
        let calls = AtomicU32::new(0);
        let slow_failure = cache.get(&"k", || async {
            calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_secs(10)).await;
            Err::<u32, _>("timeout".to_string())
        });
        assert!(slow_failure.await.is_err());
        tokio::time::advance(Duration::from_secs(50)).await; // 60s since the start
        assert_eq!(get(&cache, &calls, Ok(1)).await, Ok(1));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_callers_share_one_in_flight_fetch() {
        let cache = TestCache::new(POLICY);
        let calls = AtomicU32::new(0);
        let fetch = || async {
            calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_secs(1)).await;
            Ok::<_, String>(7)
        };
        let (a, b) = tokio::join!(cache.get(&"k", fetch), cache.get(&"k", fetch));
        assert_eq!((*a.unwrap().value, *b.unwrap().value), (7, 7));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    /// Starts a refresh that hangs for 10 s and then fails, and 2 s into it a
    /// second `get` (a press). Returns what the press got and how long it took.
    async fn press_during_a_hanging_refresh(
        cache: &TestCache,
        calls: &AtomicU32,
    ) -> (Result<(u32, bool), String>, Duration) {
        let hanging_refresh = cache.get(&"k", || async {
            calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_secs(10)).await;
            Err::<u32, _>("timeout".to_string())
        });
        let press = async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let started = Instant::now();
            let got = cache
                .get(&"k", || async {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok::<_, String>(9)
                })
                .await
                .map(|c| (*c.value, c.stale));
            (got, started.elapsed())
        };
        let (refresh, press) = tokio::join!(hanging_refresh, press);
        assert!(refresh.is_ok(), "the refresh falls back to the old value");
        press
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_with_a_usable_value_does_not_wait_for_an_in_flight_fetch() {
        let (cache, calls) = expired().await;
        let (got, waited) = press_during_a_hanging_refresh(&cache, &calls).await;
        assert_eq!(waited, Duration::ZERO, "the press waited for the fetch");
        assert_eq!(
            got,
            Ok((1, false)),
            "a healthy refresh isn't shown as stale"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2, "the press didn't fetch");
    }

    #[tokio::test(start_paused = true)]
    async fn after_a_failed_attempt_a_caller_that_does_not_wait_gets_a_stale_value() {
        let (cache, calls) = failed_after_expiry().await;
        tokio::time::advance(Duration::from_secs(61)).await; // past retry_after
        let (got, waited) = press_during_a_hanging_refresh(&cache, &calls).await;
        assert_eq!(waited, Duration::ZERO, "the press waited for the fetch");
        assert_eq!(got, Ok((1, true)));
        assert_eq!(calls.load(Ordering::SeqCst), 3, "the press didn't fetch");
    }

    #[tokio::test(start_paused = true)]
    async fn values_served_past_their_ttl_are_reported_stale() {
        let cache = TestCache::new(POLICY);
        let get_flag = |result: Result<u32, String>| {
            let cache = &cache;
            async move {
                cache
                    .get(&"k", || async { result })
                    .await
                    .map(|c| (*c.value, c.stale))
            }
        };
        assert_eq!(get_flag(Ok(1)).await, Ok((1, false)));
        tokio::time::advance(Duration::from_secs(599)).await;
        assert_eq!(get_flag(Ok(9)).await, Ok((1, false)), "within the TTL");
        tokio::time::advance(Duration::from_secs(2)).await;
        assert_eq!(get_flag(Err("down".into())).await, Ok((1, true)));
        assert_eq!(get_flag(Ok(9)).await, Ok((1, true)), "backing off");
        tokio::time::advance(Duration::from_secs(60)).await;
        assert_eq!(get_flag(Ok(2)).await, Ok((2, false)), "recovered");
    }

    #[tokio::test(start_paused = true)]
    async fn stale_values_expire_eventually() {
        let cache = TestCache::new(POLICY);
        let calls = AtomicU32::new(0);
        get(&cache, &calls, Ok(1)).await.unwrap();
        tokio::time::advance(Duration::from_secs(3601)).await;
        assert_eq!(
            get(&cache, &calls, Err("down".into())).await,
            Err("down".into())
        );
    }

    #[tokio::test(start_paused = true)]
    async fn failures_are_not_retried_until_retry_after() {
        let cache = TestCache::new(POLICY);
        let calls = AtomicU32::new(0);
        assert!(get(&cache, &calls, Err("down".into())).await.is_err());
        tokio::time::advance(Duration::from_secs(30)).await;
        assert_eq!(
            get(&cache, &calls, Ok(1)).await,
            Err("down".into()),
            "should still be backing off"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        tokio::time::advance(Duration::from_secs(31)).await;
        assert_eq!(get(&cache, &calls, Ok(1)).await, Ok(1));
    }

    #[tokio::test(start_paused = true)]
    async fn different_keys_are_cached_independently() {
        let cache = TestCache::new(POLICY);
        let a = cache
            .get(&"a", || async { Ok::<_, String>(1) })
            .await
            .unwrap();
        let b = cache
            .get(&"b", || async { Ok::<_, String>(2) })
            .await
            .unwrap();
        assert_eq!((*a.value, *b.value), (1, 2));
    }
}
