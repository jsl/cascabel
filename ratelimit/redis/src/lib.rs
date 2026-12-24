//! Optional synchronous Redis helpers for an isolated loopback sidecar.
//! No implicit fallback or retry. A lost reply may have charged the request.
use cascabel_ratelimit::Params;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

const SCRIPT: &str = include_str!("spend.lua");

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Configuration,
    Unavailable,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    Allowed,
    Exhausted,
}

pub struct Bucket {
    id: [u8; 32],
    params: Params,
}

impl Bucket {
    /// The caller owns key derivation and separation of policy domains.
    pub fn new(id: [u8; 32], burst: u32, refill_ms: u64) -> Result<Self, Error> {
        let params = Params::token_bucket(burst, refill_ms).map_err(|_| Error::Configuration)?;
        Ok(Self { id, params })
    }
}

struct Endpoint {
    namespace: String,
    port: u16,
    timeout: Duration,
}

fn argument(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(format!("${}\r\n", bytes.len()).as_bytes());
    out.extend_from_slice(bytes);
    out.extend_from_slice(b"\r\n");
}

impl Endpoint {
    pub fn loopback(namespace: &str, port: u16, timeout: Duration) -> Result<Self, Error> {
        if port == 0
            || timeout.is_zero()
            || timeout > Duration::from_secs(30)
            || namespace.is_empty()
            || namespace.len() > 96
            || namespace.ends_with(':')
            || !namespace
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
        {
            return Err(Error::Configuration);
        }
        Ok(Self {
            namespace: namespace.to_string(),
            port,
            timeout,
        })
    }

    fn key(&self, id: &[u8; 32]) -> String {
        let mut key = self.namespace.clone();
        key.push(':');
        for b in id {
            key.push_str(&format!("{:02x}", b));
        }
        key
    }

    fn send(&self, request: &[u8]) -> Result<Reply, Error> {
        self.exchange(request, None)
    }

    fn exchange(&self, request: &[u8], existing: Option<TcpStream>) -> Result<Reply, Error> {
        let start = Instant::now();
        let remaining = || {
            let left = self.timeout.saturating_sub(start.elapsed());
            if left.is_zero() {
                Err(Error::Unavailable)
            } else {
                Ok(left)
            }
        };
        let addr = SocketAddr::from(([127, 0, 0, 1], self.port));
        let mut stream = match existing.filter(is_quiet) {
            Some(stream) => stream,
            None => {
                TcpStream::connect_timeout(&addr, remaining()?).map_err(|_| Error::Unavailable)?
            }
        };
        let mut sent = 0;
        while sent < request.len() {
            stream
                .set_write_timeout(Some(remaining()?))
                .map_err(|_| Error::Unavailable)?;
            let n = stream
                .write(&request[sent..])
                .map_err(|_| Error::Unavailable)?;
            if n == 0 {
                return Err(Error::Unavailable);
            }
            sent += n;
        }
        Ok(Reply {
            stream,
            start,
            timeout: self.timeout,
        })
    }
}

/// Whether a kept connection may carry another request: open, and with nothing to read. It does
/// not wait, and leaves the socket blocking. A byte, an end of stream or an error says no.
fn is_quiet(stream: &TcpStream) -> bool {
    if stream.set_nonblocking(true).is_err() {
        return false;
    }
    let nothing = match stream.peek(&mut [0u8; 1]) {
        Ok(_) => false,
        Err(e) => e.kind() == ErrorKind::WouldBlock,
    };
    stream.set_nonblocking(false).is_ok() && nothing
}

struct Reply {
    stream: TcpStream,
    start: Instant,
    timeout: Duration,
}

impl Reply {
    fn read(&mut self, reply: &mut [u8]) -> Result<(), Error> {
        let remaining = || {
            let left = self.timeout.saturating_sub(self.start.elapsed());
            if left.is_zero() {
                Err(Error::Unavailable)
            } else {
                Ok(left)
            }
        };
        let mut pos = 0;
        while pos < reply.len() {
            self.stream
                .set_read_timeout(Some(remaining()?))
                .map_err(|_| Error::Unavailable)?;
            let n = self
                .stream
                .read(&mut reply[pos..])
                .map_err(|_| Error::Unavailable)?;
            if n == 0 {
                return Err(Error::Unavailable);
            }
            pos += n;
        }
        remaining()?;
        Ok(())
    }
}

