//! Server push (DESIGN-SERVER-CALLS.md §5.3, §6.3): typed channels, the per-handler
//! `Outbox`, and the `Hub` that sequences events and fans them out.
//!
//! The hub never sees a socket. Events are sequenced (`publish_all`) by the router while
//! it still holds the state write lock, and written to sockets by subscriber threads
//! (`sse::run`) under no lock at all. Lock order: state lock → hub lock → one
//! subscriber's queue lock. Nothing in this module does IO, and no queue lock is ever
//! held while the hub lock is taken.

use std::collections::VecDeque;
use std::marker::PhantomData;
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use cascabel_concurrency::{
    acquire_hub, acquire_hub_root, acquire_queue, acquire_queue_root, enter_root, exit_root, release_hub,
    release_queue, Level1, Level2,
};

use crate::proc::{ChanSig, Codec, Name, ProcError};

/// The most events one handler run may queue.
pub const MAX_PENDING: usize = 64;

/// A typed channel. The event is a flat record of `codec`'s shape.
pub struct Channel<T> {
    sig: ChanSig,
    codec: Codec<T>,
    marker: PhantomData<fn() -> T>,
}

impl<T> Channel<T> {
    /// Panics unless `name` is a `Name`.
    pub fn new(name: &'static str, event: Codec<T>) -> Channel<T> {
        let name = match Name::new(name.as_bytes()) {
            Some(name) => name,
            None => panic!("bad channel name {:?}", name),
        };
        Channel { sig: ChanSig::new(name, event.shape().clone()), codec: event, marker: PhantomData }
    }

    pub fn sig(&self) -> &ChanSig {
        &self.sig
    }

    pub fn codec(&self) -> &Codec<T> {
        &self.codec
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PushConfig {
    pub replay_events: usize,
    pub replay_bytes: usize,
    pub queue_events: usize,
    pub max_subscribers: usize,
    pub heartbeat_ms: u64,
    pub write_timeout_ms: u64,
    pub max_event_bytes: usize,
    /// WebSocket streams: a client that sends nothing (not even a pong to the ping that
    /// goes with every heartbeat) for this long is closed with 1001.
    pub ws_idle_ms: u64,
}

/// 256, 262144, 64, 256, 15000, 5000, 4096, 45000.
pub fn default_push_config() -> PushConfig {
    PushConfig {
        replay_events: 256,
        replay_bytes: 262144,
        queue_events: 64,
        max_subscribers: 256,
        heartbeat_ms: 15000,
        write_timeout_ms: 5000,
        max_event_bytes: 4096,
        ws_idle_ms: 45000,
    }
}

/// `EPOCH.SEQ`: the hub's creation time in milliseconds and a global sequence number.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Cursor {
    pub epoch: u64,
    pub seq: u64,
}

impl Cursor {
    /// `EPOCH.SEQ`, both decimal `u64`; anything else is `None`.
    /// Delegated to proved `cascabel_concurrency::parse_cursor`.
    pub fn parse(text: &str) -> Option<Cursor> {
        let trimmed = cascabel_concurrency::trim_ascii(text.as_bytes());
        cascabel_concurrency::parse_cursor(trimmed).map(|c| Cursor { epoch: c.epoch, seq: c.seq })
    }

    pub fn text(&self) -> String {
        let bytes = cascabel_concurrency::format_cursor(cascabel_concurrency::Cursor {
            epoch: self.epoch,
            seq: self.seq,
        });
        match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(_) => format!("{}.{}", self.epoch, self.seq),
        }
    }
}

/// Payload encoding chosen by an event stream subscriber.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum EventFormat {
    Json,
    Hex,
}

