//! TCP server half of LAN multiplayer.
//!
//! [`NetServer`] is deliberately world-agnostic: it accepts connections,
//! performs the `Hello` handshake, and turns sockets into two channels —
//! [`ServerEvent`]s flowing to the game thread, and [`ServerMessage`]
//! packets flowing out through [`NetServer::send_to`] /
//! [`NetServer::broadcast`]. Everything that needs world knowledge
//! (welcome packets, block validation, chunk snapshots) is answered by
//! the hosting `Game`.
//!
//! Threading model, per peer:
//!
//! * **reader thread** — blocks on length-prefixed frames, forwards
//!   decoded [`ClientMessage`]s to the event channel;
//! * **writer thread** — blocks on a bounded outgoing queue, writes
//!   whole frames.
//!
//! The accept loop runs its own thread with a non-blocking listener and
//! a short poll sleep so [`Drop`] can stop it without the
//! connect-to-self trick. Dropping the server shuts every socket down,
//! which unblocks the peer threads; they are detached and simply exit.

use std::collections::HashMap;
use std::io::Write;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, TrySendError, bounded, unbounded};
use tracing::{debug, info, warn};

use super::protocol::{
    ClientMessage, FIRST_CLIENT_PEER_ID, MAX_PLAYERS, PROTOCOL_VERSION, ServerMessage,
};
use super::transport::{
    NetError, advertised_address, encode_frame, read_frame, sanitize_player_name, write_frame,
};

/// How long the reader waits for the `Hello` packet before giving up.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// Sleep between non-blocking `accept` polls.
const ACCEPT_POLL: Duration = Duration::from_millis(20);
/// Per-peer outgoing queue depth. A peer that falls this far behind is
/// considered stuck and gets disconnected instead of growing memory.
const OUTGOING_QUEUE: usize = 1024;

/// Game-thread-visible server notifications.
#[derive(Debug)]
pub enum ServerEvent {
    /// A peer completed the handshake. The host should answer with
    /// [`ServerMessage::Welcome`] (through [`NetServer::send_to`]).
    PeerConnected {
        id: u64,
        name: String,
        address: String,
    },
    /// A peer socket closed or failed.
    PeerDisconnected { id: u64, reason: String },
    /// A decoded packet from a connected peer.
    Message { id: u64, message: ClientMessage },
}

struct PeerHandle {
    name: String,
    outgoing: Sender<Vec<u8>>,
}

/// Shared state handed to the per-connection threads.
#[derive(Clone)]
struct PeerContext {
    peers: Arc<Mutex<HashMap<u64, PeerHandle>>>,
    sockets: Arc<Mutex<HashMap<u64, TcpStream>>>,
    events: Sender<ServerEvent>,
    stop: Arc<AtomicBool>,
    next_id: Arc<AtomicU64>,
    /// Maximum number of *clients* (the hosting player is not a peer).
    capacity: usize,
}

/// A running TCP listener. Dropping it closes every connection.
pub struct NetServer {
    local_addr: SocketAddr,
    advertised_addr: String,
    peers: Arc<Mutex<HashMap<u64, PeerHandle>>>,
    sockets: Arc<Mutex<HashMap<u64, TcpStream>>>,
    events: Receiver<ServerEvent>,
    stop: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
}

impl NetServer {
    /// Bind a listener on `bind` (usually `0.0.0.0:port`).
    pub fn start(bind: SocketAddr) -> Result<Self, NetError> {
        Self::start_with_capacity(bind, MAX_PLAYERS)
    }