pub struct RedisBuckets(Endpoint);

impl RedisBuckets {
    pub fn loopback(namespace: &str, port: u16, timeout: Duration) -> Result<Self, Error> {
        Endpoint::loopback(namespace, port, timeout).map(Self)
    }
    fn request(&self, buckets: &[Bucket]) -> Result<Vec<u8>, Error> {
        if buckets.is_empty() || buckets.len() > 32 {
            return Err(Error::Configuration);
        }
        let mut out = format!("*{}\r\n", 3 + 3 * buckets.len()).into_bytes();
        argument(&mut out, b"EVAL");
        argument(&mut out, SCRIPT.as_bytes());
        argument(&mut out, buckets.len().to_string().as_bytes());
        for (i, bucket) in buckets.iter().enumerate() {
            if buckets[..i].iter().any(|prior| prior.id == bucket.id) {
                return Err(Error::Configuration);
            }
            let key = self.0.key(&bucket.id);
            argument(&mut out, key.as_bytes());
        }
        for bucket in buckets {
            argument(&mut out, bucket.params.limit().to_string().as_bytes());
            argument(&mut out, bucket.params.period_ms().to_string().as_bytes());
        }
        Ok(out)
    }

    pub fn spend(&self, buckets: &[Bucket]) -> Result<Decision, Error> {
        let mut reply = [0; 4];
        self.0.send(&self.request(buckets)?)?.read(&mut reply)?;
        match &reply {
            b":1\r\n" => Ok(Decision::Allowed),
            b":0\r\n" => Ok(Decision::Exhausted),
            _ => Err(Error::Unavailable),
        }
    }
}

fn command(args: &[&[u8]]) -> Vec<u8> {
    let mut out = format!("*{}\r\n", args.len()).into_bytes();
    for a in args {
        argument(&mut out, a);
    }
    out
}

const MAX_VALUE: usize = 4096;

/// Short-lived opaque values, atomically created and consumed once.
/// The caller generates unpredictable independent IDs and selects a dedicated namespace.
pub struct RedisRecords(Endpoint);

impl RedisRecords {
    pub fn loopback(namespace: &str, port: u16, timeout: Duration) -> Result<Self, Error> {
        Endpoint::loopback(namespace, port, timeout).map(Self)
    }

    /// False means the ID already exists. Never replace a live record.
    pub fn reserve(&self, id: &[u8; 32], value: &[u8], ttl_seconds: u32) -> Result<bool, Error> {
        if value.is_empty() || value.len() > MAX_VALUE || ttl_seconds == 0 || ttl_seconds > 86400 {
            return Err(Error::Configuration);
        }
        let key = self.0.key(id);
        let ttl = ttl_seconds.to_string();
        let request = command(&[b"SET", key.as_bytes(), value, b"EX", ttl.as_bytes(), b"NX"]);
        let mut reply = [0; 5];
        self.0.send(&request)?.read(&mut reply)?;
        match &reply {
            b"+OK\r\n" => Ok(true),
            b"$-1\r\n" => Ok(false),
            _ => Err(Error::Unavailable),
        }
    }

    /// A missing record returns None. A transport error can follow a successful
    /// removal. Never retry or restore a value on an ambiguous outcome.
    pub fn take(&self, id: &[u8; 32]) -> Result<Option<Vec<u8>>, Error> {
        let key = self.0.key(id);
        let mut wire = self.0.send(&command(&[b"GETDEL", key.as_bytes()]))?;
        let mut header = [0; 7];
        wire.read(&mut header[..4])?;
        if header[0] != b'$' {
            return Err(Error::Unavailable);
        }
        let mut used = 4;
        while !header[..used].ends_with(b"\r\n") {
            if used == header.len() {
                return Err(Error::Unavailable);
            }
            wire.read(&mut header[used..used + 1])?;
            used += 1;
        }
        let digits = &header[1..used - 2];
        if digits == b"-1" {
            return Ok(None);
        }
        if digits[0] == b'0' || !digits.iter().all(|b| b.is_ascii_digit()) {
            return Err(Error::Unavailable);
        }
        let mut size = 0usize;
        for b in digits {
            size = size * 10 + (*b - b'0') as usize;
        }
        if size > MAX_VALUE {
            return Err(Error::Unavailable);
        }
        let mut bytes = vec![0; size + 2];
        wire.read(&mut bytes)?;
        if !bytes.ends_with(b"\r\n") {
            return Err(Error::Unavailable);
        }
        bytes.truncate(size);
        Ok(Some(bytes))
    }
}

