//! cascabel_http_stream_shell: the proved chunked decoder and encoder of
//! `cascabel_http_stream`, driven over `std::io::Read` and `Write` with bounded buffers.
//!
//! Rust dialect (IO). It decides nothing about the bytes: decoding is `feed`, encoding is
//! `push_chunk_head` and `push_last`; this file only moves bytes and maps refusals to statuses.
//! Memory per stream is bounded by `READ_CHUNK` (input) plus at most as much decoded output,
//! whatever the body's size (`ChunkedReader::high_water` reports it).
//!
//! It reads no request head and decides no framing: there is one interpretation of a head in
//! Cascabel, `server/src/http.rs`. Nothing in the server calls this crate yet; the single
//! intended call site is docs/streaming.md §8.

use std::io::{self, Read, Write};

use cascabel_http_stream::{
    feed, push_chunk_head, push_last, push_last_head, push_end, push_trailer, status, Decoder,
    Error, FramingError, Limits, Status,
};

/// The most input bytes a `ChunkedReader` holds at once.
pub const READ_CHUNK: usize = 16384;
/// The largest chunk a `ChunkedWriter` sends (a larger `write` is split).
pub const WRITE_FRAME: usize = 65536;

/// A chunked request body, decoded as it is read.
pub struct ChunkedReader<R: Read> {
    inner: R,
    dec: Decoder,
    input: Vec<u8>,
    pos: usize,
    len: usize,
    out: Vec<u8>,
    out_pos: usize,
    high_water: usize,
}

impl<R: Read> ChunkedReader<R> {
    /// A reader of a chunked body from `inner`, within `limits`.
    pub fn new(inner: R, limits: Limits) -> ChunkedReader<R> {
        ChunkedReader::with_prefix(inner, &[], limits)
    }

    /// As `new`, where `prefix` holds body bytes already read past the request head (the
    /// rest of the head buffer). They are decoded first.
    pub fn with_prefix(inner: R, prefix: &[u8], limits: Limits) -> ChunkedReader<R> {
        let size = if prefix.len() > READ_CHUNK { prefix.len() } else { READ_CHUNK };
        let mut input = vec![0u8; size];
        input[..prefix.len()].copy_from_slice(prefix);
        ChunkedReader {
            inner,
            dec: Decoder::new(limits),
            input,
            pos: 0,
            len: prefix.len(),
            out: Vec::with_capacity(size),
            out_pos: 0,
            high_water: 0,
        }
    }

    /// Where the decoder is.
    pub fn status(&self) -> Status {
        status(&self.dec)
    }

    /// Why the body was refused, if it was.
    pub fn refusal(&self) -> Option<Error> {
        match status(&self.dec) {
            Status::Refused(e) => Some(e),
            _ => None,
        }
    }

    /// Body bytes decoded so far.
    pub fn total(&self) -> u64 {
        self.dec.total()
    }

    /// Bytes read past the end of the body (the next pipelined request), once it is done.
    pub fn leftover(&self) -> &[u8] {
        &self.input[self.pos..self.len]
    }

    /// The most bytes this reader has held in its buffers at once.
    pub fn high_water(&self) -> usize {
        self.high_water
    }

    /// The underlying reader.
    pub fn into_inner(self) -> R {
        self.inner
    }

    fn note(&mut self) {
        let held = self.input.capacity() + self.out.capacity();
        if held > self.high_water {
            self.high_water = held;
        }
    }
}