    /// Bind a listener with an explicit player cap (host included).
    pub fn start_with_capacity(bind: SocketAddr, max_players: usize) -> Result<Self, NetError> {
        let listener = TcpListener::bind(bind)?;
        listener.set_nonblocking(true)?;
        let local_addr = listener.local_addr()?;
        let advertised_addr = advertised_address(local_addr);

        let peers: Arc<Mutex<HashMap<u64, PeerHandle>>> = Arc::new(Mutex::new(HashMap::new()));
        let sockets: Arc<Mutex<HashMap<u64, TcpStream>>> = Arc::new(Mutex::new(HashMap::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let next_id = Arc::new(AtomicU64::new(FIRST_CLIENT_PEER_ID));
        let (events_tx, events_rx) = unbounded();

        let ctx = PeerContext {
            peers: Arc::clone(&peers),
            sockets: Arc::clone(&sockets),
            events: events_tx,
            stop: Arc::clone(&stop),
            next_id,
            capacity: max_players.max(1).saturating_sub(1),
        };

        let accept_thread = thread::Builder::new()
            .name("neworld-net-accept".to_owned())
            .spawn(move || accept_loop(listener, ctx))
            .map_err(NetError::Io)?;

        info!(%advertised_addr, "LAN server listening");
        Ok(Self {
            local_addr,
            advertised_addr,
            peers,
            sockets,
            events: events_rx,
            stop,
            accept_thread: Some(accept_thread),
        })
    }

    /// Address the listener is actually bound to.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Address shown to the user ("192.168.1.7:25764").
    pub fn advertised_address(&self) -> &str {
        &self.advertised_addr
    }

    /// Drain every pending event without blocking.
    pub fn poll(&self) -> Vec<ServerEvent> {
        let mut out = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            out.push(event);
        }
        out
    }

    /// Number of handshaken peers (the host is not a peer here).
    pub fn peer_count(&self) -> usize {
        self.peers.lock().map(|p| p.len()).unwrap_or(0)
    }

    /// `(id, name)` for every connected peer, ordered by id.
    pub fn peer_list(&self) -> Vec<(u64, String)> {
        let Ok(peers) = self.peers.lock() else {
            return Vec::new();
        };
        let mut list: Vec<(u64, String)> = peers
            .iter()
            .map(|(id, peer)| (*id, peer.name.clone()))
            .collect();
        list.sort_unstable_by_key(|(id, _)| *id);
        list
    }

    /// Send one packet to one peer. Returns `false` when the peer is gone
    /// or its outgoing queue is full (the latter also shuts the socket
    /// down so the game thread learns about it next frame).
    pub fn send_to(&self, id: u64, message: &ServerMessage) -> bool {
        let Ok(bytes) = encode_frame(message) else {
            warn!(id, "failed to encode outgoing server message");
            return false;
        };
        self.send_bytes(id, bytes)
    }

    /// Send one packet to every connected peer, encoding it once.
    pub fn broadcast(&self, message: &ServerMessage) {
        self.broadcast_except(None, message);
    }

    /// Send one packet to every peer except `skip`.
    pub fn broadcast_except(&self, skip: Option<u64>, message: &ServerMessage) {
        let Ok(bytes) = encode_frame(message) else {
            warn!("failed to encode broadcast server message");
            return;
        };
        let Ok(peers) = self.peers.lock() else {
            return;
        };
        let mut stuck = Vec::new();
        for (id, peer) in peers.iter() {
            if Some(*id) == skip {
                continue;
            }
            if let Err(TrySendError::Full(_)) = peer.outgoing.try_send(bytes.clone()) {
                stuck.push(*id);
            }
        }
        drop(peers);
        for id in stuck {
            warn!(id, "peer outgoing queue full; disconnecting");
            self.shutdown_peer(id);
        }
    }

    fn send_bytes(&self, id: u64, bytes: Vec<u8>) -> bool {
        let Ok(peers) = self.peers.lock() else {
            return false;
        };
        let Some(peer) = peers.get(&id) else {
            return false;
        };
        match peer.outgoing.try_send(bytes) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => {
                drop(peers);
                warn!(id, "peer outgoing queue full; disconnecting");
                self.shutdown_peer(id);
                false
            }
            Err(TrySendError::Disconnected(_)) => false,
        }
    }

    /// Tear one peer's socket down. The reader thread reacts by emitting
    /// [`ServerEvent::PeerDisconnected`].
    pub fn shutdown_peer(&self, id: u64) {
        if let Ok(sockets) = self.sockets.lock()
            && let Some(socket) = sockets.get(&id)
        {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

impl Drop for NetServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Ok(sockets) = self.sockets.lock() {
            for socket in sockets.values() {
                let _ = socket.shutdown(Shutdown::Both);
            }
        }
        // Join the accept loop *before* clearing the peer map: the loop
        // takes that lock on every connection, so clearing first could
        // deadlock if it is mid-accept.
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
        if let Ok(mut peers) = self.peers.lock() {
            peers.clear();
        }
        if let Ok(mut sockets) = self.sockets.lock() {
            sockets.clear();
        }
        info!("LAN server stopped");
    }
}

fn accept_loop(listener: TcpListener, ctx: PeerContext) {
    while !ctx.stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, remote)) => {
                if ctx.stop.load(Ordering::Relaxed) {
                    let _ = stream.shutdown(Shutdown::Both);
                    break;
                }
                let ctx = ctx.clone();
                if let Err(err) = thread::Builder::new()
                    .name("neworld-net-peer".to_owned())
                    .spawn(move || handle_connection(stream, remote, ctx))
                {
                    warn!(error = %err, "failed to spawn peer thread");
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(ACCEPT_POLL);
            }
            Err(err) => {
                debug!(error = %err, "accept failed");
                thread::sleep(ACCEPT_POLL);
            }
        }
    }
    debug!("accept loop exited");
}

