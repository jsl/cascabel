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
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use cascabel_concurrency::{
    acquire_hub, acquire_hub_root, acquire_queue, acquire_queue_root, enter_root, exit_root, release_hub,
    release_queue, Level1, Level2,
};

use crate::access::{RevokedSessions, SessionId};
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
    /// WebSocket streams and duplex sessions: a client that sends nothing (not even a pong)
    /// for this long is closed with 1001. It is pinged first: when the server has sent
    /// nothing for `heartbeat_ms`, and when the client has not been heard for `heartbeat_ms`,
    /// however much it was sent. So keep this well above `heartbeat_ms`.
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

/// Whose streams an `EndStreams` names: a verified listener, identified by the account and
/// the principal together. A principal number is never matched across accounts, so the
/// framework assumes nothing about principals being unique outside their account.
///
/// The fields are private. A `StreamSubject` comes only from a verified `Subject` (a live
/// session) or from a `Tenant` (an account decided by policy, as for `Outbox::publish_to`)
/// with the application's own principal number in it. Streams opened without a verified
/// session have no subject and are never matched.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct StreamSubject {
    account: u64,
    principal: u64,
}

impl StreamSubject {
    /// The listener of a verified session (e.g. `cx.subject()` in a handler).
    pub fn of(subject: &cascabel_authz::Subject) -> StreamSubject {
        StreamSubject { account: subject.account(), principal: subject.principal() }
    }

    /// `principal` of the account of `tenant`. The account comes from a policy decision
    /// (`Allowed::tenant`); the principal is the application's own user number in it, the
    /// one it passed to `Cx::start_session`.
    pub fn member(tenant: &cascabel_authz::Tenant, principal: u64) -> StreamSubject {
        StreamSubject { account: tenant.account(), principal }
    }

    pub fn account(&self) -> u64 {
        self.account
    }

    pub fn principal(&self) -> u64 {
        self.principal
    }
}

#[derive(Clone, Debug)]
enum EndTarget {
    /// Account-scoped membership removal: `(account, principal)`.
    Subject(StreamSubject),
    /// Single opaque session across all accounts.
    Session(SessionId),
    /// Explicit set of live sessions revoked by `Access`.
    Sessions(Vec<SessionId>),
}

/// Which open streams `Outbox::end_streams` ends:
/// - `EndStreams::of(StreamSubject::member(..))`: account-scoped membership removal
///   (terminates only `(account, principal)` streams; preserves other accounts).
/// - `EndStreams::of_session(session_id)`: session-wide logout (terminates every open
///   stream created by that exact opaque `SessionId` across all accounts; preserves other
///   independent sessions of the same principal and unrelated principals).
/// - `EndStreams::of_revoked(&revoked)`: explicit principal-wide epoch revocation
///   (terminates only streams whose `SessionId` was actually revoked by `Access` across
///   all accounts; preserves newer-epoch sessions and unrelated principals).
///
/// There is intentionally no wildcard `of_principal(u64)` constructor.
/// The framework does not decide who must stop listening; the application does, in the
/// write that changes membership, logs out, or revokes sessions.
pub struct EndStreams {
    target: EndTarget,
    channel: Option<ChanSig>,
}

impl EndStreams {
    /// Every open stream of `subject` (account-scoped `(account, principal)`).
    pub fn of(subject: StreamSubject) -> EndStreams {
        EndStreams { target: EndTarget::Subject(subject), channel: None }
    }

    /// Every open stream created by the exact opaque `session` across all accounts.
    pub fn of_session(session: SessionId) -> EndStreams {
        EndStreams { target: EndTarget::Session(session), channel: None }
    }

    /// Every open stream whose `SessionId` appears in the typed revocation receipt
    /// returned by `Cx::revoke_sessions_of_receipt` / `Access::revoke_principal_sessions`.
    pub fn of_revoked(revoked: &RevokedSessions) -> EndStreams {
        EndStreams { target: EndTarget::Sessions(revoked.ids().to_vec()), channel: None }
    }

