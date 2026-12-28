# cascabel_ws

The WebSocket protocol (RFC 6455) without IO: you move the bytes, and it reads and writes frames. It
serves the server side; `parse_header` can also read a server's frames.

```rust
use cascabel_ws::{accept_key, parse_header, server_frame, unmask, Assembler, Event, Parsed, OP_TEXT};

fn main() {
    // The handshake: the Sec-WebSocket-Accept value for a client's key.
    let accept = accept_key(b"dGhlIHNhbXBsZSBub25jZQ==").unwrap();
    assert!(accept == b"s3pPLMBiTxaQ9kYGzzhZRbK+xOo=".to_vec());

    // A masked text frame from a client, as it arrives from the socket.
    let bytes: [u8; 11] = [0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58];
    let mut messages = Assembler::new(65536);
    match parse_header(&bytes, 65536, true) {
        Parsed::Incomplete => println!("read more bytes"),
        Parsed::Refused(code) => println!("close with {}", code),
        Parsed::Frame(h) => {
            let payload = unmask(&bytes[h.size..], h.mask, 0);
            match messages.push(&h, payload) {
                Event::Message(op, text) => {
                    assert!(op == OP_TEXT && text == b"Hello".to_vec());
                    let reply = server_frame(OP_TEXT, &text); // write this to the socket
                    assert!(reply.len() == 7);
                }
                Event::Control(_, _) => println!("answer a ping or a close"),
                Event::Partial => println!("wait for the next fragment"),
                Event::Fail(code) => println!("close with {}", code),
            }
        }
    }
}
```

## What to know

- `parse_header` needs only the start of a frame, and says `Incomplete` until it has enough.
- You set the longest payload and the longest message. More than that is refused with code 1009.
- `Assembler` joins fragments, checks that text is UTF-8, and lets control frames through between them.
- A refusal carries the close code to send. `parse_close` and `close_payload` read and write it.
- No extension is supported, so a frame with a reserved bit set is refused.

## What is proved, and what is tested

Proved, against `specs/Lib.antt`: `sha1` and `accept_key` give the values that the specification defines;
a header is read exactly as it is written, and one that breaks the rules is never returned as a frame;
masking; the close codes; that a text message from `Assembler` is UTF-8 and within your limit; and that
every public function, on any input its `requires` allows, ends without a panic, an overflow or a read
out of bounds.

Read the specifications as part of the claim. That they agree with the RFC and the SHA-1 standard is not
proved: tests compare `sha1` with published digests, and `accept_key` with the RFC's example.
[PROOF-STATUS.md](PROOF-STATUS.md) lists the contracts.

## Part of Cascabel

`cascabel_ws` comes from [Cascabel](https://github.com/jsl/cascabel), an experimental web framework for
Rattle. You can use it without the framework: it needs only Rattle's standard library.

Licensed under [Apache-2.0](https://github.com/jsl/cascabel/blob/main/LICENSE-APACHE) or
[MIT](https://github.com/jsl/cascabel/blob/main/LICENSE-MIT), at your option.
