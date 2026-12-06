//! The slice of RFC 6455 slyyd needs: a server that answers an upgrade a
//! client already passed the perimeter checks, a client that opens the
//! upstream leg, and text/close/ping/pong frames in both directions.
//!
//! RACP-WS is text-only JSON-RPC, one message per frame, so this does not
//! implement extensions, compression or binary payloads. A binary frame is a
//! protocol error the caller closes on.

use std::io::{self, Read, Write};

use crate::crypto::{accept_key, base64};

pub const OP_CONT: u8 = 0x0;
pub const OP_TEXT: u8 = 0x1;
pub const OP_BINARY: u8 = 0x2;
pub const OP_CLOSE: u8 = 0x8;
pub const OP_PING: u8 = 0x9;
pub const OP_PONG: u8 = 0xA;

/// Close codes slyyd itself sends (RFC 6455 §7.4.1).
pub const CLOSE_NORMAL: u16 = 1000;
pub const CLOSE_PROTOCOL: u16 = 1002;
pub const CLOSE_UNSUPPORTED: u16 = 1003;
pub const CLOSE_AWAY: u16 = 1001;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub opcode: u8,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn text(s: impl Into<Vec<u8>>) -> Self {
        Frame {
            opcode: OP_TEXT,
            payload: s.into(),
        }
    }
    pub fn close(code: u16, reason: &str) -> Self {
        let mut payload = code.to_be_bytes().to_vec();
        payload.extend_from_slice(reason.as_bytes());
        Frame {
            opcode: OP_CLOSE,
            payload,
        }
    }
}

fn read_exact<R: Read>(r: &mut R, buf: &mut [u8]) -> io::Result<()> {
    r.read_exact(buf)
}

/// Read one message, joining continuation frames. Control frames are returned
/// as they arrive so the caller can answer a ping or act on a close.
/// `Ok(None)` means the peer closed the TCP connection without a close frame.
pub fn read_message<R: Read>(r: &mut R, max_bytes: usize) -> io::Result<Option<Frame>> {
    let mut assembled: Vec<u8> = Vec::new();
    let mut message_opcode: Option<u8> = None;
    loop {
        let mut head = [0u8; 2];
        match r.read(&mut head[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => {}
            Err(e) => return Err(e),
        }
        read_exact(r, &mut head[1..2])?;
        let fin = head[0] & 0x80 != 0;
        if head[0] & 0x70 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "reserved bits set",
            ));
        }
        let opcode = head[0] & 0x0F;
        let masked = head[1] & 0x80 != 0;
        let len = match head[1] & 0x7F {
            126 => {
                let mut b = [0u8; 2];
                read_exact(r, &mut b)?;
                u16::from_be_bytes(b) as usize
            }
            127 => {
                let mut b = [0u8; 8];
                read_exact(r, &mut b)?;
                let n = u64::from_be_bytes(b);
                if n > max_bytes as u64 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "frame too large",
                    ));
                }
                n as usize
            }
            n => n as usize,
        };
        if len > max_bytes || assembled.len().saturating_add(len) > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "message too large",
            ));
        }
        let mut mask = [0u8; 4];
        if masked {
            read_exact(r, &mut mask)?;
        }
        let mut payload = vec![0u8; len];
        if len > 0 {
            read_exact(r, &mut payload)?;
        }
        if masked {
            for (i, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[i % 4];
            }
        }
        // Control frames may interleave a fragmented message and are never
        // fragmented themselves (§5.4, §5.5).
        if opcode & 0x08 != 0 {
            if !fin {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "fragmented control frame",
                ));
            }
            return Ok(Some(Frame { opcode, payload }));
        }
        match (opcode, message_opcode) {
            (OP_CONT, None) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "continuation without start",
                ))
            }
            (OP_CONT, Some(_)) => {}
            (op, None) => message_opcode = Some(op),
            (_, Some(_)) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "new message inside a fragment",
                ))
            }
        }
        assembled.extend_from_slice(&payload);
        if fin {
            return Ok(Some(Frame {
                opcode: message_opcode.unwrap_or(OP_TEXT),
                payload: assembled,
            }));
        }
    }
}