    /// Only matching streams that listen on `chan`. A stream is ended whole: one that
    /// listens on `chan` and other channels ends on all of them.
    pub fn on<T>(self, chan: &Channel<T>) -> EndStreams {
        EndStreams { target: self.target, channel: Some(chan.sig().clone()) }
    }

    /// The `(account, principal)` subject when constructed with `EndStreams::of`.
    pub fn subject(&self) -> Option<StreamSubject> {
        match &self.target {
            EndTarget::Subject(subject) => Some(*subject),
            EndTarget::Session(_) | EndTarget::Sessions(_) => None,
        }
    }
}

struct QueueState {
    items: VecDeque<Delivery>,
    /// Every event with a sequence number up to `safe` has been offered to this queue.
    safe: u64,
    /// The hub no longer offers anything to this queue (unsubscribed or ended by a write).
    /// Once `items` is empty the stream is finished and its transport closes it.
    ended: bool,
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
    /// The verified listener, recorded at the handshake. `None`: never matched by `EndStreams::of`.
    subject: Option<StreamSubject>,
    /// The verified opaque session id, recorded at the handshake. `None`: never matched by
    /// `EndStreams::of_session` or `EndStreams::of_revoked`.
    session: Option<SessionId>,
}

impl Subscriber {
    fn matches(&self, target: &EndTarget, channel: Option<usize>) -> bool {
        let hit = match target {
            EndTarget::Subject(subject) => self.subject == Some(*subject),
            EndTarget::Session(session) => self.session == Some(*session),
            EndTarget::Sessions(sessions) => match self.session {
                Some(session) => sessions.contains(&session),
                None => false,
            },
        };
        hit && match channel {
            Some(c) => self.channels.contains(&c),
            None => true,
        }
    }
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
    /// Streams ended by `Hub::unsubscribe` or `Outbox::end_streams` (not by `Drop`).
    ended: u64,
}

struct Shared {
    state: Mutex<HubState>,
    channels: Vec<ChanSig>,
    partitioned: Vec<bool>,
    private_channels: Vec<bool>,
    public_max_event_bytes: Option<usize>,
    private_max_event_bytes: Option<usize>,
    config: PushConfig,
    epoch: u64,
    /// The attached reactor's `eventfd`. A thread that wakes the reactor holds its own
    /// reference while it writes, so the number cannot pass to another file in between.
    wake: Mutex<Option<Arc<OwnedFd>>>,
}

impl Shared {
    fn notify_reactor(&self) {
        let wake = match self.wake.lock() {
            Ok(wake) => wake.clone(),
            Err(_) => None,
        };
        if let Some(fd) = wake {
            let one = 1u64.to_le_bytes();
            let _ = std::os::linux::write(fd.as_raw_fd() as u32, &one);
        }
    }

    /// Removes subscriber `id`. With `finish` (`Hub::unsubscribe`), its queue keeps what is
    /// already queued, gets a final `Idle` at its safe cursor (so the client can resume
    /// exactly), and is marked ended; the transport then closes the stream. `Drop` does not
    /// finish: the `Subscription` is gone.
    fn remove(&self, id: u64, finish: bool) {
        let l0 = enter_root();
        let l2 = acquire_hub_root(&l0);
        let mut finished = false;
        if let Ok(mut state) = self.state.lock() {
            let mut i = 0;
            while i < state.subscribers.len() {
                if state.subscribers[i].id == id {
                    let sub = state.subscribers.remove(i);
                    if finish {
                        end_queue_under(&l2, &sub.queue, None, self.epoch);
                        state.ended += 1;
                        finished = true;
                    }
                    break;
                }
                i += 1;
            }
        }
        release_hub(l2);
        exit_root(l0);
        if finished {
            self.notify_reactor();
        }
    }
}

