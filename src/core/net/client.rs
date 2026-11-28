//! TCP client half of LAN multiplayer.
//!
//! [`NetClient::connect`] returns immediately; a background thread
//! resolves / connects the socket (with a timeout), sends the `Hello`
//! handshake, and then pumps incoming frames into a channel the game
//! polls each frame. The same thread owns the read side; a second
//! thread owns the write side so a full send buffer cannot block reads.
//!
//! The client is transport-only: `Game` interprets [`ServerMessage`]s
//! and the join screen waits for [`ServerMessage::Welcome`].

use std::io::Write;
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, TrySendError, bounded, unbounded};
use tracing::{debug, info, warn};

use super::protocol::{ClientMessage, PROTOCOL_VERSION, ServerMessage};
use super::transport::{NetError, encode_frame, read_frame, sanitize_player_name, write_frame};

/// TCP connect timeout. Long enough for a slow LAN ARP, short enough
/// that a typo in the address doesn't look like a freeze.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(6);
/// Outgoing queue depth; a caller pumping faster than the socket drains
/// is a bug, so dropping on overflow is acceptable and logged.
const OUTGOING_QUEUE: usize = 256;

/// Game-thread-visible client notifications.
#[derive(Debug)]
pub enum ClientEvent {
    /// TCP connected and `Hello` sent — the welcome packet is next.
    Connected,
    /// One decoded packet from the host.
    Message(ServerMessage),
    /// Terminal state: the socket closed or never opened.
    Disconnected(String),
}

/// A connection attempt / live connection to a host.
pub struct NetClient {
    remote_addr: SocketAddr,
    name: String,
    events: Receiver<ClientEvent>,
    outgoing: Arc<Mutex<Option<Sender<Vec<u8>>>>>,
    socket: Arc<Mutex<Option<TcpStream>>>,
    stop: Arc<AtomicBool>,
    connected: Arc<AtomicBool>,
}

impl NetClient {
    /// Start connecting to `remote_addr`. Returns immediately.
    pub fn connect(remote_addr: SocketAddr, name: String) -> Self {
        let name = sanitize_player_name(&name);
        let (events_tx, events_rx) = unbounded();
        let outgoing = Arc::new(Mutex::new(None));
        let socket_slot = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let connected = Arc::new(AtomicBool::new(false));

        let thread_name = name.clone();
        let thread_outgoing = Arc::clone(&outgoing);
        let thread_socket = Arc::clone(&socket_slot);
        let thread_stop = Arc::clone(&stop);
        let thread_connected = Arc::clone(&connected);

        let _ = thread::Builder::new()
            .name("neworld-net-client".to_owned())
            .spawn(move || {
                run_client(
                    remote_addr,
                    thread_name,
                    events_tx,
                    thread_outgoing,
                    thread_socket,
                    thread_stop,
                    thread_connected,
                );
            });

        Self {
            remote_addr,
            name,
            events: events_rx,
            outgoing,
            socket: socket_slot,
            stop,
            connected,
        }
    }

    /// Address this client was created for.
    pub fn remote_addr(&self) -> SocketAddr {
        self.remote_addr
    }

