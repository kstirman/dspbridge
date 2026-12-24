//! Completion handoff for overlapping embedded FIR streams. The queue mutex
//! protects the predicate and history together. Never hold it during I/O.
use super::*;
use std::sync::Condvar;

#[derive(Default)]
pub(super) struct Handoff {
    changed: Arc<Condvar>,
    waiting: Option<u64>,
    // Multiple byte-range readers may render the same selection.
    active: Vec<(String, u32, usize)>,
    epoch: u64,
    selection: u64,
}

impl Handoff {
    pub(super) fn invalidate(&mut self, reset: bool) {
        self.selection = self.selection.wrapping_add(1);
        if reset {
            self.epoch = self.epoch.wrapping_add(1);
            self.active.clear();
        }
        self.changed.notify_all();
    }
}

pub(crate) struct Render {
    queue: Arc<Mutex<Queue>>,
    key: String,
    rate: u32,
    epoch: u64,
}

// Only a completed render may publish. Drop also covers decode errors,
// cancelled consumers, failed dispatch and discarded speculative jobs.
impl Render {
    pub(crate) fn publish(&self, bytes: Vec<u8>) {
        let mut q = self.queue.lock().unwrap();
        if self.epoch == q.fir.epoch {
            q.save(self.key.clone(), self.rate, bytes);
            q.fir.changed.notify_all();
        }
    }
}
impl Drop for Render {
    fn drop(&mut self) {
        let mut q = self.queue.lock().unwrap();
        if self.epoch == q.fir.epoch {
            if let Some((_, _, count)) = q
                .fir
                .active
                .iter_mut()
                .find(|(key, rate, _)| *key == self.key && *rate == self.rate)
            {
                *count -= 1;
                q.fir.changed.notify_all();
            }
        }
    }
}