/// Presence markers in their own namespace. Repeated marks renew the expiry.
pub struct RedisMarkers(Endpoint);
impl RedisMarkers {
    pub fn loopback(namespace: &str, port: u16, timeout: Duration) -> Result<Self, Error> {
        Endpoint::loopback(namespace, port, timeout).map(Self)
    }

    pub fn mark(&self, id: &[u8; 32], ttl_seconds: u32) -> Result<(), Error> {
        if ttl_seconds == 0 {
            return Err(Error::Configuration);
        }
        let key = self.0.key(id);
        let ttl = ttl_seconds.to_string();
        let request = command(&[b"SET", key.as_bytes(), b"1", b"EX", ttl.as_bytes()]);
        let mut reply = [0; 5];
        self.0.send(&request)?.read(&mut reply)?;
        if &reply == b"+OK\r\n" {
            Ok(())
        } else {
            Err(Error::Unavailable)
        }
    }

    pub fn contains(&self, id: &[u8; 32]) -> Result<bool, Error> {
        let key = self.0.key(id);
        let mut reply = [0; 4];
        self.0
            .send(&command(&[b"EXISTS", key.as_bytes()]))?
            .read(&mut reply)?;
        match &reply {
            b":1\r\n" => Ok(true),
            b":0\r\n" => Ok(false),
            _ => Err(Error::Unavailable),
        }
    }
}

/// A caller-owned concurrency domain. All clients must agree on limits.
#[derive(Clone, Copy)]
pub struct LeaseScope {
    pub id: [u8; 32],
    pub limit: u32,
}

/// Distributed capacity leases for a trusted single Redis primary.
/// Use a fresh opaque identifier for each connection, never a reusable seat ID.
pub struct RedisLeases {
    endpoint: Endpoint,
    duration_ms: u32,
}

impl RedisLeases {
    pub fn loopback(
        namespace: &str,
        port: u16,
        timeout: Duration,
        duration_ms: u32,
    ) -> Result<Self, Error> {
        if !(1000..=86_400_000).contains(&duration_ms) {
            return Err(Error::Configuration);
        }
        Ok(Self {
            endpoint: Endpoint::loopback(namespace, port, timeout)?,
            duration_ms,
        })
    }

    fn apply(&self, action: &[u8], member: &[u8], scopes: &[LeaseScope]) -> Result<bool, Error> {
        if member.is_empty() || member.len() > 256 || scopes.is_empty() || scopes.len() > 32 {
            return Err(Error::Configuration);
        }
        let mut out = format!("*{}\r\n", 6 + 2 * scopes.len()).into_bytes();
        argument(&mut out, b"EVAL");
        argument(&mut out, include_str!("leases.lua").as_bytes());
        argument(&mut out, scopes.len().to_string().as_bytes());
        for (i, scope) in scopes.iter().enumerate() {
            if scope.limit == 0 || scopes[..i].iter().any(|s| s.id == scope.id) {
                return Err(Error::Configuration);
            }
            argument(&mut out, self.endpoint.key(&scope.id).as_bytes());
        }
        argument(&mut out, action);
        argument(&mut out, member);
        argument(&mut out, self.duration_ms.to_string().as_bytes());
        for scope in scopes {
            argument(&mut out, scope.limit.to_string().as_bytes());
        }
        let mut result = [0; 4];
        self.endpoint.send(&out)?.read(&mut result)?;
        match &result {
            b":1\r\n" => Ok(true),
            b":0\r\n" => Ok(false),
            _ => Err(Error::Unavailable),
        }
    }

    /// False means capacity exhausted or this ID is already live in a requested scope.
    pub fn join(&self, member: &[u8], scopes: &[LeaseScope]) -> Result<bool, Error> {
        self.apply(b"join", member, scopes)
    }

    /// False means the caller has lost at least one lease. Never recreates one.
    pub fn renew(&self, member: &[u8], scopes: &[LeaseScope]) -> Result<bool, Error> {
        self.apply(b"renew", member, scopes)
    }