fn handle_connection(stream: TcpStream, remote: SocketAddr, ctx: PeerContext) {
    // Sockets accepted from a non-blocking listener inherit that mode on
    // Windows (`WSAEWOULDBLOCK` from every read otherwise); force the
    // per-peer socket back to blocking before the handshake.
    if let Err(err) = stream.set_nonblocking(false) {
        debug!(%remote, error = %err, "failed to set accepted socket blocking");
        let _ = stream.shutdown(Shutdown::Both);
        return;
    }
    let _ = stream.set_nodelay(true);
    let mut reader = match stream.try_clone() {
        Ok(s) => s,
        Err(err) => {
            debug!(error = %err, "peer socket clone failed");
            return;
        }
    };
    let _ = reader.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
    let handshake = read_frame::<ClientMessage>(&mut reader);

    let (protocol, raw_name) = match handshake {
        Ok(ClientMessage::Hello { protocol, name }) => (protocol, name),
        Ok(other) => {
            debug!(%remote, message = ?other, "expected Hello, closing");
            let _ = write_frame(
                &mut reader,
                &ServerMessage::Kicked {
                    reason: "expected Hello packet".to_owned(),
                },
            );
            let _ = reader.shutdown(Shutdown::Both);
            return;
        }
        Err(err) => {
            debug!(%remote, error = %err, "handshake failed");
            let _ = reader.shutdown(Shutdown::Both);
            return;
        }
    };

    if protocol != PROTOCOL_VERSION {
        let reason = format!("protocol mismatch: host={PROTOCOL_VERSION} client={protocol}");
        let _ = write_frame(&mut reader, &ServerMessage::Kicked { reason });
        let _ = reader.shutdown(Shutdown::Both);
        return;
    }

    let room = ctx
        .peers
        .lock()
        .map(|p| p.len() < ctx.capacity)
        .unwrap_or(false);
    if !room {
        let reason = format!(
            "server is full ({} players)",
            ctx.capacity.saturating_add(1)
        );
        let _ = write_frame(&mut reader, &ServerMessage::Kicked { reason });
        let _ = reader.shutdown(Shutdown::Both);
        return;
    }

    let id = ctx.next_id.fetch_add(1, Ordering::Relaxed);
    let name = sanitize_player_name(&raw_name);
    let (out_tx, out_rx) = bounded::<Vec<u8>>(OUTGOING_QUEUE);

    {
        let Ok(mut peers) = ctx.peers.lock() else {
            return;
        };
        if peers.len() >= ctx.capacity {
            drop(peers);
            let _ = write_frame(
                &mut reader,
                &ServerMessage::Kicked {
                    reason: "server is full".to_owned(),
                },
            );
            let _ = reader.shutdown(Shutdown::Both);
            return;
        }
        peers.insert(
            id,
            PeerHandle {
                name: name.clone(),
                outgoing: out_tx,
            },
        );
    }
    match reader.try_clone() {
        Ok(socket) => {
            if let Ok(mut sockets) = ctx.sockets.lock() {
                sockets.insert(id, socket);
            }
        }
        Err(err) => {
            debug!(error = %err, "peer shutdown handle clone failed");
        }
    }

    info!(id, %remote, %name, "peer connected");
    let _ = ctx.events.send(ServerEvent::PeerConnected {
        id,
        name,
        address: remote.to_string(),
    });

    // Writer thread owns its own socket clone; the reader keeps the
    // original. Dropping both closes the peer after the shutdown below.
    let mut writer = match stream.try_clone() {
        Ok(s) => s,
        Err(err) => {
            debug!(error = %err, "peer write clone failed");
            let _ = reader.shutdown(Shutdown::Both);
            return;
        }
    };
    let _ = thread::Builder::new()
        .name("neworld-net-writer".to_owned())
        .spawn(move || {
            while let Ok(bytes) = out_rx.recv() {
                if writer.write_all(&bytes).is_err() {
                    break;
                }
            }
            // The reader thread notices the closed socket and emits the
            // single PeerDisconnected event; nothing to do here.
        });

    let _ = reader.set_read_timeout(None);
    let reason = loop {
        match read_frame::<ClientMessage>(&mut reader) {
            Ok(message) => {
                if ctx
                    .events
                    .send(ServerEvent::Message { id, message })
                    .is_err()
                {
                    break "game thread gone".to_owned();
                }
            }
            Err(NetError::Io(err)) => {
                break match err.kind() {
                    std::io::ErrorKind::UnexpectedEof
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted => "connection closed".to_owned(),
                    _ => err.to_string(),
                };
            }
            Err(err) => break err.to_string(),
        }
    };

    if let Ok(mut peers) = ctx.peers.lock() {
        peers.remove(&id);
    }
    if let Ok(mut sockets) = ctx.sockets.lock() {
        sockets.remove(&id);
    }
    let _ = reader.shutdown(Shutdown::Both);
    let _ = ctx
        .events
        .send(ServerEvent::PeerDisconnected { id, reason });
    info!(id, "peer disconnected");
}
