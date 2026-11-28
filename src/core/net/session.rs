//! Session-side types shared by the host and the joining client:
//! remote-player interpolation state and the status snapshot the HUD
//! renders.
//!
//! These types contain no sockets and no world access, which keeps them
//! cheap to unit-test and lets the render/UI layers depend on them
//! without pulling in transport details.

use std::time::Instant;

use super::protocol::{PeerInfo, Pose};
use crate::core::game::player::GameMode;

/// Distance beyond which a remote pose is snapped instead of smoothed.
/// Covers respawns and teleport commands without a long visible glide.
const SNAP_DISTANCE: f64 = 6.0;

/// Exponential smoothing rate for remote positions, in units of
/// `1/seconds`. At 30 Hz this closes roughly 40 % of the gap per tick.
const SMOOTHING_RATE: f64 = 16.0;

/// Which side of a session this process is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetRole {
    Host,
    Client,
}

/// Lifecycle of the local multiplayer session, surfaced to the UI.
#[derive(Debug, Clone, PartialEq)]
pub enum NetStatus {
    /// Client, TCP connecting / waiting for the welcome packet.
    Connecting { address: String },
    /// Listener is up; clients may join.
    Hosting { address: String },
    /// Session is up (host or joined client).
    Online { role: NetRole, address: String },
    /// The connection ended / was never established.
    Disconnected {
        role: NetRole,
        address: String,
        reason: String,
    },
}

impl NetStatus {
    /// Address users can share / connect to.
    pub fn address(&self) -> &str {
        match self {
            Self::Connecting { address }
            | Self::Hosting { address }
            | Self::Online { address, .. }
            | Self::Disconnected { address, .. } => address,
        }
    }

    /// Role that owns this status.
    pub fn role(&self) -> NetRole {
        match self {
            Self::Connecting { .. } | Self::Hosting { .. } => NetRole::Host,
            Self::Online { role, .. } | Self::Disconnected { role, .. } => *role,
        }
    }

    /// True while packets can flow.
    pub fn is_online(&self) -> bool {
        matches!(self, Self::Online { .. } | Self::Hosting { .. })
    }
}

/// One remote player as seen by the local process, with the smoothed
/// display pose the renderer uses.
#[derive(Debug, Clone)]
pub struct RemotePlayer {
    pub id: u64,
    pub name: String,
    /// Latest pose received from the network.
    pub target: Pose,
    /// Smoothed pose the renderer reads.
    pub display: Pose,
    pub game_mode: GameMode,
    /// Wall-clock time of the last update (for future timeout handling).
    pub last_update: Instant,
}

impl RemotePlayer {
    pub fn new(info: PeerInfo) -> Self {
        Self {
            id: info.id,
            name: info.name,
            target: info.pose,
            display: info.pose,
            game_mode: info.game_mode,
            last_update: Instant::now(),
        }
    }

    /// Replace the network target from a roster entry.
    pub fn apply_peer(&mut self, info: &PeerInfo) {
        self.target = info.pose;
        self.game_mode = info.game_mode;
        self.last_update = Instant::now();
    }

    /// Replace the network target from a raw pose.
    pub fn apply_pose(&mut self, pose: Pose, game_mode: GameMode) {
        self.target = pose;
        self.game_mode = game_mode;
        self.last_update = Instant::now();
    }

    /// Move `display` toward `target` by an exponential step.
    ///
    /// Large jumps (respawn, teleport) snap so players never see a
    /// remote body fly across the map. Heading interpolates along the
    /// shortest angular path.
    pub fn interpolate(&mut self, dt: f64) {
        if dt <= 0.0 {
            return;
        }
        let dx = self.target.pos[0] - self.display.pos[0];
        let dy = self.target.pos[1] - self.display.pos[1];
        let dz = self.target.pos[2] - self.display.pos[2];
        if dx * dx + dy * dy + dz * dz > SNAP_DISTANCE * SNAP_DISTANCE {
            self.display = self.target;
            return;
        }
        let t = 1.0 - (-SMOOTHING_RATE * dt).exp();
        self.display.pos[0] += dx * t;
        self.display.pos[1] += dy * t;
        self.display.pos[2] += dz * t;
        self.display.heading = lerp_angle(self.display.heading, self.target.heading, t);
        self.display.pitch += (self.target.pitch - self.display.pitch) * t;
    }