/// Write one unfragmented frame. `mask` is set when slyyd is the client leg:
/// RFC 6455 §5.3 requires client frames to be masked and server frames not.
pub fn write_frame<W: Write>(w: &mut W, frame: &Frame, mask: bool) -> io::Result<()> {
    let len = frame.payload.len();
    let mut head = Vec::with_capacity(14 + len);
    head.push(0x80 | frame.opcode);
    let mask_bit = if mask { 0x80 } else { 0 };
    if len < 126 {
        head.push(mask_bit | len as u8);
    } else if len <= u16::MAX as usize {
        head.push(mask_bit | 126);
        head.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        head.push(mask_bit | 127);
        head.extend_from_slice(&(len as u64).to_be_bytes());
    }
    if mask {
        let key = mask_key();
        head.extend_from_slice(&key);
        head.extend(
            frame
                .payload
                .iter()
                .enumerate()
                .map(|(i, b)| b ^ key[i % 4]),
        );
    } else {
        head.extend_from_slice(&frame.payload);
    }
    w.write_all(&head)?;
    w.flush()
}

/// 16 bytes for a client nonce or 4 for a mask, from the OS. These are
/// protocol nonces, not secrets, but there is no reason to invent them badly.
fn os_random(buf: &mut [u8]) -> io::Result<()> {
    let mut f = std::fs::File::open("/dev/urandom")?;
    f.read_exact(buf)
}

fn mask_key() -> [u8; 4] {
    let mut key = [0u8; 4];
    if os_random(&mut key).is_err() {
        // A failure here means /dev/urandom is gone; a time-derived mask still
        // satisfies the protocol, which only needs the bytes to vary.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        key = nanos.to_le_bytes();
    }
    key
}

/// The 101 response for a client key that already passed the perimeter.
pub fn switching_protocols(client_key: &str, subprotocol: &str) -> String {
    format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\nSec-WebSocket-Protocol: {subprotocol}\r\n\r\n",
        accept_key(client_key)
    )
}

#[derive(Debug)]
pub enum ClientHandshake {
    /// The upstream answered 101 and the accept key matched.
    Upgraded,
    /// The upstream refused with this status; 401 and 403 mean the credential
    /// was rejected and the caller must not retry it.
    Rejected(u16),
}