pub(crate) fn begin(
    queue: &Arc<Mutex<Queue>>,
    id: &str,
    rate: u32,
    seek: bool,
    timeout: Duration,
) -> Option<(Option<Arc<Vec<u8>>>, Render)> {
    let mut q = queue.lock().unwrap();
    if !q.accepts(id) {
        return None;
    }
    let selection = q.fir.selection;
    let predecessor = |q: &Queue| {
        id == q.next
            && id != q.previous
            && q.prior(id, rate).is_none()
            && (q
                .fir
                .active
                .iter()
                .any(|(key, hz, _)| key == &q.previous && *hz == rate)
                || (q.confirmed
                    && !q.previous.is_empty()
                    && !q.fir.active.iter().any(|(key, _, _)| key == &q.previous)))
    };
    if predecessor(&q) {
        // Reserve the remaining HTTP workers for playback and cancellation.
        if q.fir.waiting == Some(selection) {
            return None;
        }
        let changed = q.fir.changed.clone();
        q.fir.waiting = Some(selection);
        let (mut guard, _) = changed
            .wait_timeout_while(q, timeout, |q| {
                q.fir.selection == selection
                    && predecessor(q)
                    && !q
                        .fir
                        .active
                        .iter()
                        .any(|(key, hz, n)| key == &q.previous && *hz == rate && *n == 0)
            })
            .unwrap();
        if guard.fir.waiting == Some(selection) {
            guard.fir.waiting = None;
        }
        if guard.fir.selection != selection || predecessor(&guard) {
            return None;
        }
        q = guard;
    }
    // A URI can return later in the same queue. Its old tail may include
    // samples from a different predecessor if the track is short.
    if !q.confirmed && !seek && id == q.next && id != q.current {
        q.history.retain(|(key, _, _)| key != id);
    }
    let prior = if seek {
        q.prior(id, rate)
    } else {
        q.start(id, rate)
    };
    // Retain a failed predecessor until replacement so a retry cannot
    // accidentally turn a cancelled stream into a cold transition.
    let queue_state = &mut *q;
    queue_state.fir.active.retain(|(key, _, n)| {
        *n > 0 || key == &queue_state.previous || key == &queue_state.current
    });
    if let Some((_, _, count)) = q
        .fir
        .active
        .iter_mut()
        .find(|(key, hz, _)| key == id && *hz == rate)
    {
        *count += 1;
    } else {
        q.fir.active.push((id.into(), rate, 1));
    }
    q.fir.changed.notify_all();
    Some((
        prior,
        Render {
            queue: queue.clone(),
            key: id.into(),
            rate,
            epoch: q.fir.epoch,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    const RATE: u32 = 96000;
    const LIMIT: Duration = Duration::from_secs(2);

    fn pair() -> (Arc<Mutex<Queue>>, Render) {
        let queue = Arc::new(Mutex::new(Queue::default()));
        queue.lock().unwrap().select("a", false);
        let (_, first) = begin(&queue, "a", RATE, false, LIMIT).unwrap();
        queue.lock().unwrap().select("b", true);
        (queue, first)
    }

    fn waiting(
        queue: &Arc<Mutex<Queue>>,
    ) -> thread::JoinHandle<Option<(Option<Arc<Vec<u8>>>, Render)>> {
        let copy = queue.clone();
        let handle = thread::spawn(move || begin(&copy, "b", RATE, false, LIMIT));
        let start = Instant::now();
        while queue.lock().unwrap().fir.waiting.is_none() {
            assert!(start.elapsed() < LIMIT);
            thread::yield_now();
        }
        handle
    }

    #[test]
    fn publish_without_waiting_for_http_drain() {
        let (queue, first) = pair();
        let handle = waiting(&queue);
        assert!(begin(&queue, "b", RATE, false, Duration::ZERO).is_none());
        first.publish(vec![13]);
        let (prior, second) = handle.join().unwrap().unwrap();
        assert_eq!(prior.unwrap()[0], 13);
        second.publish(vec![42]);
        queue.lock().unwrap().select("c", true);
        assert_eq!(
            begin(&queue, "c", RATE, false, LIMIT).unwrap().0.unwrap()[0],
            42
        );
    }

    #[test]
    fn timeout_then_retry_and_seek() {
        let (queue, first) = pair();
        assert!(begin(&queue, "b", RATE, false, Duration::ZERO).is_none());
        assert_eq!(queue.lock().unwrap().seek_source().0, "a");
        first.publish(vec![19]);
        assert_eq!(
            begin(&queue, "b", RATE, true, LIMIT).unwrap().0.unwrap()[0],
            19
        );
        assert_eq!(queue.lock().unwrap().seek_source().0, "a");
        assert_eq!(
            begin(&queue, "b", RATE, false, LIMIT).unwrap().0.unwrap()[0],
            19
        );
    }

    #[test]
    fn stop_and_reselection_reject_late_history() {
        for stop in [false, true] {
            let (queue, first) = pair();
            let handle = waiting(&queue);
            if stop {
                queue.lock().unwrap().stop_prefetch();
            } else {
                queue.lock().unwrap().select("a", false);
            }
            assert!(handle.join().unwrap().is_none());
            queue.lock().unwrap().select("b", true);
            first.publish(vec![4]);
            assert!(queue.lock().unwrap().prior("b", RATE).is_none());
        }
    }

    #[test]
    fn next_replacement_preserves_current_worker() {
        let (queue, first) = pair();
        let handle = waiting(&queue);
        queue.lock().unwrap().select("c", true);
        assert!(handle.join().unwrap().is_none());
        first.publish(vec![7]);
        assert_eq!(
            begin(&queue, "c", RATE, false, LIMIT).unwrap().0.unwrap()[0],
            7
        );
    }

    #[test]
    fn alternating_short_tracks_need_fresh_history() {
        let (queue, first) = pair();
        first.publish(vec![1]);
        drop(first);
        let (_, second) = begin(&queue, "b", RATE, false, LIMIT).unwrap();
        second.publish(vec![2]);
        drop(second);
        queue.lock().unwrap().select("a", true);
        let (previous, third) = begin(&queue, "a", RATE, false, LIMIT).unwrap();
        assert_eq!(previous.unwrap()[0], 2);
        queue.lock().unwrap().select("b", true);
        assert!(begin(&queue, "b", RATE, false, Duration::ZERO).is_none());
        third.publish(vec![3]);
        assert_eq!(
            begin(&queue, "b", RATE, false, LIMIT).unwrap().0.unwrap()[0],
            3
        );
    }

    #[test]
    fn abort_and_duplicate_readers() {
        let (queue, first) = pair();
        let (_, other) = begin(&queue, "a", RATE, true, LIMIT).unwrap();
        let handle = waiting(&queue);
        drop(first);
        drop(other);
        assert!(handle.join().unwrap().is_none());
        assert!(begin(&queue, "b", RATE, false, LIMIT).is_none());
        assert!(begin(&queue, "b", 44100, false, Duration::ZERO)
            .unwrap()
            .0
            .is_none());
    }
}

#[cfg(test)]
mod confirmed_tests {
    use super::*;
    const RATE: u32 = 44100;
    fn open(q: &Arc<Mutex<Queue>>, id: &str) -> (Option<u8>, Render) {
        let (history, r) = begin(q, id, RATE, false, Duration::ZERO).unwrap();
        (history.map(|v| v[0]), r)
    }
    fn active() -> Arc<Mutex<Queue>> {
        let queue = Arc::new(Mutex::new(Queue::default()));
        let mut q = queue.lock().unwrap();
        q.confirmed = true;
        q.select("a", false);
        q.select("b", true);
        drop(q);
        queue
    }
    #[test]
    fn require_registered_predecessor_and_fresh_observation() {
        let q = active();
        assert!(begin(&q, "b", RATE, false, Duration::ZERO).is_none());
        open(&q, "a").1.publish(vec![1]);
        let (prev, b) = open(&q, "b");
        assert_eq!(prev, Some(1));
        assert!(!q.lock().unwrap().observe("other"));
        assert_eq!(q.lock().unwrap().seek_source().0, "a");
        q.lock().unwrap().select("c", true);
        b.publish(vec![2]);
        assert!(!q.lock().unwrap().accepts("b"));
        assert_eq!(open(&q, "c").0, Some(1));
    }
    #[test]
    fn confirmed_successor_and_parent_survive_replacements() {
        let q = active();
        open(&q, "a").1.publish(vec![1]);
        open(&q, "b").1.publish(vec![2]);
        assert!(q.lock().unwrap().observe("b"));
        for id in ["c", "d", "e", "f", "g"] {
            q.lock().unwrap().select(id, true);
            let (prev, r) = open(&q, id);
            assert_eq!(prev, Some(2));
            r.publish(vec![3]);
        }
        assert_eq!(open(&q, "b").0, Some(1));
        assert_eq!(q.lock().unwrap().seek_source().0, "b");
        q.lock().unwrap().stop_prefetch();
        assert_eq!(open(&q, "b").0, None);
    }
}