/// What a subscriber reads next.
pub enum Delivery {
    /// A formatted channel-event frame (shared, formatted once).
    Frame(Arc<Vec<u8>>),
    /// Events were missed: write a `resync` frame with this id.
    Resync(Cursor),
    /// Nothing arrived within the timeout: write a heartbeat with this id. Every event up
    /// to it on the subscribed channels has been delivered.
    Idle(Cursor),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HubStats {
    pub subscribers: usize,
    pub head: u64,
    pub published: u64,
    pub lagged: u64,
    pub resyncs: u64,
}

struct QueueState {
    items: VecDeque<Delivery>,
    /// Every event with a sequence number up to `safe` has been offered to this queue.
    safe: u64,
}

struct Queue {
    state: Mutex<QueueState>,
    ready: Condvar,
}

struct Subscriber {
    id: u64,
    channels: Vec<usize>,
    fmt: EventFormat,
    queue: Arc<Queue>,
    /// The listener's account, for channels partitioned by tenant (`Audience::Tenant`).
    account: Option<u64>,
}

struct RingEntry {
    seq: u64,
    channel: usize,
    frame_json: Arc<Vec<u8>>,
    frame_hex: Arc<Vec<u8>>,
    account: Option<u64>,
}

impl RingEntry {
    fn frame_for(&self, fmt: EventFormat) -> &Arc<Vec<u8>> {
        match fmt {
            EventFormat::Json => &self.frame_json,
            EventFormat::Hex => &self.frame_hex,
        }
    }
}

/// Whether an event on `channel` for `account` reaches a listener of `listener`: on a
/// partitioned channel only a listener of the same account hears it; elsewhere everyone.
fn reaches(partitioned: &[bool], channel: usize, account: Option<u64>, listener: Option<u64>) -> bool {
    match partitioned.get(channel) {
        Some(true) => account.is_some() && account == listener,
        _ => true,
    }
}

struct HubState {
    head: u64,
    ring: VecDeque<RingEntry>,
    ring_bytes: usize,
    subscribers: Vec<Subscriber>,
    next_id: u64,
    published: u64,
    lagged: u64,
    resyncs: u64,
}

struct Shared {
    state: Mutex<HubState>,
    channels: Vec<ChanSig>,
    partitioned: Vec<bool>,
    config: PushConfig,
    epoch: u64,
    /// Optional reactor `eventfd` descriptor (`-1` when no reactor is attached).
    wake_fd: AtomicI32,
}

impl Shared {
    fn notify_reactor(&self) {
        let fd = self.wake_fd.load(Ordering::SeqCst);
        if fd >= 0 {
            let one = 1u64.to_le_bytes();
            let _ = std::os::linux::write(fd as u32, &one);
        }
    }

    fn remove(&self, id: u64) {
        let l0 = enter_root();
        let l2 = acquire_hub_root(&l0);
        if let Ok(mut state) = self.state.lock() {
            let mut i = 0;
            while i < state.subscribers.len() {
                if state.subscribers[i].id == id {
                    state.subscribers.remove(i);
                    break;
                }
                i += 1;
            }
        }
        release_hub(l2);
        exit_root(l0);
    }
}

/// The event hub of one router.
pub struct Hub {
    shared: Arc<Shared>,
}

/// Offers one delivery to a queue whose lock the caller does not hold, while holding `Level2`
/// (hub lock), acquiring `Queue::state` at `Level3`. A full queue is cleared and gets a
/// `Resync` instead (the subscriber lagged). Returns whether it lagged.
fn offer_under(l2: &Level2, queue: &Queue, delivery: Delivery, limit: usize, cursor: Cursor) -> bool {
    let l3 = acquire_queue(l2);
    let lagged = match queue.state.lock() {
        Ok(mut state) => {
            let mut lagged = false;
            if state.items.len() >= limit {
                state.items.clear();
                state.items.push_back(Delivery::Resync(cursor));
                lagged = true;
            } else {
                state.items.push_back(delivery);
            }
            lagged
        }
        Err(_) => {
            release_queue(l3);
            return false;
        }
    };
    release_queue(l3);
    queue.ready.notify_all();
    lagged
}

impl Hub {
    pub fn new(channels: Vec<ChanSig>, config: PushConfig, epoch: u64) -> Hub {
        let partitioned = vec![false; channels.len()];
        Hub::partitioned(channels, partitioned, config, epoch)
    }

    /// A hub some of whose channels are partitioned by account: their events must be
    /// published with `Outbox::publish_to` and reach only listeners of that account.
    pub fn partitioned(channels: Vec<ChanSig>, partitioned: Vec<bool>, config: PushConfig, epoch: u64) -> Hub {
        let state = HubState {
            head: 0,
            ring: VecDeque::new(),
            ring_bytes: 0,
            subscribers: Vec::new(),
            next_id: 1,
            published: 0,
            lagged: 0,
            resyncs: 0,
        };
        Hub {
            shared: Arc::new(Shared {
                state: Mutex::new(state),
                channels,
                partitioned,
                config,
                epoch,
                wake_fd: AtomicI32::new(-1),
            }),
        }
    }

