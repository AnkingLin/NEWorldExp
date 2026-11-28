//! Wire protocol for LAN multiplayer.
//!
//! Every packet is a serde value encoded with bincode 2's standard
//! configuration and framed by a 4-byte little-endian length prefix
//! (see [`super::transport`]). The protocol is versioned as a whole:
//! [`PROTOCOL_VERSION`] is exchanged in the `Hello` / `Welcome`
//! handshake and both sides refuse to run against a mismatch, because
//! bincode does not carry field names or schema — an old peer decoding
//! a new message would happily produce garbage.
//!
//! ## Topology
//!
//! The host owns the authoritative world: it seeds every client with
//! [`Welcome`], streams block edits and the list of already-modified
//! chunks, and relays chat between peers. Clients simulate their own
//! player locally (movement feel must not depend on RTT) and send
//! [`ClientMessage::PlayerState`] snapshots at ~10 Hz. Block edits are
//! optimistic locally and echoed back authoritatively by the host.
//!
//! Blocks travel by *internal name* rather than id: ids are only
//! meaningful inside one world's canonical mapping (see
//! [`crate::core::world::metadata`]), while names survive between
//! registries that register blocks in a different order.

use serde::{Deserialize, Serialize};

use crate::core::game::player::GameMode;

/// Version of the complete wire protocol. Bump on any message-shape
/// change; there is no negotiation / downgrade path.
pub const PROTOCOL_VERSION: u16 = 1;

/// Default TCP port hosted worlds listen on.
pub const DEFAULT_PORT: u16 = 25764;

/// Reserved peer id of the hosting player.
pub const HOST_PEER_ID: u64 = 1;

/// First id handed out to a connecting client.
pub const FIRST_CLIENT_PEER_ID: u64 = 2;

/// Hard cap on a single encoded frame. Chunk snapshots are the largest
/// legal packet (~5–20 KiB compressed); 8 MiB leaves headroom without
/// letting a malicious peer make us allocate unbounded memory.
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;

/// Maximum number of characters kept from a player-supplied name.
pub const MAX_NAME_CHARS: usize = 24;

/// Maximum number of characters kept from one chat line.
pub const MAX_CHAT_CHARS: usize = 256;

/// Maximum number of simultaneously connected players (host included).
pub const MAX_PLAYERS: usize = 16;

/// Position + orientation of one player. Units match the simulation:
/// blocks for `pos`, radians for `heading` / `pitch`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Pose {
    pub pos: [f64; 3],
    pub heading: f64,
    pub pitch: f64,
}

impl Pose {
    pub const fn new(pos: [f64; 3], heading: f64, pitch: f64) -> Self {
        Self {
            pos,
            heading,
            pitch,
        }
    }

    /// A pose offset by `(dx, dy, dz)` — used to place a joining player
    /// a step away from the host instead of exactly inside them.
    pub fn offset(&self, dx: f64, dy: f64, dz: f64) -> Self {
        let mut pose = *self;
        pose.pos[0] += dx;
        pose.pos[1] += dy;
        pose.pos[2] += dz;
        pose
    }
}

impl Default for Pose {
    fn default() -> Self {
        Self::new([0.0, 128.0, 0.0], 0.0, 0.0)
    }
}

/// Public description of one player, used in the welcome packet and in
/// the periodic `States` roster broadcast.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerInfo {
    pub id: u64,
    pub name: String,
    pub pose: Pose,
    pub game_mode: GameMode,
}

/// Everything a client needs to build a local replica of the host's
/// world and start playing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Welcome {
    /// Host's [`PROTOCOL_VERSION`]; the client rejects a mismatch.
    pub protocol: u16,
    /// Peer id the host assigned to this client.
    pub player_id: u64,
    /// Display name of the world being hosted.
    pub world_name: String,
    /// Terrain-generation seed. Clients generate identical base terrain
    /// from it; pre-existing edits arrive through
    /// [`Self::modified_chunks`].
    pub seed: u32,
    /// Spawn pose for the joining player.
    pub spawn: Pose,
    /// Host's in-game clock, in sim ticks.
    pub game_time: u32,
    /// Every player currently connected, including the host.
    pub players: Vec<PeerInfo>,
    /// Chunk coords whose contents differ from pure terrain generation.
    /// The client requests a snapshot for each one it loads.
    pub modified_chunks: Vec<[i32; 3]>,
    /// Host's canonical block mapping (`canonical index → internal
    /// name`), used to translate chunk snapshots into the client's own
    /// id space.
    pub block_mapping: Vec<String>,
}

/// Client → server packets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ClientMessage {
    /// First packet on every connection. `protocol` is validated
    /// before any other message is accepted.
    Hello { protocol: u16, name: String },
    /// Periodic player pose snapshot.
    PlayerState { pose: Pose, game_mode: GameMode },
    /// Request to write a block (host validates and broadcasts).
    BlockEdit {
        coord: [i32; 3],
        id: String,
        state: u16,
    },
    /// Plain chat line (slash commands stay local and are never sent).
    Chat { text: String },
    /// Ask the host for the canonical contents of one modified chunk.
    ChunkRequest { coord: [i32; 3] },
    /// Liveness marker; the server answers with `ServerMessage::KeepAlive`.
    KeepAlive,
}

/// Server → client packets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ServerMessage {
    /// Handshake response; must be the first message a client accepts.
    Welcome(Welcome),
    /// A peer joined. Carries the full roster entry.
    PeerJoined(PeerInfo),
    /// A peer left (disconnect or kick).
    PeerLeft { id: u64 },
    /// Full roster of player poses, broadcast at ~10 Hz.
    States { players: Vec<PeerInfo> },
    /// Authoritative block change. Sent to every other peer.
    BlockChanged {
        coord: [i32; 3],
        id: String,
        state: u16,
    },
    /// Relayed chat line.
    Chat { name: String, text: String },
    /// Canonical (host-mapping) chunk bytes, as produced by
    /// `ChunkData::package_to`.
    ChunkSnapshot { coord: [i32; 3], data: Vec<u8> },
    /// The host cannot serve this snapshot (chunk not stored / not
    /// generated yet). The client keeps its locally generated chunk.
    ChunkUnavailable { coord: [i32; 3] },
    /// Host clock correction.
    TimeSync { game_time: u32 },
    /// The host refused the connection during the handshake.
    Kicked { reason: String },
    /// Reply to [`ClientMessage::KeepAlive`].
    KeepAlive,
}
