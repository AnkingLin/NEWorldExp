//! LAN multiplayer: wire protocol, TCP transport, and shared session
//! types.
//!
//! The split mirrors the crate's core/client rule: everything here is
//! headless and GPU-free, so a future dedicated server can link this
//! module without the renderer.
//!
//! * [`protocol`] — versioned bincode message definitions.
//! * [`transport`] — framing, address parsing, errors.
//! * [`server`] — threaded TCP listener used by the hosting player.
//! * [`client`] — threaded TCP connector used by joining players.
//! * [`session`] — remote-player interpolation + UI status snapshots.

pub mod client;
pub mod protocol;
pub mod server;
pub mod session;
pub mod transport;

/// Directory-name prefix for the local cache a joining client creates
/// under `<worlds_root>/worlds/`. These are throwaway replicas of the
/// host's world: they are deleted and rebuilt on every join and hidden
/// from the singleplayer world list.
pub const CLIENT_WORLD_PREFIX: &str = "mpcache_";

pub use client::{ClientEvent, NetClient};
pub use protocol::{
    ClientMessage, DEFAULT_PORT, FIRST_CLIENT_PEER_ID, HOST_PEER_ID, MAX_CHAT_CHARS,
    MAX_NAME_CHARS, MAX_PLAYERS, PROTOCOL_VERSION, PeerInfo, Pose, ServerMessage, Welcome,
};
pub use server::{NetServer, ServerEvent};
pub use session::{NetHudInfo, NetRole, NetStatus, RemotePlayer, lerp_angle, wrap_angle};
pub use transport::{NetError, parse_address, sanitize_player_name};