    /// Registers the epoll reactor's `eventfd` so `publish_all` wakes it immediately.
    pub(crate) fn set_wake_fd(&self, fd: RawFd) {
        self.shared.wake_fd.store(fd, Ordering::SeqCst);
    }

    /// Unregisters the reactor's `eventfd`.
    pub(crate) fn clear_wake_fd(&self) {
        self.shared.wake_fd.store(-1, Ordering::SeqCst);
    }

    pub fn epoch(&self) -> u64 {
        self.shared.epoch
    }

    pub fn config(&self) -> PushConfig {
        self.shared.config
    }

    /// The registered channels, in registration order (an event's channel is an index).
    pub fn channels(&self) -> &[ChanSig] {
        self.shared.channels.as_slice()
    }

    /// The index of a registered channel with this name and hash.
    pub fn channel_index(&self, sig: &ChanSig) -> Option<usize> {
        let mut i = 0;
        while i < self.shared.channels.len() {
            let c = &self.shared.channels[i];
            if c.name().as_bytes() == sig.name().as_bytes() && c.hash() == sig.hash() {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    pub fn cursor(&self) -> Cursor {
        let l0 = enter_root();
        let l2 = acquire_hub_root(&l0);
        let c = self.cursor_locked(&l2);
        release_hub(l2);
        exit_root(l0);
        c
    }

    pub(crate) fn cursor_under(&self, l1: &Level1) -> Cursor {
        let l2 = acquire_hub(l1);
        let c = self.cursor_locked(&l2);
        release_hub(l2);
        c
    }

    fn cursor_locked(&self, _l2: &Level2) -> Cursor {
        let head = match self.shared.state.lock() {
            Ok(state) => state.head,
            Err(_) => 0,
        };
        Cursor { epoch: self.shared.epoch, seq: head }
    }

    /// Assigns consecutive sequence numbers, formats each frame once, appends it to the
    /// ring, and offers it to every subscriber of its channel (clear-and-mark-lagged on a
    /// full queue). `pending` holds (channel index, `record_json` bytes, hex blob bytes).
    /// Never blocks on IO.
    pub fn publish_all(&self, pending: Vec<(usize, Vec<u8>, Vec<u8>)>) {
        self.publish_tagged(pending.into_iter().map(|(c, j, h)| (c, None, j, h)).collect());
    }

    /// `publish_all` with each event's account (for partitioned channels), acquiring `Level2`
    /// from `Level0`.
    pub(crate) fn publish_tagged(&self, pending: Vec<(usize, Option<u64>, Vec<u8>, Vec<u8>)>) {
        if pending.len() == 0 {
            return;
        }
        let l0 = enter_root();
        let l2 = acquire_hub_root(&l0);
        let offered = self.publish_tagged_locked(&l2, pending);
        release_hub(l2);
        exit_root(l0);
        if offered {
            self.shared.notify_reactor();
        }
    }

    /// `publish_tagged` while already holding `Level1` (`RwLock<S>`).
    pub(crate) fn publish_tagged_under(&self, l1: &Level1, pending: Vec<(usize, Option<u64>, Vec<u8>, Vec<u8>)>) {
        if pending.len() == 0 {
            return;
        }
        let l2 = acquire_hub(l1);
        let offered = self.publish_tagged_locked(&l2, pending);
        release_hub(l2);
        if offered {
            self.shared.notify_reactor();
        }
    }

    fn publish_tagged_locked(&self, l2: &Level2, pending: Vec<(usize, Option<u64>, Vec<u8>, Vec<u8>)>) -> bool {
        let config = self.shared.config;
        let epoch = self.shared.epoch;
        let mut offered = false;
        let mut state = match self.shared.state.lock() {
            Ok(guard) => guard,
            Err(_) => return false,
        };
        for (channel, account, data_json, data_hex) in pending.into_iter() {
            let name = match self.shared.channels.get(channel) {
                Some(sig) => {
                    let mut event = String::from("c-");
                    event.push_str(&String::from_utf8_lossy(sig.name().as_bytes()));
                    event
                }
                None => continue,
            };
            state.head += 1;
            state.published += 1;
            let seq = state.head;
            let cursor = Cursor { epoch, seq };
            let frame_json = Arc::new(crate::sse::frame(cursor, &name, &data_json));
            let frame_hex = Arc::new(crate::sse::frame(cursor, &name, &data_hex));
            state.ring_bytes += frame_json.len() + frame_hex.len();
            state.ring.push_back(RingEntry {
                seq,
                channel,
                frame_json: frame_json.clone(),
                frame_hex: frame_hex.clone(),
                account,
            });
            while state.ring.len() > config.replay_events || (state.ring_bytes > config.replay_bytes && state.ring.len() > 0) {
                match state.ring.pop_front() {
                    Some(old) => state.ring_bytes -= old.frame_json.len() + old.frame_hex.len(),
                    None => break,
                }
            }
            let mut lagged = 0;
            for sub in state.subscribers.iter() {
                if sub.channels.contains(&channel) && reaches(&self.shared.partitioned, channel, account, sub.account) {
                    let frame = match sub.fmt {
                        EventFormat::Json => frame_json.clone(),
                        EventFormat::Hex => frame_hex.clone(),
                    };
                    if offer_under(l2, &sub.queue, Delivery::Frame(frame), config.queue_events, cursor) {
                        lagged += 1;
                    }
                    offered = true;
                }
            }
            state.lagged += lagged;
        }
        // Every subscriber has now been offered everything up to `head`: its heartbeat
        // may carry that cursor once its queue is empty.
        let head = state.head;
        for sub in state.subscribers.iter() {
            let l3 = acquire_queue(l2);
            if let Ok(mut q) = sub.queue.state.lock() {
                q.safe = head;
            }
            release_queue(l3);
        }
        offered
    }

    /// Subscribes to `channels` (indices) in `EventFormat::Json`.
    pub fn subscribe(&self, channels: &[usize], since: Option<Cursor>) -> Option<Subscription> {
        self.subscribe_with_as(channels, since, EventFormat::Json, None)
    }

    /// Subscribes to `channels` (indices) in the given `EventFormat`.
    pub fn subscribe_with(&self, channels: &[usize], since: Option<Cursor>, fmt: EventFormat) -> Option<Subscription> {
        self.subscribe_with_as(channels, since, fmt, None)
    }

    /// `subscribe` for a listener of `account`: on partitioned channels it hears (and is
    /// replayed) only its account's events; with `None`, none of theirs.
    pub fn subscribe_as(&self, channels: &[usize], since: Option<Cursor>, account: Option<u64>) -> Option<Subscription> {
        self.subscribe_with_as(channels, since, EventFormat::Json, account)
    }

    /// Subscribes to `channels` (indices) in the given `EventFormat`, for a listener of `account`.
    /// `None`: `max_subscribers` reached. Replay (§5.3), atomically under the hub lock: no cursor,
    /// another epoch, a cursor ahead of the head, a gap older than the ring, or more
    /// missed frames than the queue holds → the first delivery is `Resync`; otherwise the
    /// retained events after the cursor on these channels are queued in order.
    pub fn subscribe_with_as(
        &self,
        channels: &[usize],
        since: Option<Cursor>,
        fmt: EventFormat,
        account: Option<u64>,
    ) -> Option<Subscription> {
        let l0 = enter_root();
        let l2 = acquire_hub_root(&l0);
        let sub = self.subscribe_locked(&l2, channels, since, fmt, account);
        release_hub(l2);
        exit_root(l0);
        sub
    }

    pub(crate) fn subscribe_with_as_under(
        &self,
        l1: &Level1,
        channels: &[usize],
        since: Option<Cursor>,
        fmt: EventFormat,
        account: Option<u64>,
    ) -> Option<Subscription> {
        let l2 = acquire_hub(l1);
        let sub = self.subscribe_locked(&l2, channels, since, fmt, account);
        release_hub(l2);
        sub
    }

    fn subscribe_locked(
        &self,
        _l2: &Level2,
        channels: &[usize],
        since: Option<Cursor>,
        fmt: EventFormat,
        account: Option<u64>,
    ) -> Option<Subscription> {
        let config = self.shared.config;
        let epoch = self.shared.epoch;
        let mut state = match self.shared.state.lock() {
            Ok(guard) => guard,
            Err(_) => return None,
        };
        if state.subscribers.len() >= config.max_subscribers {
            return None;
        }
        let head = state.head;
        let mut items: VecDeque<Delivery> = VecDeque::new();
        let mut resync = false;
        match since {
            None => resync = true,
            Some(c) => {
                if c.epoch != epoch || c.seq > head {
                    resync = true;
                } else if c.seq < head {
                    let oldest = match state.ring.front() {
                        Some(entry) => entry.seq,
                        None => head + 1,
                    };
                    if c.seq + 1 < oldest {
                        resync = true;
                    } else {
                        for entry in state.ring.iter() {
                            if entry.seq > c.seq
                                && channels.contains(&entry.channel)
                                && reaches(&self.shared.partitioned, entry.channel, entry.account, account)
                            {
                                items.push_back(Delivery::Frame(entry.frame_for(fmt).clone()));
                            }
                        }
                        if items.len() > config.queue_events {
                            resync = true;
                        }
                    }
                }
            }
        }
        if resync {
            items.clear();
            items.push_back(Delivery::Resync(Cursor { epoch, seq: head }));
            state.resyncs += 1;
        }
        let id = state.next_id;
        state.next_id += 1;
        let queue = Arc::new(Queue { state: Mutex::new(QueueState { items, safe: head }), ready: Condvar::new() });
        let mut wanted = Vec::new();
        for &c in channels.iter() {
            if !wanted.contains(&c) {
                wanted.push(c);
            }
        }
        state.subscribers.push(Subscriber { id, channels: wanted, fmt, queue: queue.clone(), account });
        Some(Subscription { id, queue, hub: self.shared.clone() })
    }

    pub fn stats(&self) -> HubStats {
        let l0 = enter_root();
        let l2 = acquire_hub_root(&l0);
        let stats = match self.shared.state.lock() {
            Ok(state) => HubStats {
                subscribers: state.subscribers.len(),
                head: state.head,
                published: state.published,
                lagged: state.lagged,
                resyncs: state.resyncs,
            },
            Err(_) => HubStats { subscribers: 0, head: 0, published: 0, lagged: 0, resyncs: 0 },
        };
        release_hub(l2);
        exit_root(l0);
        stats
    }

    /// Removes a subscriber by id (also done by dropping its `Subscription`).
    pub fn unsubscribe(&self, id: u64) {
        self.shared.remove(id);
    }
}

/// One listener. Dropping it unsubscribes.
pub struct Subscription {
    id: u64,
    queue: Arc<Queue>,
    hub: Arc<Shared>,
}

impl Subscription {
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Blocks until a delivery is queued or `timeout_ms` passes (`Idle`).
    pub fn next(&self, timeout_ms: u64) -> Delivery {
        let epoch = self.hub.epoch;
        let l0 = enter_root();
        let l3 = acquire_queue_root(&l0);
        let mut state = match self.queue.state.lock() {
            Ok(guard) => guard,
            Err(_) => {
                release_queue(l3);
                exit_root(l0);
                return Delivery::Idle(Cursor { epoch, seq: 0 });
            }
        };
        let start = std::time::Instant::now();
        let total = Duration::from_millis(timeout_ms);
        loop {
            if let Some(item) = state.items.pop_front() {
                drop(state);
                release_queue(l3);
                exit_root(l0);
                return item;
            }
            let elapsed = start.elapsed();
            if elapsed >= total {
                let safe = state.safe;
                drop(state);
                release_queue(l3);
                exit_root(l0);
                return Delivery::Idle(Cursor { epoch, seq: safe });
            }
            state = match self.queue.ready.wait_timeout(state, total - elapsed) {
                Ok((guard, _)) => guard,
                Err(_) => {
                    release_queue(l3);
                    exit_root(l0);
                    return Delivery::Idle(Cursor { epoch, seq: 0 });
                }
            };
        }
    }

    /// Never blocks: the seam for a reactor.
    pub fn try_next(&self) -> Option<Delivery> {
        let l0 = enter_root();
        let l3 = acquire_queue_root(&l0);
        let item = match self.queue.state.lock() {
            Ok(mut state) => state.items.pop_front(),
            Err(_) => None,
        };
        release_queue(l3);
        exit_root(l0);
        item
    }

    /// Never blocks: drains the next queued delivery if any, or returns `Idle(safe)` when
    /// `idle_due` is true and the queue is empty.
    pub(crate) fn poll_or_idle(&self, idle_due: bool) -> Option<Delivery> {
        let epoch = self.hub.epoch;
        let l0 = enter_root();
        let l3 = acquire_queue_root(&l0);
        let item = match self.queue.state.lock() {
            Ok(mut state) => match state.items.pop_front() {
                Some(delivery) => Some(delivery),
                None if idle_due => Some(Delivery::Idle(Cursor { epoch, seq: state.safe })),
                None => None,
            },
            Err(_) => None,
        };
        release_queue(l3);
        exit_root(l0);
        item
    }

    /// The number of queued deliveries (for tests).
    pub fn queued(&self) -> usize {
        let l0 = enter_root();
        let l3 = acquire_queue_root(&l0);
        let len = match self.queue.state.lock() {
            Ok(state) => state.items.len(),
            Err(_) => 0,
        };
        release_queue(l3);
        exit_root(l0);
        len
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.hub.remove(self.id);
    }
}

/// Pending events of one handler run. Only the router creates and flushes one.
pub struct Outbox {
    hub: Arc<Hub>,
    pending: Vec<(usize, Option<u64>, Vec<u8>, Vec<u8>)>,
}

impl Outbox {
    pub(crate) fn new(hub: Arc<Hub>) -> Outbox {
        Outbox { hub, pending: Vec::new() }
    }

    /// Encodes and checks the event now. `Internal` if the channel is not registered on
    /// this router (name + hash), the value does not conform to its shape, its JSON or hex
    /// exceeds `max_event_bytes`, or more than `MAX_PENDING` are pending.
    pub fn publish<T>(&mut self, chan: &Channel<T>, value: &T) -> Result<(), ProcError> {
        self.push(chan, None, value)
    }

    /// Publishes an event for one account's listeners on a channel partitioned by tenant
    /// (`Audience::Tenant`). The `Tenant` comes only from an `Allowed`, so the account was
    /// decided, not typed. `publish` on such a channel is refused (`Internal`).
    pub fn publish_to<T>(&mut self, chan: &Channel<T>, tenant: &cascabel_authz::Tenant, value: &T) -> Result<(), ProcError> {
        self.push(chan, Some(tenant.account()), value)
    }

    fn push<T>(&mut self, chan: &Channel<T>, account: Option<u64>, value: &T) -> Result<(), ProcError> {
        let index = match self.hub.channel_index(chan.sig()) {
            Some(index) => index,
            None => return Err(ProcError::Internal("publish on an unregistered channel".to_string())),
        };
        let partitioned = self.hub.shared.partitioned.get(index).copied().unwrap_or(false);
        if partitioned && account.is_none() {
            return Err(ProcError::Internal("publish on a channel partitioned by tenant: use publish_to".to_string()));
        }
        if self.pending.len() >= MAX_PENDING {
            return Err(ProcError::Internal("too many events in one handler".to_string()));
        }
        let record = match chan.codec.encode(value) {
            Ok(record) => record,
            Err(_) => return Err(ProcError::Internal("event does not conform to its channel's shape".to_string())),
        };
        let mut data_json = Vec::new();
        client_expr::wire::record_json(chan.codec.shape(), &record, &mut data_json);
        let blob = client_expr::wire::record_blob(chan.codec.shape(), &record);
        let mut data_hex = Vec::new();
        client_expr::wire::push_hex_bytes(&mut data_hex, &blob);
        let max = self.hub.config().max_event_bytes;
        if data_json.len() > max || data_hex.len() > max {
            return Err(ProcError::Internal("event larger than max_event_bytes".to_string()));
        }
        self.pending.push((index, account, data_json, data_hex));
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.pending.len()
    }

    /// Sequences and offers every pending event. The router calls this while it holds the
    /// state write lock, and only after the handler returned `Ok`.
    pub(crate) fn flush(self) {
        let Outbox { hub, pending } = self;
        hub.publish_tagged(pending);
    }

    /// `flush` while holding `Level1` (`RwLock<S>`).
    pub(crate) fn flush_under(self, l1: &Level1) {
        let Outbox { hub, pending } = self;
        hub.publish_tagged_under(l1, pending);
    }
}