    pub fn leave(&self, member: &[u8], scopes: &[LeaseScope]) -> Result<(), Error> {
        match self.apply(b"leave", member, scopes)? {
            true => Ok(()),
            false => Err(Error::Unavailable),
        }
    }
}

/// A trusted, build-time Redis script with an explicit flat binary reply.
/// Only pass application data through keys and arguments. Never interpolate it.
pub struct RedisScript {
    endpoint: Endpoint,
    source: &'static str,
}

impl RedisScript {
    pub fn loopback(source: &'static str, port: u16, timeout: Duration) -> Result<Self, Error> {
        if source.is_empty() || source.len() > 16384 {
            return Err(Error::Configuration);
        }
        Ok(Self {
            endpoint: Endpoint::loopback("script", port, timeout)?,
            source,
        })
    }

    /// The caller owns key derivation and script semantics. A lost response
    /// has an ambiguous outcome and is never retried by this adapter.
    pub fn run(&self, keys: &[&[u8]], args: &[&[u8]]) -> Result<Vec<Vec<u8>>, Error> {
        self.channel().run(keys, args)
    }

    /// Optional single-owner connection for repeated calls of this exact script.
    pub fn channel(&self) -> ScriptChannel<'_> {
        ScriptChannel {
            script: self,
            stream: None,
        }
    }

    fn request(&self, keys: &[&[u8]], args: &[&[u8]]) -> Result<Vec<u8>, Error> {
        if keys.is_empty()
            || keys.len() > 32
            || args.len() > 64
            || keys.iter().any(|k| k.is_empty() || k.len() > 256)
            || args.iter().any(|arg| arg.len() > 4096)
        {
            return Err(Error::Configuration);
        }
        let mut wire = format!("*{}\r\n", 3 + keys.len() + args.len()).into_bytes();
        argument(&mut wire, b"EVAL");
        argument(&mut wire, self.source.as_bytes());
        argument(&mut wire, keys.len().to_string().as_bytes());
        for field in keys.iter().chain(args) {
            argument(&mut wire, field);
            if wire.len() > 65536 {
                return Err(Error::Configuration);
            }
        }
        Ok(wire)
    }
}

pub struct ScriptChannel<'a> {
    script: &'a RedisScript,
    stream: Option<TcpStream>,
}

impl ScriptChannel<'_> {
    /// Retain a connection only after fully decoding a successful reply, and use it
    /// again only if it is still open with nothing to read. Otherwise drop it before
    /// sending and connect afresh for this call. On transport or protocol failure
    /// during a call, drop it without replaying the call.
    ///
    /// Bytes that arrive after that check cannot be told from this call's reply. The
    /// server must be trusted to send one reply per request.
    pub fn run(&mut self, keys: &[&[u8]], args: &[&[u8]]) -> Result<Vec<Vec<u8>>, Error> {
        let wire = self.script.request(keys, args)?;
        let mut reply = self.script.endpoint.exchange(&wire, self.stream.take())?;
        let count = reply.length(b'*', 256)?;
        let mut fields = Vec::with_capacity(count);
        let mut remaining = 65536usize;
        for _ in 0..count {
            let len = reply.length(b'$', 4096.min(remaining))?;
            remaining -= len;
            let mut bytes = vec![0; len + 2];
            reply.read(&mut bytes)?;
            if !bytes.ends_with(b"\r\n") {
                return Err(Error::Unavailable);
            }
            bytes.truncate(len);
            fields.push(bytes);
        }
        self.stream = Some(reply.stream);
        Ok(fields)
    }
}

impl Reply {
    fn length(&mut self, kind: u8, max: usize) -> Result<usize, Error> {
        let mut raw = [0u8; 7];
        self.read(&mut raw[..4])?;
        let mut used = 4;
        while !raw[..used].ends_with(b"\r\n") {
            if used == raw.len() {
                return Err(Error::Unavailable);
            }
            self.read(&mut raw[used..used + 1])?;
            used += 1;
        }
        let digits = &raw[1..used - 2];
        if raw[0] != kind
            || (digits.len() > 1 && digits[0] == b'0')
            || !digits.iter().all(u8::is_ascii_digit)
        {
            return Err(Error::Unavailable);
        }
        let size = digits
            .iter()
            .fold(0usize, |n, b| n * 10 + (*b - b'0') as usize);
        if size > max {
            return Err(Error::Unavailable);
        }
        Ok(size)
    }
}