    /// The sanitized name announced in `Hello`.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether the socket is currently up (handshake not necessarily
    /// complete — watch for [`ServerMessage::Welcome`] for that).
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    /// Drain every pending event without blocking.
    pub fn poll(&self) -> Vec<ClientEvent> {
        let mut out = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            out.push(event);
        }
        out
    }

    /// Send one packet. Returns `false` when the connection is not up or
    /// the outgoing queue is full.
    pub fn send(&self, message: &ClientMessage) -> bool {
        let Ok(bytes) = encode_frame(message) else {
            warn!("failed to encode outgoing client message");
            return false;
        };
        let Ok(outgoing) = self.outgoing.lock() else {
            return false;
        };
        let Some(tx) = outgoing.as_ref() else {
            return false;
        };
        match tx.try_send(bytes) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => {
                warn!("client outgoing queue full; dropping packet");
                false
            }
            Err(TrySendError::Disconnected(_)) => false,
        }
    }

    /// Tear the connection down. Idempotent.
    pub fn disconnect(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Ok(socket) = self.socket.lock()
            && let Some(socket) = socket.as_ref()
        {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

impl Drop for NetClient {
    fn drop(&mut self) {
        self.disconnect();
    }
}

#[allow(clippy::needless_pass_by_value)] // ownership moves into the thread
fn run_client(
    remote_addr: SocketAddr,
    name: String,
    events: Sender<ClientEvent>,
    outgoing: Arc<Mutex<Option<Sender<Vec<u8>>>>>,
    socket_slot: Arc<Mutex<Option<TcpStream>>>,
    stop: Arc<AtomicBool>,
    connected: Arc<AtomicBool>,
) {
    if stop.load(Ordering::Relaxed) {
        return;
    }
    let mut stream = match TcpStream::connect_timeout(&remote_addr, CONNECT_TIMEOUT) {
        Ok(stream) => stream,
        Err(err) => {
            let _ = events.send(ClientEvent::Disconnected(format!(
                "could not connect to {remote_addr}: {err}"
            )));
            return;
        }
    };
    let _ = stream.set_nodelay(true);

    if let Err(err) = write_frame(
        &mut stream,
        &ClientMessage::Hello {
            protocol: PROTOCOL_VERSION,
            name: name.clone(),
        },
    ) {
        let _ = events.send(ClientEvent::Disconnected(format!(
            "handshake failed: {err}"
        )));
        return;
    }

    let (out_tx, out_rx) = bounded::<Vec<u8>>(OUTGOING_QUEUE);
    if let Ok(mut slot) = outgoing.lock() {
        *slot = Some(out_tx);
    }
    match stream.try_clone() {
        Ok(clone) => {
            if let Ok(mut slot) = socket_slot.lock() {
                *slot = Some(clone);
            }
        }
        Err(err) => {
            let _ = events.send(ClientEvent::Disconnected(format!(
                "socket setup failed: {err}"
            )));
            return;
        }
    }
    connected.store(true, Ordering::Relaxed);
    info!(%remote_addr, %name, "connected to host");
    if events.send(ClientEvent::Connected).is_err() {
        connected.store(false, Ordering::Relaxed);
        return;
    }

    let mut writer = match stream.try_clone() {
        Ok(clone) => clone,
        Err(err) => {
            let _ = events.send(ClientEvent::Disconnected(format!(
                "socket setup failed: {err}"
            )));
            connected.store(false, Ordering::Relaxed);
            return;
        }
    };
    let writer_stop = Arc::clone(&stop);
    let _ = thread::Builder::new()
        .name("neworld-net-client-writer".to_owned())
        .spawn(move || {
            while let Ok(bytes) = out_rx.recv() {
                if writer.write_all(&bytes).is_err() {
                    break;
                }
            }
            if writer_stop.load(Ordering::Relaxed) {
                let _ = writer.shutdown(Shutdown::Both);
            }
        });

    let _ = stream.set_read_timeout(None);
    let reason = loop {
        match read_frame::<ServerMessage>(&mut stream) {
            Ok(message) => {
                if events.send(ClientEvent::Message(message)).is_err() {
                    break "game closed the client".to_owned();
                }
            }
            Err(NetError::Io(err)) => {
                break match err.kind() {
                    std::io::ErrorKind::UnexpectedEof
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted => {
                        "host closed the connection".to_owned()
                    }
                    _ => err.to_string(),
                };
            }
            Err(err) => break err.to_string(),
        }
    };

    connected.store(false, Ordering::Relaxed);
    if let Ok(mut slot) = outgoing.lock() {
        *slot = None;
    }
    let _ = stream.shutdown(Shutdown::Both);
    debug!(%remote_addr, reason, "client connection ended");
    let _ = events.send(ClientEvent::Disconnected(reason));
}