impl<R: Read> Read for ChunkedReader<R> {
    /// Decoded body bytes; `Ok(0)` once the body is done. A refused body is an
    /// `InvalidData` error whose message is the refusal's code (`refusal()` gives it typed);
    /// a connection closed early is `UnexpectedEof`.
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.out_pos < self.out.len() {
                let n = std::cmp::min(dst.len(), self.out.len() - self.out_pos);
                dst[..n].copy_from_slice(&self.out[self.out_pos..self.out_pos + n]);
                self.out_pos += n;
                return Ok(n);
            }
            self.out.clear();
            self.out_pos = 0;
            match status(&self.dec) {
                Status::Done => return Ok(0),
                Status::Refused(e) => return Err(io::Error::new(io::ErrorKind::InvalidData, e.code())),
                Status::NeedMore => {}
            }
            if self.pos == self.len {
                self.pos = 0;
                self.len = 0;
                let cap = if self.input.len() > READ_CHUNK { READ_CHUNK } else { self.input.len() };
                let n = self.inner.read(&mut self.input[..cap])?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "chunked.truncated"));
                }
                self.len = n;
            }
            let used = feed(&mut self.dec, &self.input[self.pos..self.len], &mut self.out);
            self.pos += used;
            self.note();
        }
    }
}

/// A chunked response body: each `write` becomes chunks of at most `WRITE_FRAME` bytes,
/// sent without copying the data; `finish` sends the last chunk.
pub struct ChunkedWriter<W: Write> {
    inner: W,
    head: Vec<u8>,
}

impl<W: Write> ChunkedWriter<W> {
    pub fn new(inner: W) -> ChunkedWriter<W> {
        ChunkedWriter { inner, head: Vec::with_capacity(16) }
    }

    /// Sends the last chunk and an empty trailer section; returns the underlying writer.
    pub fn finish(mut self) -> io::Result<W> {
        self.head.clear();
        push_last(&mut self.head);
        self.inner.write_all(&self.head)?;
        self.inner.flush()?;
        Ok(self.inner)
    }

    /// Sends the last chunk with trailer fields. A field the encoder refuses (a bad name, a
    /// forbidden field, a value with a control byte) is an `InvalidInput` error and nothing
    /// more is sent.
    pub fn finish_with_trailers(mut self, trailers: &[(&[u8], &[u8])]) -> io::Result<W> {
        let mut tail: Vec<u8> = Vec::new();
        push_last_head(&mut tail);
        for (name, value) in trailers {
            if !push_trailer(&mut tail, name, value) {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "chunked.bad_trailer_field"));
            }
        }
        push_end(&mut tail);
        self.inner.write_all(&tail)?;
        self.inner.flush()?;
        Ok(self.inner)
    }
}

impl<W: Write> Write for ChunkedWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        let n = std::cmp::min(data.len(), WRITE_FRAME);
        self.head.clear();
        if !push_chunk_head(&mut self.head, n as u64) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "chunked.frame"));
        }
        self.inner.write_all(&self.head)?;
        self.inner.write_all(&data[..n])?;
        self.inner.write_all(b"\r\n")?;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// The status for a framing refusal.
pub fn framing_status(e: &FramingError) -> u16 {
    e.status()
}

/// How a response body is delimited (docs/streaming.md §5): `Content-Length` when the length
/// is known before the first byte is sent; else chunked for HTTP/1.1, and for HTTP/1.0 (which
/// has no chunked coding) the body is delimited by closing the connection.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ResponseFraming {
    Length(u64),
    Chunked,
    Close,
}

pub fn response_framing(known_length: Option<u64>, minor: u8) -> ResponseFraming {
    match known_length {
        Some(n) => ResponseFraming::Length(n),
        None => {
            if minor == 0 {
                ResponseFraming::Close
            } else {
                ResponseFraming::Chunked
            }
        }
    }
}

/// The peak resident set size of this process, in KiB (`VmHWM`), for memory checks.
pub fn peak_rss_kib() -> u64 {
    let text = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            let digits: String = rest.chars().filter(|c| c.is_ascii_digit()).collect();
            return digits.parse().unwrap_or(0);
        }
    }
    0
}

/// The current resident set size, in KiB (`VmRSS`).
pub fn rss_kib() -> u64 {
    let text = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let digits: String = rest.chars().filter(|c| c.is_ascii_digit()).collect();
            return digits.parse().unwrap_or(0);
        }
    }
    0
}