/// Marks a removed subscriber's queue ended, holding `Level2`. With `resync`, the queue is
/// cleared and gets one final `Resync` at that cursor (`Outbox::end_streams`: nothing queued
/// before the write is delivered, the client refetches). Without, what is queued stays and
/// a final `Idle` at the queue's safe cursor follows it (`Hub::unsubscribe`).
fn end_queue_under(l2: &Level2, queue: &Queue, resync: Option<Cursor>, epoch: u64) {
    let l3 = acquire_queue(l2);
    if let Ok(mut state) = queue.state.lock() {
        if !state.ended {
            match resync {
                Some(cursor) => {
                    state.items.clear();
                    state.items.push_back(Delivery::Resync(cursor));
                }
                None => {
                    let safe = state.safe;
                    state.items.push_back(Delivery::Idle(Cursor { epoch, seq: safe }));
                }
            }
            state.ended = true;
        }
    }
    release_queue(l3);
    queue.ready.notify_all();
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
        let private_channels = vec![false; channels.len()];
        Hub::partitioned_with_limits(channels, partitioned, private_channels, None, None, config, epoch)
    }

    /// A hub with optional distinct outbound event payload limits for public
    /// (`public_channel`) and private (`channel_for`) channels. When either limit is
    /// `None`, `config.max_event_bytes` is used for that tier.
    pub(crate) fn partitioned_with_limits(
        channels: Vec<ChanSig>,
        partitioned: Vec<bool>,
        private_channels: Vec<bool>,
        public_max_event_bytes: Option<usize>,
        private_max_event_bytes: Option<usize>,
        config: PushConfig,
        epoch: u64,
    ) -> Hub {
        let state = HubState {
            head: 0,
            ring: VecDeque::new(),
            ring_bytes: 0,
            subscribers: Vec::new(),
            next_id: 1,
            published: 0,
            lagged: 0,
            resyncs: 0,
            ended: 0,
        };
        Hub {
            shared: Arc::new(Shared {
                state: Mutex::new(state),
                channels,
                partitioned,
                private_channels,
                public_max_event_bytes,
                private_max_event_bytes,
                config,
                epoch,
                wake: Mutex::new(None),
            }),
        }
    }

    /// Maximum outbound event payload bytes for `channel` (distinct for public vs private
    /// channels when configured via `event_frame_limits`, otherwise `config.max_event_bytes`).
    pub fn event_limit_for(&self, channel: usize) -> usize {
        let is_private = self.shared.private_channels.get(channel).copied().unwrap_or(false);
        let override_limit = if is_private {
            self.shared.private_max_event_bytes
        } else {
            self.shared.public_max_event_bytes
        };
        override_limit.unwrap_or(self.shared.config.max_event_bytes)
    }

    /// Registers the epoll reactor's `eventfd` so `publish_all` wakes it immediately.
    pub(crate) fn set_wake_fd(&self, fd: Arc<OwnedFd>) {
        if let Ok(mut wake) = self.shared.wake.lock() {
            *wake = Some(fd);
        }
    }

    /// Unregisters the reactor's `eventfd`.
    pub(crate) fn clear_wake_fd(&self) {
        if let Ok(mut wake) = self.shared.wake.lock() {
            *wake = None;
        }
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
        self.commit(pending, Vec::new());
    }

    /// `publish_tagged` while already holding `Level1` (`RwLock<S>`).
    pub(crate) fn publish_tagged_under(&self, l1: &Level1, pending: Vec<(usize, Option<u64>, Vec<u8>, Vec<u8>)>) {
        self.commit_under(l1, pending, Vec::new());
    }

    /// One write's events and stream ends, in one hub-lock section, acquiring `Level2` from
    /// `Level0`.
    fn commit(&self, pending: Vec<(usize, Option<u64>, Vec<u8>, Vec<u8>)>, ends: Vec<(EndTarget, Option<usize>)>) {
        if pending.len() == 0 && ends.len() == 0 {
            return;
        }
        let l0 = enter_root();
        let l2 = acquire_hub_root(&l0);
        let woke = self.publish_tagged_locked(&l2, pending, ends);
        release_hub(l2);
        exit_root(l0);
        if woke {
            self.shared.notify_reactor();
        }
    }

    /// `commit` while already holding `Level1` (`RwLock<S>`).
    fn commit_under(
        &self,
        l1: &Level1,
        pending: Vec<(usize, Option<u64>, Vec<u8>, Vec<u8>)>,
        ends: Vec<(EndTarget, Option<usize>)>,
    ) {
        if pending.len() == 0 && ends.len() == 0 {
            return;
        }
        let l2 = acquire_hub(l1);
        let woke = self.publish_tagged_locked(&l2, pending, ends);
        release_hub(l2);
        if woke {
            self.shared.notify_reactor();
        }
    }

    /// (1) Removes every subscriber matched by `ends` from the hub, which frees its slot
    /// under `max_subscribers` at once; (2) sequences and offers `pending` to the remaining
    /// subscribers; (3) clears each removed subscriber's queue, gives it one final
    /// `Resync` at the head after (2), and marks it ended. An ended stream receives none of
    /// this write's events. Returns whether any queue changed (wake the reactor).
    fn publish_tagged_locked(
        &self,
        l2: &Level2,
        pending: Vec<(usize, Option<u64>, Vec<u8>, Vec<u8>)>,
        ends: Vec<(EndTarget, Option<usize>)>,
    ) -> bool {
        let config = self.shared.config;
        let epoch = self.shared.epoch;
        let mut offered = false;
        let mut state = match self.shared.state.lock() {
            Ok(guard) => guard,
            Err(_) => return false,
        };
        let mut removed: Vec<Arc<Queue>> = Vec::new();
        if ends.len() > 0 {
            let mut i = 0;
            while i < state.subscribers.len() {
                let mut hit = false;
                for (target, channel) in ends.iter() {
                    if state.subscribers[i].matches(target, *channel) {
                        hit = true;
                        break;
                    }
                }
                if hit {
                    let sub = state.subscribers.remove(i);
                    removed.push(sub.queue);
                } else {
                    i += 1;
                }
            }
        }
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
        let ended = removed.len();
        for queue in removed.iter() {
            end_queue_under(l2, queue, Some(Cursor { epoch, seq: head }), epoch);
        }
        state.ended += ended as u64;
        offered || ended > 0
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
        let sub = self.subscribe_locked(&l2, channels, since, fmt, account, None, None);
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
        self.subscribe_session_under(l1, channels, since, fmt, account, None, None)
    }

    /// `subscribe_with_as_under` for a handshake that verified `subject` (the router, from
    /// `Cx::subject`). `Outbox::end_streams` can end the stream only if `subject` is `Some`.
    pub(crate) fn subscribe_subject_under(
        &self,
        l1: &Level1,
        channels: &[usize],
        since: Option<Cursor>,
        fmt: EventFormat,
        account: Option<u64>,
        subject: Option<StreamSubject>,
    ) -> Option<Subscription> {
        self.subscribe_session_under(l1, channels, since, fmt, account, subject, None)
    }

    /// `subscribe_subject_under` binding both the verified `(account, principal)` subject
    /// and the opaque monotonic `SessionId` from `Cx::session_id`.
    pub(crate) fn subscribe_session_under(
        &self,
        l1: &Level1,
        channels: &[usize],
        since: Option<Cursor>,
        fmt: EventFormat,
        account: Option<u64>,
        subject: Option<StreamSubject>,
        session: Option<SessionId>,
    ) -> Option<Subscription> {
        let l2 = acquire_hub(l1);
        let sub = self.subscribe_locked(&l2, channels, since, fmt, account, subject, session);
        release_hub(l2);
        sub
    }

    /// Subscribes for the listener of a verified session: like `subscribe_as` with
    /// `subject`'s account, and endable by `EndStreams::of(StreamSubject::of(subject))`.
    pub fn subscribe_for(
        &self,
        channels: &[usize],
        since: Option<Cursor>,
        fmt: EventFormat,
        subject: &cascabel_authz::Subject,
    ) -> Option<Subscription> {
        let l0 = enter_root();
        let l2 = acquire_hub_root(&l0);
        let sub = self.subscribe_locked(&l2, channels, since, fmt, Some(subject.account()), Some(StreamSubject::of(subject)), None);
        release_hub(l2);
        exit_root(l0);
        sub
    }

    /// Subscribes for a verified listener bound to an explicit opaque `SessionId`
    /// (endable by `EndStreams::of`, `EndStreams::of_session`, or `EndStreams::of_revoked`).
    pub fn subscribe_for_session(
        &self,
        channels: &[usize],
        since: Option<Cursor>,
        fmt: EventFormat,
        subject: &cascabel_authz::Subject,
        session: SessionId,
    ) -> Option<Subscription> {
        let l0 = enter_root();
        let l2 = acquire_hub_root(&l0);
        let sub = self.subscribe_locked(
            &l2,
            channels,
            since,
            fmt,
            Some(subject.account()),
            Some(StreamSubject::of(subject)),
            Some(session),
        );
        release_hub(l2);
        exit_root(l0);
        sub
    }

    fn subscribe_locked(
        &self,
        _l2: &Level2,
        channels: &[usize],
        since: Option<Cursor>,
        fmt: EventFormat,
        account: Option<u64>,
        subject: Option<StreamSubject>,
        session: Option<SessionId>,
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
        let queue = Arc::new(Queue { state: Mutex::new(QueueState { items, safe: head, ended: false }), ready: Condvar::new() });
        let mut wanted = Vec::new();
        for &c in channels.iter() {
            if !wanted.contains(&c) {
                wanted.push(c);
            }
        }
        state.subscribers.push(Subscriber { id, channels: wanted, fmt, queue: queue.clone(), account, subject, session });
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

    /// Removes a subscriber by id and ends its stream: it gets what was already queued and
    /// a final `Idle` at its safe cursor (a client resuming from it misses nothing), then
    /// `Subscription::is_finished` is true and the transport closes the stream. Dropping
    /// the `Subscription` also removes it.
    pub fn unsubscribe(&self, id: u64) {
        self.shared.remove(id, true);
    }

    /// Streams ended so far by `unsubscribe` or `Outbox::end_streams` (not by `Drop`).
    pub fn ended_streams(&self) -> u64 {
        let l0 = enter_root();
        let l2 = acquire_hub_root(&l0);
        let n = match self.shared.state.lock() {
            Ok(state) => state.ended,
            Err(_) => 0,
        };
        release_hub(l2);
        exit_root(l0);
        n
    }

    /// Snapshot of currently subscribed listener ids (in registration order).
    pub fn subscriber_ids(&self) -> Vec<u64> {
        let l0 = enter_root();
        let l2 = acquire_hub_root(&l0);
        let ids = match self.shared.state.lock() {
            Ok(state) => state.subscribers.iter().map(|s| s.id).collect(),
            Err(_) => Vec::new(),
        };
        release_hub(l2);
        exit_root(l0);
        ids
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

    /// Blocks until a delivery is queued or `timeout_ms` passes (`Idle`). A blocking
    /// transport checks `is_finished` before each call: a finished stream only ever yields
    /// `Idle` from here.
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
                None if idle_due && !state.ended => Some(Delivery::Idle(Cursor { epoch, seq: state.safe })),
                None => None,
            },
            Err(_) => None,
        };
        release_queue(l3);
        exit_root(l0);
        item
    }

    /// The hub ended this stream (`Hub::unsubscribe`, `Outbox::end_streams`). It may still
    /// have queued deliveries to write; see `is_finished`.
    pub fn is_ended(&self) -> bool {
        self.queue_flags().0
    }

    /// Ended and nothing left to write: the transport must close the stream now (SSE: end
    /// the response; WebSocket: close 1000) and send no heartbeat or ping.
    pub fn is_finished(&self) -> bool {
        let (ended, len) = self.queue_flags();
        ended && len == 0
    }

    fn queue_flags(&self) -> (bool, usize) {
        let l0 = enter_root();
        let l3 = acquire_queue_root(&l0);
        let flags = match self.queue.state.lock() {
            Ok(state) => (state.ended, state.items.len()),
            Err(_) => (true, 0),
        };
        release_queue(l3);
        exit_root(l0);
        flags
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
        self.hub.remove(self.id, false);
    }
}