/// Open the upstream leg: send the upgrade, read the response head, check the
/// accept key. `extra` carries the Authorization header.
pub fn client_handshake<S: Read + Write>(
    stream: &mut S,
    host: &str,
    path: &str,
    subprotocol: &str,
    extra: &[(&str, &str)],
) -> io::Result<ClientHandshake> {
    let mut nonce = [0u8; 16];
    os_random(&mut nonce)?;
    let key = base64(&nonce);
    let mut request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Protocol: {subprotocol}\r\n"
    );
    for (name, value) in extra {
        request.push_str(name);
        request.push_str(": ");
        request.push_str(value);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes())?;
    stream.flush()?;

    let mut buf = Vec::with_capacity(512);
    let mut byte = [0u8; 1];
    // Read only the head; the server sends no body before frames.
    while !buf.ends_with(b"\r\n\r\n") {
        if buf.len() > 8 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "upstream head too large",
            ));
        }
        match stream.read(&mut byte)? {
            0 => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "upstream closed",
                ))
            }
            _ => buf.push(byte[0]),
        }
    }
    let mut headers = [httparse::EMPTY_HEADER; 32];
    let mut response = httparse::Response::new(&mut headers);
    response
        .parse(&buf)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad upstream response"))?;
    let status = response.code.unwrap_or(0);
    if status != 101 {
        return Ok(ClientHandshake::Rejected(status));
    }
    let expected = accept_key(&key);
    let matched = response.headers.iter().any(|h| {
        h.name.eq_ignore_ascii_case("sec-websocket-accept")
            && std::str::from_utf8(h.value).map(str::trim) == Ok(expected.as_str())
    });
    if !matched {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "accept key mismatch",
        ));
    }
    Ok(ClientHandshake::Upgraded)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn masked(opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![0x80 | opcode, 0x80 | payload.len() as u8, 1, 2, 3, 4];
        out.extend(
            payload
                .iter()
                .enumerate()
                .map(|(i, b)| b ^ [1u8, 2, 3, 4][i % 4]),
        );
        out
    }

    #[test]
    fn reads_a_masked_text_frame() {
        let bytes = masked(OP_TEXT, b"{\"jsonrpc\":\"2.0\"}");
        let frame = read_message(&mut &bytes[..], 1 << 20).unwrap().unwrap();
        assert_eq!(frame.opcode, OP_TEXT);
        assert_eq!(frame.payload, b"{\"jsonrpc\":\"2.0\"}");
    }

    #[test]
    fn joins_continuation_frames() {
        let mut bytes = vec![0x01, 0x83, 1, 2, 3, 4];
        bytes.extend(
            b"abc"
                .iter()
                .enumerate()
                .map(|(i, b)| b ^ [1u8, 2, 3, 4][i % 4]),
        );
        bytes.extend_from_slice(&[0x80, 0x82, 1, 2, 3, 4]);
        bytes.extend(
            b"de"
                .iter()
                .enumerate()
                .map(|(i, b)| b ^ [1u8, 2, 3, 4][i % 4]),
        );
        let frame = read_message(&mut &bytes[..], 1 << 20).unwrap().unwrap();
        assert_eq!(frame.opcode, OP_TEXT);
        assert_eq!(frame.payload, b"abcde");
    }

    #[test]
    fn refuses_oversized_and_malformed_frames() {
        let bytes = masked(OP_TEXT, b"0123456789");
        assert!(read_message(&mut &bytes[..], 4).is_err());
        // A continuation frame with nothing to continue.
        let orphan = masked(OP_CONT, b"x");
        assert!(read_message(&mut &orphan[..], 1 << 20).is_err());
        // Reserved bits set.
        let reserved = [0x90, 0x80, 1, 2, 3, 4];
        assert!(read_message(&mut &reserved[..], 1 << 20).is_err());
    }

    #[test]
    fn eof_before_a_frame_is_a_clean_end() {
        assert!(read_message(&mut &[][..], 1 << 20).unwrap().is_none());
    }

    #[test]
    fn server_frames_are_unmasked_and_round_trip() {
        let mut out = Vec::new();
        write_frame(&mut out, &Frame::text("hi"), false).unwrap();
        assert_eq!(out, vec![0x81, 0x02, b'h', b'i']);
        // Our own reader accepts an unmasked frame, which is what the upstream sends.
        let frame = read_message(&mut &out[..], 1 << 20).unwrap().unwrap();
        assert_eq!(frame.payload, b"hi");
    }

    #[test]
    fn client_frames_are_masked() {
        let mut out = Vec::new();
        write_frame(&mut out, &Frame::text("hi"), true).unwrap();
        assert_eq!(out[1] & 0x80, 0x80, "mask bit must be set");
        assert_eq!(out.len(), 2 + 4 + 2);
        let frame = read_message(&mut &out[..], 1 << 20).unwrap().unwrap();
        assert_eq!(frame.payload, b"hi");
    }

    #[test]
    fn long_payloads_use_the_right_length_form() {
        let mut out = Vec::new();
        write_frame(&mut out, &Frame::text(vec![b'x'; 200]), false).unwrap();
        assert_eq!(out[1], 126);
        let frame = read_message(&mut &out[..], 1 << 20).unwrap().unwrap();
        assert_eq!(frame.payload.len(), 200);
    }
}
