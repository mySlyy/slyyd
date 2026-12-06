//! `slyyd` - the single public entry point of a user's DART.
//!
//! Threads, not an async runtime (ADR 0013): one per connection, which is the
//! right shape for a few dozen long-lived device sockets and keeps the binary
//! inside its 1000 kB gate.

use std::io::{self, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use slyyd::config::GatewayConfig;
use slyyd::handshake::{self, Decision, MAX_HEAD_BYTES};
use slyyd::relay::{self, UpstreamError};
use slyyd::throttle::{AuthThrottle, DEFAULT_MAX_FAILURES, DEFAULT_WINDOW};

const HEAD_TIMEOUT: Duration = Duration::from_secs(10);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("slyyd {}", slyyd::VERSION);
        return;
    }
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{}", usage());
        return;
    }
    if let Err(error) = run(&args) {
        eprintln!("slyyd: {error}");
        std::process::exit(1);
    }
}

fn usage() -> String {
    format!(
        "slyyd {}\n\n\
         Usage: slyyd --listen <addr:port> --upstream <ws://127.0.0.1:port>\n\
         \x20             [--public-host <name>] [--allow-origin <origin>]...\n\
         \x20             [--max-connections <n>] [--tls-cert <pem> --tls-key <pem>]\n\n\
         A non-loopback --listen requires TLS, which 0.1.0 does not implement yet:\n\
         bind loopback for development, or wait for the libssl work (spec E1).\n\n\
         Docs: https://github.com/mySlyy/.github/blob/main/docs/slyyd/spec.md\n",
        slyyd::VERSION
    )
}

struct Shared {
    config: GatewayConfig,
    throttle: AuthThrottle,
    live: AtomicUsize,
}

fn run(args: &[String]) -> Result<(), String> {
    let config = GatewayConfig::parse(args).map_err(|e| e.to_string())?;
    if config.tls.is_some() {
        return Err(
            "--tls-cert/--tls-key are accepted but TLS is not implemented in 0.1.0; \
             bind a loopback --listen for now (spec E1)"
                .into(),
        );
    }
    let listener =
        TcpListener::bind(config.listen).map_err(|e| format!("bind {}: {e}", config.listen))?;
    let local = listener.local_addr().unwrap_or(config.listen);
    eprintln!(
        "slyyd {} listening on {local}, upstream {}",
        slyyd::VERSION,
        config.upstream_url()
    );
    let shared = Arc::new(Shared {
        config,
        throttle: AuthThrottle::new(DEFAULT_WINDOW, DEFAULT_MAX_FAILURES),
        live: AtomicUsize::new(0),
    });
    for accepted in listener.incoming() {
        let (stream, peer) = match accepted {
            Ok(stream) => {
                let peer = stream
                    .peer_addr()
                    .map(|a| a.ip())
                    .unwrap_or(IpAddr::from([0, 0, 0, 0]));
                (stream, peer)
            }
            Err(error) => {
                // EMFILE and friends are transient; keep the listener alive.
                eprintln!("slyyd: accept failed: {error}");
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        let shared = shared.clone();
        std::thread::spawn(move || {
            if let Err(error) = serve(&shared, stream, peer) {
                // A device that hangs up mid-handshake is normal, not an event.
                if error.kind() != io::ErrorKind::UnexpectedEof {
                    eprintln!("slyyd: connection from {peer} ended: {error}");
                }
            }
        });
    }
    Ok(())
}

/// Read the request head, decide, and either answer or relay.
fn serve(shared: &Shared, mut stream: TcpStream, peer: IpAddr) -> io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(HEAD_TIMEOUT))?;
    let (decision, pipelined) = read_head(&mut stream, &shared.config)?;

    let upgrade = match decision {
        Decision::Health => return respond(&mut stream, 200, "ok\n"),
        Decision::Refuse(refusal) => {
            if refusal.counts_as_auth_failure() {
                shared.throttle.record_failure(peer, Instant::now());
            }
            return respond(&mut stream, handshake::refusal_status(refusal), "");
        }
        Decision::Upgrade(upgrade) => upgrade,
    };
    if shared.throttle.is_blocked(peer, Instant::now()) {
        return respond(&mut stream, 429, "");
    }
    // Bytes after the head but before the 101 would be relayed unread.
    if pipelined {
        return respond(&mut stream, 400, "");
    }
    if shared.live.load(Ordering::Relaxed) >= shared.config.max_connections {
        return respond(&mut stream, 503, "");
    }

    let host = match relay::connect_upstream(&shared.config, &upgrade.authorization) {
        Ok(host) => host,
        Err(UpstreamError::Rejected(status @ (401 | 403))) => {
            shared.throttle.record_failure(peer, Instant::now());
            return respond(&mut stream, status, "");
        }
        Err(error) => {
            eprintln!("slyyd: {error}");
            return respond(&mut stream, 502, "");
        }
    };

    stream.write_all(
        slyyd::ws::switching_protocols(&upgrade.websocket_key, slyyd::config::RACP_WS_SUBPROTOCOL)
            .as_bytes(),
    )?;
    stream.flush()?;
    // The pump owns the timeouts from here; the head timeout must not fire
    // on a device that is simply idle between requests.
    stream.set_read_timeout(None)?;

    shared.live.fetch_add(1, Ordering::Relaxed);
    let result = relay::pump(stream, host, shared.config.max_message_bytes);
    shared.live.fetch_sub(1, Ordering::Relaxed);
    result
}

fn read_head(stream: &mut TcpStream, config: &GatewayConfig) -> io::Result<(Decision, bool)> {
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    loop {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "peer closed before sending a request",
            ));
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some((decision, consumed)) = handshake::inspect(&buffer, config) {
            return Ok((decision, buffer.len() > consumed));
        }
        if buffer.len() >= MAX_HEAD_BYTES {
            return Ok((Decision::Refuse(handshake::Refusal::BadRequest), false));
        }
    }
}

/// A minimal response that closes the connection; never echoes request data.
fn respond(stream: &mut TcpStream, status: u16, body: &str) -> io::Result<()> {
    stream.write_all(handshake::plain_response(status, body).as_bytes())?;
    stream.flush()?;
    let _ = stream.shutdown(std::net::Shutdown::Both);
    Ok(())
}
