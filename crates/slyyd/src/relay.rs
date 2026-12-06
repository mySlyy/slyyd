//! The upstream leg and the frame pump.
//!
//! One loopback RACP-WS connection to the agent side per device connection.
//! The tokio/tungstenite version of this file used `select!` over two streams;
//! with threads (ADR 0013 bans the async runtime) it is one thread per
//! direction. Both directions write to both sockets - a relayed frame one way,
//! a ping or close the other - so each write half sits behind a mutex:
//! interleaving two frames on one socket would corrupt the stream.

use std::io::{self};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::config::{GatewayConfig, RACP_WS_PATH, RACP_WS_SUBPROTOCOL};
use crate::ws::{
    self, Frame, CLOSE_AWAY, CLOSE_UNSUPPORTED, OP_BINARY, OP_CLOSE, OP_PING, OP_PONG, OP_TEXT,
};

const UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Mobile radios drop idle NAT mappings; a ping every 25 s keeps them and
/// detects a vanished device within two intervals.
pub const DEVICE_PING_INTERVAL: Duration = Duration::from_secs(25);

#[derive(Debug)]
pub enum UpstreamError {
    /// The upstream answered the upgrade with this HTTP status
    /// (401/403 = credential refused).
    Rejected(u16),
    Unavailable(String),
}

impl std::fmt::Display for UpstreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UpstreamError::Rejected(status) => write!(f, "upstream refused the upgrade: {status}"),
            UpstreamError::Unavailable(error) => write!(f, "upstream unavailable: {error}"),
        }
    }
}

/// Open the upstream RACP-WS connection, passing only the credential through.
pub fn connect_upstream(
    config: &GatewayConfig,
    authorization: &str,
) -> Result<TcpStream, UpstreamError> {
    let unavailable = |e: &dyn std::fmt::Display| UpstreamError::Unavailable(e.to_string());
    let addr = std::net::SocketAddr::new(config.upstream_host, config.upstream_port);
    let mut stream =
        TcpStream::connect_timeout(&addr, UPSTREAM_CONNECT_TIMEOUT).map_err(|e| unavailable(&e))?;
    stream.set_nodelay(true).map_err(|e| unavailable(&e))?;
    let host = format!("{}:{}", config.upstream_host, config.upstream_port);
    let bearer = authorization.to_string();
    match ws::client_handshake(
        &mut stream,
        &host,
        RACP_WS_PATH,
        RACP_WS_SUBPROTOCOL,
        &[("Authorization", bearer.as_str())],
    ) {
        Ok(ws::ClientHandshake::Upgraded) => Ok(stream),
        Ok(ws::ClientHandshake::Rejected(status)) => Err(UpstreamError::Rejected(status)),
        Err(error) => Err(unavailable(&error)),
    }
}

/// A socket's write half, shared by both pump threads.
type Writer = Arc<Mutex<TcpStream>>;

fn send(writer: &Writer, frame: &Frame, mask: bool) -> io::Result<()> {
    let mut guard = writer.lock().unwrap_or_else(|p| p.into_inner());
    ws::write_frame(&mut *guard, frame, mask)
}

fn shutdown(stream: &Writer) {
    if let Ok(guard) = stream.lock() {
        let _ = guard.shutdown(std::net::Shutdown::Both);
    }
}

/// Relay text frames both ways until either side closes.
///
/// RACP-WS is text-only JSON-RPC (spec §11.1): a binary frame from either side
/// ends the session with 1003 rather than being passed through.
pub fn pump(device: TcpStream, host: TcpStream, max_bytes: usize) -> io::Result<()> {
    let mut device_read = device.try_clone()?;
    let mut host_read = host.try_clone()?;
    let device_write: Writer = Arc::new(Mutex::new(device));
    let host_write: Writer = Arc::new(Mutex::new(host));
    // A ping is only due when the device has been quiet, so the device leg
    // uses a read timeout rather than a timer thread.
    device_read.set_read_timeout(Some(DEVICE_PING_INTERVAL))?;

    let stop = Arc::new(AtomicBool::new(false));

    let host_leg = {
        let (device_write, host_write, stop) =
            (device_write.clone(), host_write.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match ws::read_message(&mut host_read, max_bytes) {
                    Ok(Some(frame)) => match frame.opcode {
                        OP_TEXT => {
                            if send(&device_write, &frame, false).is_err() {
                                break;
                            }
                        }
                        OP_CLOSE => {
                            let _ = send(&device_write, &frame, false);
                            break;
                        }
                        OP_BINARY => {
                            let _ = send(
                                &device_write,
                                &Frame::close(CLOSE_UNSUPPORTED, "protocol error"),
                                false,
                            );
                            break;
                        }
                        OP_PING | OP_PONG => {}
                        _ => break,
                    },
                    Ok(None) | Err(_) => {
                        let _ = send(
                            &device_write,
                            &Frame::close(CLOSE_AWAY, "host unavailable"),
                            false,
                        );
                        break;
                    }
                }
            }
            stop.store(true, Ordering::Relaxed);
            shutdown(&device_write);
            shutdown(&host_write);
        })
    };

    let mut awaiting_pong = false;
    while !stop.load(Ordering::Relaxed) {
        match ws::read_message(&mut device_read, max_bytes) {
            Ok(Some(frame)) => match frame.opcode {
                OP_TEXT => {
                    if send(&host_write, &frame, true).is_err() {
                        let _ = send(
                            &device_write,
                            &Frame::close(CLOSE_AWAY, "host unavailable"),
                            false,
                        );
                        break;
                    }
                }
                OP_PONG => awaiting_pong = false,
                OP_PING => {
                    let _ = send(
                        &device_write,
                        &Frame {
                            opcode: OP_PONG,
                            payload: frame.payload,
                        },
                        false,
                    );
                }
                OP_CLOSE => {
                    let _ = send(
                        &host_write,
                        &Frame {
                            opcode: OP_CLOSE,
                            payload: Vec::new(),
                        },
                        true,
                    );
                    break;
                }
                OP_BINARY => {
                    let _ = send(
                        &device_write,
                        &Frame::close(CLOSE_UNSUPPORTED, "binary frames are not accepted"),
                        false,
                    );
                    let _ = send(
                        &host_write,
                        &Frame {
                            opcode: OP_CLOSE,
                            payload: Vec::new(),
                        },
                        true,
                    );
                    break;
                }
                _ => break,
            },
            Ok(None) => {
                let _ = send(
                    &host_write,
                    &Frame {
                        opcode: OP_CLOSE,
                        payload: Vec::new(),
                    },
                    true,
                );
                break;
            }
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock
                    || error.kind() == io::ErrorKind::TimedOut =>
            {
                if awaiting_pong {
                    break;
                }
                awaiting_pong = true;
                if send(
                    &device_write,
                    &Frame {
                        opcode: OP_PING,
                        payload: Vec::new(),
                    },
                    false,
                )
                .is_err()
                {
                    break;
                }
            }
            Err(_) => break,
        }
    }

    stop.store(true, Ordering::Relaxed);
    shutdown(&device_write);
    shutdown(&host_write);
    let _ = host_leg.join();
    Ok(())
}