    /// Eye position of the smoothed pose — nametag / camera-facing
    /// anchor.
    pub fn eye_position(&self) -> [f64; 3] {
        [
            self.display.pos[0],
            self.display.pos[1] + 1.6,
            self.display.pos[2],
        ]
    }
}

/// Wrap `angle` into `[-π, π]`.
pub fn wrap_angle(angle: f64) -> f64 {
    let two_pi = std::f64::consts::TAU;
    angle - (angle / two_pi).round() * two_pi
}

/// Interpolate between two angles along the shortest path. `t = 0`
/// returns `a`, `t = 1` returns `b`.
pub fn lerp_angle(a: f64, b: f64, t: f64) -> f64 {
    a + wrap_angle(b - a) * t.clamp(0.0, 1.0)
}

/// Snapshot of the local session for the HUD / pause menu.
#[derive(Debug, Clone, PartialEq)]
pub struct NetHudInfo {
    pub role: NetRole,
    pub address: String,
    /// Packets can flow right now.
    pub connected: bool,
    /// Set when a previously-online session dropped.
    pub disconnected: Option<String>,
    pub self_name: String,
    /// Remote player names, self excluded, sorted by id.
    pub players: Vec<String>,
    /// Total players including self.
    pub player_count: usize,
    pub max_players: usize,
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact wrapped values and zero-delta cases
mod tests {
    use super::*;

    #[test]
    fn wrap_angle_folds_into_negative_pi_positive_pi() {
        let pi = std::f64::consts::PI;
        assert!((wrap_angle(0.0) - 0.0).abs() < 1e-12);
        assert!((wrap_angle(3.0 * pi) - (-pi)).abs() < 1e-12);
        assert!((wrap_angle(-3.0 * pi) - pi).abs() < 1e-12);
        assert!(wrap_angle(100.0).abs() <= pi + 1e-12);
    }

    #[test]
    fn lerp_angle_takes_shortest_path_across_wrap() {
        let pi = std::f64::consts::PI;
        // From +170° to -170° the short way is +20°, not -340°.
        let a = 170.0_f64.to_radians();
        let b = -170.0_f64.to_radians();
        let mid = lerp_angle(a, b, 0.5);
        assert!((mid.abs() - pi).abs() < 1e-9, "mid = {mid}");
    }

    fn peer(id: u64, x: f64) -> PeerInfo {
        PeerInfo {
            id,
            name: format!("p{id}"),
            pose: Pose::new([x, 64.0, 0.0], 0.0, 0.0),
            game_mode: GameMode::Survival,
        }
    }

    #[test]
    fn remote_player_snaps_on_large_jump() {
        let mut p = RemotePlayer::new(peer(2, 0.0));
        p.apply_pose(Pose::new([100.0, 70.0, 0.0], 0.0, 0.0), GameMode::Survival);
        p.interpolate(1.0 / 30.0);
        assert_eq!(p.display.pos, [100.0, 70.0, 0.0]);
    }

    #[test]
    fn remote_player_smooths_small_motion() {
        let mut p = RemotePlayer::new(peer(2, 0.0));
        p.apply_pose(Pose::new([1.0, 64.0, 0.0], 0.5, 0.0), GameMode::Creative);
        p.interpolate(1.0 / 30.0);
        let x = p.display.pos[0];
        assert!(x > 0.0 && x < 1.0, "display x should be between, got {x}");
        assert!((p.display.heading - 0.5).abs() > 1e-6);
        assert_eq!(p.game_mode, GameMode::Creative);
    }
}
