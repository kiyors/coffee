use super::*;

struct SharedChannel {
    queue: Mutex<VecDeque<ProgressEvent>>,
    notify: Condvar,
    capacity: usize,
}

/// Non-blocking sender half of the bounded coalescing event channel.
#[derive(Clone)]
pub struct EventSender {
    shared: Arc<SharedChannel>,
}

impl EventSender {
    /// Enqueue `event` without blocking the caller.
    ///
    /// [`ProgressEvent::TaskProgress`] events for the same task coalesce in
    /// place; start/finish events are never dropped.
    pub fn send(&self, event: ProgressEvent) -> EnqueueOutcome {
        let mut guard = self
            .shared
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let outcome = coalesce_into(&mut guard, event, self.shared.capacity);
        drop(guard);
        self.shared.notify.notify_one();
        outcome
    }

    /// Configured soft capacity for this channel.
    pub fn capacity(&self) -> usize {
        self.shared.capacity
    }
}

/// Receiver half of the bounded coalescing event channel.
pub struct EventReceiver {
    shared: Arc<SharedChannel>,
}

impl EventReceiver {
    /// Drain all currently queued events without blocking.
    pub fn drain(&self) -> Vec<ProgressEvent> {
        let mut guard = self
            .shared
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.drain(..).collect()
    }

    /// Wait up to `timeout` for at least one event, then drain all queued events.
    pub fn wait_and_drain(&self, timeout: Duration) -> Vec<ProgressEvent> {
        let guard = self
            .shared
            .queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (mut guard, _) = self
            .shared
            .notify
            .wait_timeout_while(guard, timeout, |q| q.is_empty())
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.drain(..).collect()
    }
}

/// Create a bounded coalescing event channel with [`EVENT_CHANNEL_CAPACITY`] (64).
pub fn event_channel() -> (EventSender, EventReceiver) {
    event_channel_with_capacity(EVENT_CHANNEL_CAPACITY)
}

/// Create a bounded coalescing event channel with an explicit capacity.
pub fn event_channel_with_capacity(capacity: usize) -> (EventSender, EventReceiver) {
    let shared = Arc::new(SharedChannel {
        queue: Mutex::new(VecDeque::with_capacity(capacity)),
        notify: Condvar::new(),
        capacity,
    });
    (
        EventSender {
            shared: Arc::clone(&shared),
        },
        EventReceiver { shared },
    )
}
