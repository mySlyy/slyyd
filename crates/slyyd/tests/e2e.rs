//! End-to-end over real sockets: a device connects to slyyd, slyyd opens the
//! upstream leg to a fake agent side, and a JSON-RPC frame makes the round
//! trip. Also covers the refusals the perimeter owes a caller.
//!
//! The binary is driven as a process, so this exercises argument parsing, the
//! listener and the thread-per-connection path, not just the library.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn free_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").expect("bind");
    l.local_addr().expect("addr").port()
}

/// A stand-in for the agent side: completes the WebSocket handshake, then
/// echoes every text frame back with a prefix so the test can tell direction.
fn fake_upstream(port: u16) {
    let listener = TcpListener::bind(("127.0.0.1", port)).expect("upstream bind");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = match stream {
                Ok(s) => s,
                Err(_) => continue,
            };
            std::thread::spawn(move || {
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    match stream.read(&mut byte) {
                        Ok(0) | Err(_) => return,
                        Ok(_) => head.push(byte[0]),
                    }
                }
                let text = String::from_utf8_lossy(&head).to_string();
                assert!(
                    text.contains("Authorization: Bearer pdt1."),
                    "credential must reach the upstream: {text}"
                );
                assert!(
                    text.contains("pi-racp.v1.jsonrpc"),
                    "subprotocol must be offered"
                );
                let key = text
                    .lines()
                    .find_map(|l| l.strip_prefix("Sec-WebSocket-Key: "))
                    .expect("client key")
                    .trim()
                    .to_string();
                let response = slyyd::ws::switching_protocols(&key, "pi-racp.v1.jsonrpc");
                if stream.write_all(response.as_bytes()).is_err() {
                    return;
                }
                let _ = stream.flush();
                while let Ok(Some(frame)) = slyyd::ws::read_message(&mut stream, 1 << 20) {
                    if frame.opcode == slyyd::ws::OP_CLOSE {
                        return;
                    }
                    if frame.opcode == slyyd::ws::OP_TEXT {
                        let mut body = b"upstream:".to_vec();
                        body.extend_from_slice(&frame.payload);
                        // The upstream is a server, so its frames are unmasked.
                        if slyyd::ws::write_frame(&mut stream, &slyyd::ws::Frame::text(body), false)
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            });
        }
    });
}

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(listen: u16, upstream: u16) -> Daemon {
    let child = Command::new(env!("CARGO_BIN_EXE_slyyd"))
        .args([
            "--listen",
            &format!("127.0.0.1:{listen}"),
            "--upstream",
            &format!("ws://127.0.0.1:{upstream}"),
            "--public-host",
            "anna.example.test",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn slyyd");
    // Own the child before waiting, so Drop reaps it even if startup fails.
    let daemon = Daemon(child);
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if TcpStream::connect(("127.0.0.1", listen)).is_ok() {
            return daemon;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("slyyd did not start listening");
}

fn request(port: u16, head: &str) -> (String, Option<TcpStream>) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream.write_all(head.as_bytes()).expect("write head");
    stream.flush().expect("flush");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte) {
            Ok(0) | Err(_) => break,
            Ok(_) => buf.push(byte[0]),
        }
    }
    (String::from_utf8_lossy(&buf).to_string(), Some(stream))
}

fn upgrade_head(token: &str) -> String {
    format!(
        "GET /v1/racp/ws HTTP/1.1\r\nHost: anna.example.test\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Protocol: pi-racp.v1.jsonrpc\r\nAuthorization: Bearer {token}\r\n\r\n"
    )
}

#[test]
fn relays_a_frame_both_ways_and_enforces_the_perimeter() {
    let (listen, upstream) = (free_port(), free_port());
    fake_upstream(upstream);
    let _daemon = start(listen, upstream);

    // 1. Health check needs no credential.
    let (health, _) = request(
        listen,
        "GET /healthz HTTP/1.1\r\nHost: anna.example.test\r\n\r\n",
    );
    assert!(health.starts_with("HTTP/1.1 200 OK"), "healthz: {health}");

    // 2. A credential that is not shaped like a device or pairing token is 401,
    //    and never reaches the upstream.
    let (refused, _) = request(listen, &upgrade_head("sk-live-not-a-device-token"));
    assert!(refused.starts_with("HTTP/1.1 401"), "bad token: {refused}");

    // 3. Wrong Host means the edge router misrouted us (421).
    let misdirected = upgrade_head("pdt1.abc").replace("anna.example.test", "bob.example.test");
    let (answer, _) = request(listen, &misdirected);
    assert!(answer.starts_with("HTTP/1.1 421"), "misdirected: {answer}");

    // 4. A shaped credential upgrades, and a text frame round trips.
    let (upgraded, stream) = request(listen, &upgrade_head("pdt1.abc_DEF-123"));
    assert!(upgraded.starts_with("HTTP/1.1 101"), "upgrade: {upgraded}");
    assert!(
        upgraded.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
        "accept key: {upgraded}"
    );
    let mut stream = stream.expect("stream");

    // The device is a client, so its frames are masked.
    slyyd::ws::write_frame(
        &mut stream,
        &slyyd::ws::Frame::text(r#"{"jsonrpc":"2.0","method":"connection/ping","id":1}"#),
        true,
    )
    .expect("send frame");
    let echoed = slyyd::ws::read_message(&mut stream, 1 << 20)
        .expect("read")
        .expect("a frame came back");
    assert_eq!(echoed.opcode, slyyd::ws::OP_TEXT);
    assert_eq!(
        String::from_utf8_lossy(&echoed.payload),
        r#"upstream:{"jsonrpc":"2.0","method":"connection/ping","id":1}"#,
        "the frame must reach the upstream and come back unchanged"
    );

    // 5. A binary frame is a protocol error: RACP-WS is text only.
    slyyd::ws::write_frame(
        &mut stream,
        &slyyd::ws::Frame {
            opcode: slyyd::ws::OP_BINARY,
            payload: vec![1, 2, 3],
        },
        true,
    )
    .expect("send binary");
    let closed = slyyd::ws::read_message(&mut stream, 1 << 20)
        .expect("read")
        .expect("a close frame came back");
    assert_eq!(closed.opcode, slyyd::ws::OP_CLOSE);
    assert_eq!(
        u16::from_be_bytes([closed.payload[0], closed.payload[1]]),
        1003
    );
}

#[test]
fn an_unknown_path_is_not_found_and_a_url_credential_is_refused() {
    let (listen, upstream) = (free_port(), free_port());
    fake_upstream(upstream);
    let _daemon = start(listen, upstream);

    let (not_found, _) = request(
        listen,
        &upgrade_head("pdt1.abc").replace("/v1/racp/ws", "/v1/other"),
    );
    assert!(not_found.starts_with("HTTP/1.1 404"), "{not_found}");

    // Security: a credential in the URL is refused even when it is valid.
    let (url_token, _) = request(
        listen,
        &upgrade_head("pdt1.abc").replace("/v1/racp/ws", "/v1/racp/ws?token=pdt1.abc"),
    );
    assert!(url_token.starts_with("HTTP/1.1 401"), "{url_token}");
}