/// Pending events of one handler run. Only the router creates and flushes one.
pub struct Outbox {
    hub: Arc<Hub>,
    pending: Vec<(usize, Option<u64>, Vec<u8>, Vec<u8>)>,
    ends: Vec<(EndTarget, Option<usize>)>,
}

impl Outbox {
    pub(crate) fn new(hub: Arc<Hub>) -> Outbox {
        Outbox { hub, pending: Vec::new(), ends: Vec::new() }
    }

    /// Ends `target`'s open streams when this write commits, in the same hub-lock section
    /// as its events: the ended streams get none of this write's events, one final
    /// `resync` at the head after them (`id: E.S\nevent: resync\ndata: 1`, no private
    /// state), and then their transport closes them (SSE ends the response, WebSocket
    /// closes with 1000). Their `max_subscribers` slots are free at once. Nothing happens
    /// if the handler returns `Err`.
    ///
    /// Application code **must** call `end_streams` explicitly in the committing write on
    /// membership removal, logout, or session revocation: neither `Cx::end_session` nor
    /// `Cx::revoke_sessions_of` ends open streams automatically, and the framework enforces
    /// no app policy. For strict ordering against concurrent handshakes, logout and
    /// revoking writes must hold `state.write()` (for example `post_for`, `post_on`,
    /// `public_post_pub`, or `procedure_mut*`); `Router::events` rechecks `access.identify`
    /// and `session_check` under `state.read()` immediately before calling `allow` and
    /// registering the subscription (no I/O runs under the lock). Note that
    /// `Cx::end_session` and `Cx::revoke_sessions_of` mutate the in-process session store
    /// immediately when called (not deferred to commit), whereas `end_streams` is rolled
    /// back when the handler returns `Err`.
    ///
    /// Already-transmitted bytes written to a socket before commit cannot be recalled.
    /// Undelivered frames still in an ended stream's queue are cleared by `end_streams`
    /// (by contrast, `Hub::unsubscribe` keeps already-queued deliveries and appends a
    /// final `Idle` heartbeat at the queue's safe cursor). Use:
    /// - `EndStreams::of(StreamSubject::member(&allowed.tenant(), p))` for account-scoped
    ///   membership removal (preserves the same principal's streams in other accounts);
    /// - `EndStreams::of_session(session_id)` for session-wide logout across all accounts
    ///   (preserves other independent sessions of the same principal);
    /// - `EndStreams::of_revoked(&revoked)` for explicit principal-wide epoch revocation
    ///   across all accounts using the receipt returned by `Cx::revoke_sessions_of_receipt`
    ///   (preserves newer-epoch sessions and unrelated principals).
    /// A reconnect runs the channel's session, guard and `allow` checks again. Counts
    /// against `MAX_PENDING` with events (an empty `RevokedSessions` receipt is a no-op).
    /// `Internal` if `on` named a channel this router does not have.
    pub fn end_streams(&mut self, target: EndStreams) -> Result<(), ProcError> {
        let channel = match &target.channel {
            Some(sig) => match self.hub.channel_index(sig) {
                Some(index) => Some(index),
                None => return Err(ProcError::Internal("end_streams on an unregistered channel".to_string())),
            },
            None => None,
        };
        if let EndTarget::Sessions(ref ids) = target.target {
            if ids.is_empty() {
                return Ok(());
            }
        }
        if self.pending.len() + self.ends.len() >= MAX_PENDING {
            return Err(ProcError::Internal("too many events in one handler".to_string()));
        }
        self.ends.push((target.target, channel));
        Ok(())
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
        if self.pending.len() + self.ends.len() >= MAX_PENDING {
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
        let max = self.hub.event_limit_for(index);
        if data_json.len() > max || data_hex.len() > max {
            return Err(ProcError::Internal("event larger than max_event_bytes".to_string()));
        }
        self.pending.push((index, account, data_json, data_hex));
        Ok(())
    }

    /// Number of queued events (does not include `end_streams` targets, though
    /// `MAX_PENDING` counts events and ends together).
    pub fn len(&self) -> usize {
        self.pending.len()
    }

    /// Sequences and offers every pending event. The router calls this while it holds the
    /// state write lock, and only after the handler returned `Ok`.
    pub(crate) fn flush(self) {
        let Outbox { hub, pending, ends } = self;
        hub.commit(pending, ends);
    }

    /// `flush` while holding `Level1` (`RwLock<S>`).
    pub(crate) fn flush_under(self, l1: &Level1) {
        let Outbox { hub, pending, ends } = self;
        hub.commit_under(l1, pending, ends);
    }
}
