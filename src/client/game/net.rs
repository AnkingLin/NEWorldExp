//! Multiplayer session glue — the `Game` half of LAN play.
//!
//! The transport lives in [`crate::core::net`]; this module turns its
//! messages into world/player state changes and back:
//!
//! * **Host** — opens a [`NetServer`], welcomes joiners with the seed,
//!   spawn pose, clock, block-id names and the modified-chunk list,
//!   relays chat, applies client block edits authoritatively, and
//!   broadcasts the roster (own pose + every client pose) at 10 Hz.
//! * **Client** — sends its own pose at 10 Hz, applies the host's
//!   authoritative block edits / clock / roster, and downloads chunk
//!   snapshots for chunks the host reports as modified.
//!
//! Remote bodies are smoothed with [`RemotePlayer`]'s exponential
//! interpolation so 10 Hz network updates still render as motion.
//! Rendering itself reads [`Game::remote_player_views`].
//!
//! Deliberate v1 scope: player-initiated block edits replicate, random
//! block ticks (grass spread) run independently on each peer and may
//! drift, and player inventories stay local.

use std::collections::{BTreeMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use tracing::{debug, info, warn};

use crate::core::blocks::{BlockId, BlockState};
use crate::core::game::player::GameMode;
use crate::core::math::{Eulerd, Vec3d, Vec3i};
use crate::core::net::client::{ClientEvent, NetClient};
use crate::core::net::protocol::{
    ClientMessage, PROTOCOL_VERSION, PeerInfo, Pose, ServerMessage, Welcome,
};
use crate::core::net::server::{NetServer, ServerEvent};
use crate::core::net::session::{NetHudInfo, NetRole, NetStatus, RemotePlayer};
use crate::core::net::transport::{NetError, sanitize_player_name};
use crate::core::net::{MAX_CHAT_CHARS, MAX_PLAYERS};
use crate::core::world::{ChunkData, chunk_coord};

use super::Game;

/// Pose + roster broadcast period.
const STATE_INTERVAL: Duration = Duration::from_millis(100);
/// Host clock sync period.
const TIME_SYNC_INTERVAL: Duration = Duration::from_secs(5);
/// Client chunk-request scan period.
const CHUNK_SCAN_INTERVAL: Duration = Duration::from_millis(150);
/// Cap on chunk requests in flight per scan.
const MAX_CHUNK_REQUESTS: usize = 8;
/// Give up serving a chunk snapshot after this long (terrain tile never
/// became ready), telling the client to keep its generated copy.
const SNAPSHOT_RESPONSE_TIMEOUT: Duration = Duration::from_secs(15);
/// Client-side clock drift tolerated before snapping to the host clock.
const TIME_SYNC_TOLERANCE_TICKS: u32 = 60;
/// Cap on modified chunk coords shipped in one `Welcome`. A well-used
/// world can accumulate a lot of edits; the frame itself is capped at
/// 8 MiB, and edits made after the join are announced individually
/// anyway. 200k coords ≈ 2.4 MiB on the wire.
const MAX_WELCOME_MODIFIED_CHUNKS: usize = 200_000;

/// One remote body as the renderer wants it: name + smoothed pose.
#[derive(Debug, Clone)]
pub struct RemotePlayerView {
    pub id: u64,
    pub name: String,
    pub pos: [f64; 3],
    pub heading: f64,
    pub game_mode: GameMode,
}

/// Live multiplayer session owned by [`Game`]. `None` means
/// singleplayer.
pub struct NetState {
    pub role: NetRole,
    /// This process's peer id (host = [`crate::core::net::HOST_PEER_ID`]).
    pub self_id: u64,
    pub name: String,
    pub status: NetStatus,
    /// Every *other* player, keyed by id.
    pub peers: BTreeMap<u64, RemotePlayer>,
    pub server: Option<NetServer>,
    pub client: Option<NetClient>,
    /// Client only: host canonical block id → local block id.
    mapping: Vec<BlockId>,
    /// Client only: modified chunks the host reported but we have not
    /// downloaded yet.
    pending_chunks: HashSet<Vec3i>,
    /// Client only: requests currently in flight.
    requested_chunks: HashSet<Vec3i>,
    /// Client only: chunks the host could not serve; keep local terrain.
    unavailable_chunks: HashSet<Vec3i>,
    /// Host only: snapshot requests waiting for a terrain tile.
    pending_responses: Vec<(u64, Vec3i, Instant)>,
    last_state_at: Instant,
    last_time_sync_at: Instant,
    last_chunk_scan_at: Instant,
}

impl NetState {
    fn new_host(name: String, status: NetStatus, server: NetServer) -> Self {
        Self {
            role: NetRole::Host,
            self_id: crate::core::net::HOST_PEER_ID,
            name,
            status,
            peers: BTreeMap::new(),
            server: Some(server),
            client: None,
            mapping: Vec::new(),
            pending_chunks: HashSet::new(),
            requested_chunks: HashSet::new(),
            unavailable_chunks: HashSet::new(),
            pending_responses: Vec::new(),
            last_state_at: Instant::now(),
            last_time_sync_at: Instant::now(),
            last_chunk_scan_at: Instant::now(),
        }
    }

    fn new_client(
        self_id: u64,
        name: String,
        status: NetStatus,
        client: NetClient,
        mapping: Vec<BlockId>,
        modified_chunks: impl IntoIterator<Item = Vec3i>,
    ) -> Self {
        Self {
            role: NetRole::Client,
            self_id,
            name,
            status,
            peers: BTreeMap::new(),
            server: None,
            client: Some(client),
            mapping,
            pending_chunks: modified_chunks.into_iter().collect(),
            requested_chunks: HashSet::new(),
            unavailable_chunks: HashSet::new(),
            pending_responses: Vec::new(),
            last_state_at: Instant::now(),
            last_time_sync_at: Instant::now(),
            last_chunk_scan_at: Instant::now(),
        }
    }
}

/// Build the wire pose from the local player.
fn player_pose(player: &crate::core::game::player::Player) -> Pose {
    let coord = player.coord();
    let orientation = player.orientation();
    Pose::new(
        [coord.x, coord.y, coord.z],
        orientation.heading,
        orientation.pitch,
    )
}

/// Truncate a chat line to the protocol cap (character count, not bytes).
fn truncate_chat(text: String) -> String {
    text.chars().take(MAX_CHAT_CHARS).collect()
}

impl Game {
    // ------------------------------------------------------------------
    //   Host lifecycle
    // ------------------------------------------------------------------

    /// Open this world to the LAN on `port` (0 = OS-assigned). Returns
    /// the advertised `host:port` address clients can use.
    pub fn start_lan_host(&mut self, port: u16, player_name: &str) -> Result<String, NetError> {
        if let Some(net) = &self.net {
            return Err(NetError::Protocol(format!(
                "already in a multiplayer session ({})",
                net.status.address()
            )));
        }
        let name = sanitize_player_name(player_name);
        let bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port);
        let server = NetServer::start(bind)?;
        let address = server.advertised_address().to_owned();
        self.net = Some(NetState::new_host(
            name,
            NetStatus::Hosting {
                address: address.clone(),
            },
            server,
        ));
        info!(address, "opened world to LAN");
        Ok(address)
    }

    /// Close the host session (no-op when not hosting).
    pub fn stop_lan_host(&mut self) {
        if self.net.as_ref().is_some_and(|n| n.role == NetRole::Host) {
            self.net = None;
            info!("closed LAN session");
        }
    }

    /// Whether this process is currently hosting.
    pub fn is_lan_host(&self) -> bool {
        self.net
            .as_ref()
            .is_some_and(|n| n.role == NetRole::Host && n.server.is_some())
    }

    // ------------------------------------------------------------------
    //   Client attach
    // ------------------------------------------------------------------

    /// Adopt an already-welcomed client connection: move the player to
    /// the host's spawn, sync the clock, and start replicating.
    pub fn attach_client(&mut self, client: NetClient, welcome: Welcome) -> Result<(), NetError> {
        if welcome.protocol != PROTOCOL_VERSION {
            return Err(NetError::Protocol(format!(
                "protocol mismatch: host={} client={PROTOCOL_VERSION}",
                welcome.protocol
            )));
        }
        if self.net.is_some() {
            return Err(NetError::Protocol(
                "already in a multiplayer session".to_owned(),
            ));
        }
        // The local replica must generate the host's terrain. If a stale
        // cache survived (locked directory from an earlier run), refuse
        // rather than silently playing on a different seed.
        if self.world.seed() != welcome.seed {
            return Err(NetError::Protocol(format!(
                "world seed mismatch: local={} host={}",
                self.world.seed(),
                welcome.seed
            )));
        }

        // Host canonical id → local id translation for chunk snapshots.
        let mapping: Vec<BlockId> = welcome
            .block_mapping
            .iter()
            .map(|name| self.registry.id_of(name).unwrap_or_default())
            .collect();
        let unknown_blocks = welcome
            .block_mapping
            .iter()
            .filter(|name| self.registry.id_of(name).is_none())
            .count();
        if unknown_blocks > 0 {
            warn!(
                unknown_blocks,
                "host uses block names missing from the local registry"
            );
        }

        let spawn = welcome.spawn;
        self.player
            .set_coord(Vec3d::new(spawn.pos[0], spawn.pos[1], spawn.pos[2]));
        self.player
            .set_orientation(Eulerd::new(spawn.heading, spawn.pitch, 0.0));
        self.player.set_velocity(Vec3d::new(0.0, 0.0, 0.0));
        self.daylight_cycle.set_game_time(welcome.game_time);

        // Re-centre chunk streaming around the host-provided spawn.
        let block = Vec3i::new(
            spawn.pos[0].floor() as i32,
            spawn.pos[1].floor() as i32,
            spawn.pos[2].floor() as i32,
        );
        self.range_loader.set_center(&self.world, block);

        let address = client.remote_addr().to_string();
        let self_id = welcome.player_id;
        let name = client.name().to_owned();
        let mut state = NetState::new_client(
            self_id,
            name,
            NetStatus::Online {
                role: NetRole::Client,
                address: address.clone(),
            },
            client,
            mapping,
            welcome
                .modified_chunks
                .iter()
                .map(|c| Vec3i::new(c[0], c[1], c[2])),
        );
        for peer in welcome.players {
            if peer.id != self_id {
                state.peers.insert(peer.id, RemotePlayer::new(peer));
            }
        }
        let peer_count = state.peers.len();
        self.net = Some(state);
        info!(address, peer_count, "joined LAN world");
        Ok(())
    }

    /// Close the live multiplayer session (host listener or client
    /// socket) without touching the rest of the game.
    pub fn leave_lan(&mut self) {
        if self.net.is_some() {
            self.net = None;
        }
    }

    // ------------------------------------------------------------------
    //   Per-tick pump
    // ------------------------------------------------------------------

    /// Pump networking for one simulation tick. Safe to call every tick;
    /// cheap when `net` is `None`.
    pub fn poll_net(&mut self, dt: f32) {
        if self.net.is_none() {
            return;
        }

        // Smooth remote bodies toward their last network poses.
        let step = f64::from(dt.max(0.0));
        if let Some(net) = self.net.as_mut() {
            for peer in net.peers.values_mut() {
                peer.interpolate(step);
            }
        }

        // Drain transport events before scheduling new sends, so a
        // disconnect this frame is reflected in the status immediately.
        let (server_events, client_events) = match self.net.as_ref() {
            Some(net) => (
                net.server.as_ref().map(|s| s.poll()).unwrap_or_default(),
                net.client.as_ref().map(|c| c.poll()).unwrap_or_default(),
            ),
            None => return,
        };
        for event in server_events {
            self.handle_server_event(event);
        }
        for event in client_events {
            self.handle_client_event(event);
        }

        let now = Instant::now();
        let Some((role, due_state, due_time, due_scan)) = self.net.as_ref().map(|net| {
            (
                net.role,
                now.duration_since(net.last_state_at) >= STATE_INTERVAL,
                now.duration_since(net.last_time_sync_at) >= TIME_SYNC_INTERVAL,
                now.duration_since(net.last_chunk_scan_at) >= CHUNK_SCAN_INTERVAL,
            )
        }) else {
            return;
        };
        match role {
            NetRole::Host => {
                if due_state {
                    self.broadcast_host_states();
                }
                if due_time {
                    self.broadcast_time_sync();
                }
                self.retry_pending_responses(now);
            }
            NetRole::Client => {
                if due_state {
                    self.send_client_state();
                }
                if due_scan {
                    self.request_missing_chunks();
                }
            }
        }
    }

    // ------------------------------------------------------------------
    //   Host message handling
    // ------------------------------------------------------------------

    fn handle_server_event(&mut self, event: ServerEvent) {
        match event {
            ServerEvent::PeerConnected { id, name, .. } => {
                if !self.is_lan_host() {
                    return;
                }
                let spawn = player_pose(&self.player).offset(1.5, 0.0, 0.0);
                let info = PeerInfo {
                    id,
                    name: name.clone(),
                    pose: spawn,
                    game_mode: GameMode::Survival,
                };
                if let Some(net) = self.net.as_mut() {
                    net.peers.insert(id, RemotePlayer::new(info.clone()));
                }
                self.send_welcome(id, spawn);
                // Tell the other clients about the newcomer.
                if let Some(net) = &self.net
                    && let Some(server) = &net.server
                {
                    server.broadcast_except(Some(id), &ServerMessage::PeerJoined(info));
                }
            }
            ServerEvent::PeerDisconnected { id, reason } => {
                let removed = self
                    .net
                    .as_mut()
                    .and_then(|net| net.peers.remove(&id))
                    .is_some();
                if removed {
                    debug!(id, reason, "peer left");
                    if let Some(net) = &self.net
                        && let Some(server) = &net.server
                    {
                        server.broadcast(&ServerMessage::PeerLeft { id });
                    }
                }
            }
            ServerEvent::Message { id, message } => {
                self.handle_peer_message(id, message);
            }
        }
    }

    /// Send the full world handshake to a freshly connected peer.
    fn send_welcome(&mut self, peer_id: u64, spawn: Pose) {
        let players = self.net_roster();
        let mut modified_chunks: Vec<[i32; 3]> = self
            .world
            .modified_chunks()
            .into_iter()
            .map(|c| [c.x, c.y, c.z])
            .collect();
        if modified_chunks.len() > MAX_WELCOME_MODIFIED_CHUNKS {
            warn!(
                total = modified_chunks.len(),
                kept = MAX_WELCOME_MODIFIED_CHUNKS,
                "too many modified chunks for one welcome; truncating"
            );
            modified_chunks.truncate(MAX_WELCOME_MODIFIED_CHUNKS);
        }
        let welcome = Welcome {
            protocol: PROTOCOL_VERSION,
            player_id: peer_id,
            world_name: self.world.name().to_owned(),
            seed: self.world.seed(),
            spawn,
            game_time: self.daylight_cycle.game_time(),
            players,
            modified_chunks,
            block_mapping: self.world.block_names(),
        };
        if let Some(net) = &self.net
            && let Some(server) = &net.server
        {
            server.send_to(peer_id, &ServerMessage::Welcome(welcome));
        }
    }

    fn handle_peer_message(&mut self, peer_id: u64, message: ClientMessage) {
        match message {
            ClientMessage::PlayerState { pose, game_mode } => {
                if let Some(net) = self.net.as_mut()
                    && let Some(peer) = net.peers.get_mut(&peer_id)
                {
                    peer.apply_pose(pose, game_mode);
                }
            }
            ClientMessage::Chat { text } => {
                let name = self
                    .net
                    .as_ref()
                    .and_then(|net| net.peers.get(&peer_id))
                    .map(|peer| peer.name.clone())
                    .unwrap_or_else(|| format!("player {peer_id}"));
                let text = truncate_chat(text);
                self.push_chat(format!("<{name}> {text}"));
                if let Some(net) = &self.net
                    && let Some(server) = &net.server
                {
                    server.broadcast_except(Some(peer_id), &ServerMessage::Chat { name, text });
                }
            }
            ClientMessage::BlockEdit { coord, id, state } => {
                let coord = Vec3i::new(coord[0], coord[1], coord[2]);
                let Some(block) = self.registry.id_of(&id) else {
                    debug!(%id, "peer requested unknown block; ignoring");
                    return;
                };
                // A client can edit a chunk the host currently has
                // evicted. Pull the stored copy back in so the
                // authoritative write is not silently dropped.
                let cc = chunk_coord(coord);
                if !self.world.is_loaded(cc) && self.world.has_stored_chunk(cc).unwrap_or(false) {
                    self.world.load_chunk(cc, ChunkData::default);
                }
                if self.apply_remote_block(coord, block, state)
                    && let Some(net) = &self.net
                    && let Some(server) = &net.server
                {
                    server.broadcast_except(
                        Some(peer_id),
                        &ServerMessage::BlockChanged {
                            coord: [coord.x, coord.y, coord.z],
                            id,
                            state,
                        },
                    );
                }
            }
            ClientMessage::ChunkRequest { coord } => {
                self.serve_chunk_request(peer_id, Vec3i::new(coord[0], coord[1], coord[2]));
            }
            ClientMessage::KeepAlive => {
                if let Some(net) = &self.net
                    && let Some(server) = &net.server
                {
                    server.send_to(peer_id, &ServerMessage::KeepAlive);
                }
            }
            ClientMessage::Hello { .. } => {
                // Hello is consumed by the transport handshake.
            }
        }
    }

    fn net_roster(&self) -> Vec<PeerInfo> {
        let Some(net) = &self.net else {
            return Vec::new();
        };
        let mut roster = Vec::with_capacity(net.peers.len() + 1);
        roster.push(PeerInfo {
            id: net.self_id,
            name: net.name.clone(),
            pose: player_pose(&self.player),
            game_mode: self.player.game_mode(),
        });
        for (id, peer) in &net.peers {
            roster.push(PeerInfo {
                id: *id,
                name: peer.name.clone(),
                pose: peer.target,
                game_mode: peer.game_mode,
            });
        }
        roster
    }

    fn broadcast_host_states(&mut self) {
        let players = self.net_roster();
        if let Some(net) = self.net.as_mut() {
            net.last_state_at = Instant::now();
            if let Some(server) = &net.server {
                server.broadcast(&ServerMessage::States { players });
            }
        }
    }

    fn broadcast_time_sync(&mut self) {
        let game_time = self.daylight_cycle.game_time();
        if let Some(net) = self.net.as_mut() {
            net.last_time_sync_at = Instant::now();
            if let Some(server) = &net.server {
                server.broadcast(&ServerMessage::TimeSync { game_time });
            }
        }
    }

    /// Answer (or defer) one client chunk snapshot request.
    fn serve_chunk_request(&mut self, peer_id: u64, ccoord: Vec3i) {
        if let Some(bytes) = self.world.package_chunk_canonical(ccoord) {
            self.send_chunk_snapshot(peer_id, ccoord, bytes);
            return;
        }
        // Modified chunks are normally on disk already; loading them is a
        // cheap disk hit and never blocks on terrain generation.
        match self.world.has_stored_chunk(ccoord) {
            Ok(true) => {
                self.world.load_chunk(ccoord, ChunkData::default);
                if let Some(bytes) = self.world.package_chunk_canonical(ccoord) {
                    self.send_chunk_snapshot(peer_id, ccoord, bytes);
                }
                return;
            }
            Ok(false) => {}
            Err(err) => {
                warn!(?ccoord, error = %err, "chunk store lookup failed");
            }
        }
        // Last resort: generate it if the terrain tile is already in
        // memory; otherwise ask for the tile and retry next tick.
        let tile = crate::core::game::worldgen::TerrainGenerator::tile_for_chunk(ccoord);
        if self.terrain_generator.has_tile(tile) {
            self.world
                .load_chunk(ccoord, || self.terrain_generator.build_blocks(ccoord));
            if let Some(bytes) = self.world.package_chunk_canonical(ccoord) {
                self.send_chunk_snapshot(peer_id, ccoord, bytes);
            }
        } else {
            self.terrain_generator.request_tile(tile);
            if let Some(net) = self.net.as_mut() {
                net.pending_responses
                    .push((peer_id, ccoord, Instant::now()));
            }
        }
    }

    fn retry_pending_responses(&mut self, now: Instant) {
        let Some(net) = self.net.as_mut() else {
            return;
        };
        if net.pending_responses.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut net.pending_responses);
        let mut retry = Vec::new();
        for (peer_id, ccoord, since) in pending {
            if let Some(bytes) = self.world.package_chunk_canonical(ccoord) {
                // Sending while iterating would re-borrow `net`; queue the
                // snapshot and send after the borrow ends.
                retry.push((peer_id, ccoord, Some(bytes)));
                continue;
            }
            let tile = crate::core::game::worldgen::TerrainGenerator::tile_for_chunk(ccoord);
            if self.terrain_generator.has_tile(tile) {
                self.world
                    .load_chunk(ccoord, || self.terrain_generator.build_blocks(ccoord));
                if let Some(bytes) = self.world.package_chunk_canonical(ccoord) {
                    retry.push((peer_id, ccoord, Some(bytes)));
                    continue;
                }
            }
            if now.duration_since(since) >= SNAPSHOT_RESPONSE_TIMEOUT {
                retry.push((peer_id, ccoord, None));
            } else {
                net.pending_responses.push((peer_id, ccoord, since));
            }
        }
        for (peer_id, ccoord, bytes) in retry {
            match bytes {
                Some(bytes) => self.send_chunk_snapshot(peer_id, ccoord, bytes),
                None => {
                    if let Some(server) = self.net.as_ref().and_then(|n| n.server.as_ref()) {
                        server.send_to(
                            peer_id,
                            &ServerMessage::ChunkUnavailable {
                                coord: [ccoord.x, ccoord.y, ccoord.z],
                            },
                        );
                    }
                }
            }
        }
    }

    fn send_chunk_snapshot(&self, peer_id: u64, ccoord: Vec3i, data: Vec<u8>) {
        if let Some(server) = self.net.as_ref().and_then(|n| n.server.as_ref()) {
            server.send_to(
                peer_id,
                &ServerMessage::ChunkSnapshot {
                    coord: [ccoord.x, ccoord.y, ccoord.z],
                    data,
                },
            );
        }
    }

    // ------------------------------------------------------------------
    //   Client message handling
    // ------------------------------------------------------------------

    fn send_client_state(&mut self) {
        let pose = player_pose(&self.player);
        let game_mode = self.player.game_mode();
        if let Some(net) = self.net.as_mut() {
            net.last_state_at = Instant::now();
            if let Some(client) = &net.client {
                client.send(&ClientMessage::PlayerState { pose, game_mode });
            }
        }
    }

    fn handle_client_event(&mut self, event: ClientEvent) {
        match event {
            ClientEvent::Connected => {}
            ClientEvent::Message(message) => self.handle_server_message(message),
            ClientEvent::Disconnected(reason) => {
                let Some(net) = self.net.as_mut() else {
                    return;
                };
                let role = net.role;
                let address = net.status.address().to_owned();
                warn!(%address, reason, "multiplayer connection closed");
                net.peers.clear();
                net.client = None;
                net.status = NetStatus::Disconnected {
                    role,
                    address,
                    reason,
                };
            }
        }
    }

    fn handle_server_message(&mut self, message: ServerMessage) {
        match message {
            ServerMessage::Welcome(_) => {
                // Already attached by the join screen; a second welcome is
                // a protocol error we simply ignore.
            }
            ServerMessage::PeerJoined(info) => {
                if let Some(net) = self.net.as_mut()
                    && info.id != net.self_id
                {
                    if let Some(existing) = net.peers.get_mut(&info.id) {
                        existing.apply_peer(&info);
                    } else {
                        net.peers.insert(info.id, RemotePlayer::new(info));
                    }
                }
            }
            ServerMessage::PeerLeft { id } => {
                if let Some(net) = self.net.as_mut() {
                    net.peers.remove(&id);
                }
            }
            ServerMessage::States { players } => {
                let Some(net) = self.net.as_mut() else {
                    return;
                };
                let mut seen = HashSet::with_capacity(players.len());
                for info in players {
                    if info.id == net.self_id {
                        continue;
                    }
                    seen.insert(info.id);
                    if let Some(peer) = net.peers.get_mut(&info.id) {
                        peer.apply_peer(&info);
                    } else {
                        net.peers.insert(info.id, RemotePlayer::new(info));
                    }
                }
                net.peers.retain(|id, _| seen.contains(id));
            }
            ServerMessage::BlockChanged { coord, id, state } => {
                let coord = Vec3i::new(coord[0], coord[1], coord[2]);
                let cc = chunk_coord(coord);
                if !self.world.is_loaded(cc) {
                    // Apply-when-loaded: remember the chunk so a snapshot
                    // (the host now has it resident / modified) is
                    // requested once it streams in.
                    if let Some(net) = self.net.as_mut() {
                        net.pending_chunks.insert(cc);
                        net.unavailable_chunks.remove(&cc);
                    }
                    return;
                }
                let Some(block) = self.registry.id_of(&id) else {
                    return;
                };
                self.apply_remote_block(coord, block, state);
            }
            ServerMessage::Chat { name, text } => {
                self.push_chat(format!("<{name}> {text}"));
            }
            ServerMessage::ChunkSnapshot { coord, data } => {
                let cc = Vec3i::new(coord[0], coord[1], coord[2]);
                let mapping = self
                    .net
                    .as_ref()
                    .map(|net| net.mapping.clone())
                    .unwrap_or_default();
                match self.world.install_chunk_canonical(cc, &data, &mapping) {
                    Ok(true) => {
                        if let Some(net) = self.net.as_mut() {
                            net.pending_chunks.remove(&cc);
                            net.requested_chunks.remove(&cc);
                        }
                    }
                    Ok(false) => {
                        // Chunk was evicted between request and reply.
                        // Drop the in-flight marker so it is re-requested
                        // once it streams back in.
                        if let Some(net) = self.net.as_mut() {
                            net.requested_chunks.remove(&cc);
                        }
                    }
                    Err(err) => {
                        warn!(?cc, error = %err, "chunk snapshot install failed; keeping local terrain");
                        if let Some(net) = self.net.as_mut() {
                            net.pending_chunks.remove(&cc);
                            net.requested_chunks.remove(&cc);
                            net.unavailable_chunks.insert(cc);
                        }
                    }
                }
            }
            ServerMessage::ChunkUnavailable { coord } => {
                let cc = Vec3i::new(coord[0], coord[1], coord[2]);
                if let Some(net) = self.net.as_mut() {
                    net.pending_chunks.remove(&cc);
                    net.requested_chunks.remove(&cc);
                    net.unavailable_chunks.insert(cc);
                }
            }
            ServerMessage::TimeSync { game_time } => {
                let local = self.daylight_cycle.game_time();
                let diff = (game_time as i64 - local as i64)
                    .rem_euclid(crate::core::game::daylight_cycle::DAY_TICKS as i64);
                let day = crate::core::game::daylight_cycle::DAY_TICKS as i64;
                if diff > i64::from(TIME_SYNC_TOLERANCE_TICKS)
                    && diff < day - i64::from(TIME_SYNC_TOLERANCE_TICKS)
                {
                    self.daylight_cycle.set_game_time(game_time);
                }
            }
            ServerMessage::Kicked { reason } => {
                if let Some(net) = self.net.as_mut() {
                    let role = net.role;
                    let address = net.status.address().to_owned();
                    net.peers.clear();
                    net.client = None;
                    net.status = NetStatus::Disconnected {
                        role,
                        address,
                        reason,
                    };
                }
            }
            ServerMessage::KeepAlive => {}
        }
    }

    /// Ask the host for every modified chunk that just streamed in.
    fn request_missing_chunks(&mut self) {
        let Some(net) = self.net.as_ref() else {
            return;
        };
        if net.pending_chunks.is_empty() {
            return;
        }
        // Iterate the (small) modified set rather than every loaded chunk:
        // at a high render distance the loaded set is tens of thousands of
        // entries, while pending edits are usually a few hundred at most.
        let mut requests = Vec::new();
        for cc in &net.pending_chunks {
            if requests.len() >= MAX_CHUNK_REQUESTS {
                break;
            }
            if net.requested_chunks.contains(cc)
                || net.unavailable_chunks.contains(cc)
                || !self.world.is_loaded(*cc)
            {
                continue;
            }
            requests.push(*cc);
        }
        if let Some(net) = self.net.as_mut() {
            net.last_chunk_scan_at = Instant::now();
            let Some(client) = &net.client else {
                return;
            };
            for cc in requests {
                if client.send(&ClientMessage::ChunkRequest {
                    coord: [cc.x, cc.y, cc.z],
                }) {
                    net.requested_chunks.insert(cc);
                }
            }
        }
    }

    // ------------------------------------------------------------------
    //   World / chat replication
    // ------------------------------------------------------------------

    /// Apply a block write that came from the network. Returns whether
    /// the target chunk was loaded (and the write went through).
    fn apply_remote_block(&mut self, coord: Vec3i, id: BlockId, state: u16) -> bool {
        if !self.world.is_loaded(chunk_coord(coord)) {
            return false;
        }
        crate::core::game::block_update::set_block_with_state(
            &self.world,
            &mut self.block_update_queue,
            &self.base_blocks,
            &self.registry,
            coord,
            id,
            BlockState::new(state),
            true,
        );
        true
    }

    /// Replicate a local break/place to the other players.
    pub(crate) fn note_local_block_edit(&mut self, coord: Vec3i, id: BlockId, state: u16) {
        let Some(net) = self.net.as_ref() else {
            return;
        };
        if !net.status.is_online() {
            return;
        }
        let name = self.registry.get(id).name.to_string();
        let role = net.role;
        match role {
            NetRole::Host => {
                if let Some(server) = &net.server {
                    server.broadcast(&ServerMessage::BlockChanged {
                        coord: [coord.x, coord.y, coord.z],
                        id: name,
                        state,
                    });
                }
            }
            NetRole::Client => {
                if let Some(client) = &net.client {
                    client.send(&ClientMessage::BlockEdit {
                        coord: [coord.x, coord.y, coord.z],
                        id: name,
                        state,
                    });
                }
            }
        }
    }

    /// Route one plain (non-command) chat line through multiplayer.
    /// Returns `true` when the session displayed/published it, `false`
    /// for the singleplayer echo path.
    pub(crate) fn submit_multiplayer_chat(&mut self, line: String) -> bool {
        let Some(net) = self.net.as_ref() else {
            return false;
        };
        if !net.status.is_online() {
            return false;
        }
        let name = net.name.clone();
        let role = net.role;
        let text = truncate_chat(line);
        self.push_chat(format!("<{name}> {text}"));
        match role {
            NetRole::Host => {
                if let Some(server) = self.net.as_ref().and_then(|n| n.server.as_ref()) {
                    server.broadcast(&ServerMessage::Chat { name, text });
                }
            }
            NetRole::Client => {
                if let Some(client) = self.net.as_ref().and_then(|n| n.client.as_ref()) {
                    client.send(&ClientMessage::Chat { text });
                }
            }
        }
        true
    }

    // ------------------------------------------------------------------
    //   UI snapshots
    // ------------------------------------------------------------------

    /// Status snapshot for the HUD / pause menu. `None` in singleplayer.
    pub fn net_hud_info(&self) -> Option<NetHudInfo> {
        let net = self.net.as_ref()?;
        let connected = match &net.status {
            NetStatus::Hosting { .. } | NetStatus::Online { .. } => true,
            NetStatus::Connecting { .. } | NetStatus::Disconnected { .. } => false,
        };
        let disconnected = match &net.status {
            NetStatus::Disconnected { reason, .. } => Some(reason.clone()),
            _ => None,
        };
        let players: Vec<String> = net.peers.values().map(|p| p.name.clone()).collect();
        Some(NetHudInfo {
            role: net.role,
            address: net.status.address().to_owned(),
            connected,
            disconnected,
            self_name: net.name.clone(),
            player_count: players.len() + 1,
            players,
            max_players: MAX_PLAYERS,
        })
    }

    /// Remote bodies for the 3D pass / nametags, smoothed display pose.
    pub fn remote_player_views(&self) -> Vec<RemotePlayerView> {
        let Some(net) = &self.net else {
            return Vec::new();
        };
        net.peers
            .values()
            .map(|peer| RemotePlayerView {
                id: peer.id,
                name: peer.name.clone(),
                pos: peer.display.pos,
                heading: peer.display.heading,
                game_mode: peer.game_mode,
            })
            .collect()
    }

    /// Number of connected remote players (host or client side).
    pub fn net_peer_count(&self) -> usize {
        self.net.as_ref().map_or(0, |net| net.peers.len())
    }
}
