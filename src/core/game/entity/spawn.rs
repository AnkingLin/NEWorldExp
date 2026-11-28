//! Animal spawning policy.
//!
//! Every [`SPAWN_INTERVAL_SECS`] the spawner tries to place a small herd of
//! pigs on grass columns in a ring around the player. The scan is
//! deliberately simple — no biome table, no light-level check:
//!
//! 1. Pick a random x/z within `[min_radius, max_radius)` of the player.
//! 2. Scan that column top-down through the *loaded* chunks until the first
//!    solid block.
//! 3. Accept it only if the surface is grass and the two blocks above it are
//!    non-solid and neither water nor lava.
//!
//! A failed candidate (unloaded chunk, tree canopy, beach, ocean) simply
//! consumes one of [`SPAWN_ATTEMPTS`] and the next interval tries again.
//! The automatic spawner stops at [`MAX_SPAWNED_ANIMALS`]; the entity
//! manager reaps animals that wander past `ENTITY_DESPAWN_DISTANCE`, which
//! frees the budget again.
//!
//! The radius follows the configured render distance so a tiny load window
//! doesn't spawn animals into unloaded air. Normal play (the config clamps
//! render distance to at least 4 chunks) gets a 16–40 block ring — close
//! enough to find, far enough not to pop into existence in front of the
//! player. The compact-window branch below only matters to synthetic tests.

use std::f64::consts::TAU;

use super::rng::Rng;
use super::{EntityKind, EntityManager};
use crate::core::blocks::BlockRegistry;
use crate::core::game::base_blocks::BaseBlocks;
use crate::core::game::player::BlockView;
use crate::core::math::{Vec3d, Vec3i};

/// Ambient population cap enforced by the automatic spawner. A dozen pigs
/// is plenty of ambient life, and the cap bounds the per-tick physics cost
/// (every entity runs the same block-collision queries as the player).
/// The `/spawnpig` debug command intentionally bypasses it so a tester can
/// add animals without waiting for the herd budget.
pub const MAX_SPAWNED_ANIMALS: usize = 12;

/// Seconds between spawn attempts. With a 1–3 pig group and the 12-animal
/// cap, a fresh world fills in ~8 s without a visible population burst.
pub const SPAWN_INTERVAL_SECS: f32 = 2.0;

/// Minimum distance from the player, in blocks. Large enough that a new
/// pig rarely appears in the player's field of view.
const DEFAULT_SPAWN_RADIUS_MIN: f64 = 16.0;

/// Maximum distance from the player, in blocks.
const DEFAULT_SPAWN_RADIUS_MAX: f64 = 40.0;

/// Random columns tried per spawn interval before giving up until next time.
const SPAWN_ATTEMPTS: usize = 8;

/// Herd size range: `1..=MAX_SPAWN_GROUP`.
const MAX_SPAWN_GROUP: usize = 3;

/// How far above the player's y the surface scan starts, in blocks.
const SPAWN_SCAN_UP: i32 = 32;

/// How far below the player's y the surface scan continues, in blocks.
/// Misses surfaces when the player is flying high above the terrain, which
/// is intentional: animals spawn around players who are actually on/near
/// the ground.
const SPAWN_SCAN_DOWN: i32 = 64;

/// Everything the spawner needs to read from the live world for one tick.
///
/// Bundled into a struct so [`EntitySpawner::tick`] stays a small call site
/// at the `Game` boundary and tests can hand-build a fake `BlockView`
/// without constructing an entire `World`.
pub struct SpawnContext<'a> {
    pub view: &'a dyn BlockView,
    pub registry: &'a BlockRegistry,
    pub base: &'a BaseBlocks,
    /// Player feet position; spawns are placed in a ring around it.
    pub player: Vec3d,
    /// Configured render distance in chunks. Used only to shrink the spawn
    /// ring below the default when the load window is tiny.
    pub render_distance_chunks: i32,
}

/// Timed spawner owned by [`crate::client::game::Game`].
#[derive(Debug)]
pub struct EntitySpawner {
    rng: Rng,
    timer: f32,
}

impl EntitySpawner {
    /// Fresh spawner. `seed` controls the candidate/pig-heading sequence;
    /// pass a world-derived value so different worlds feel different.
    pub fn new(seed: u64) -> Self {
        Self {
            rng: Rng::new(seed),
            // First attempt happens on the first tick, after the initial
            // chunk batch has had a frame or two to arrive. A failed first
            // attempt just resets the timer.
            timer: 0.0,
        }
    }

    /// Time until the next attempt (seconds). Exposed for tests and future
    /// HUD readouts.
    pub fn time_until_next_spawn(&self) -> f32 {
        self.timer
    }

    /// Advance the spawn clock and possibly add pigs to `entities`.
    pub fn tick(&mut self, dt: f32, entities: &mut EntityManager, ctx: &SpawnContext<'_>) {
        self.timer -= dt;
        if self.timer > 0.0 {
            return;
        }
        self.timer = SPAWN_INTERVAL_SECS;

        if entities.len() >= MAX_SPAWNED_ANIMALS {
            return;
        }

        // Keep the ring inside the loaded window: one chunk of margin so
        // the scan doesn't constantly abort on the streaming frontier.
        let loaded_radius = f64::from(ctx.render_distance_chunks.max(1)) * 16.0 - 8.0;
        let max_radius = loaded_radius.clamp(8.0, DEFAULT_SPAWN_RADIUS_MAX);
        let min_radius = DEFAULT_SPAWN_RADIUS_MIN.min(max_radius * 0.5);
        let y_hi = ctx.player.y.floor() as i32 + SPAWN_SCAN_UP;
        let y_lo = (ctx.player.y.floor() as i32 - SPAWN_SCAN_DOWN).max(1);

        for _ in 0..SPAWN_ATTEMPTS {
            if entities.len() >= MAX_SPAWNED_ANIMALS {
                break;
            }
            let angle = self.rng.range_f64(0.0, TAU);
            let radius = self.rng.range_f64(min_radius, max_radius);
            let center_x = (ctx.player.x + angle.cos() * radius).floor() as i32;
            let center_z = (ctx.player.z + angle.sin() * radius).floor() as i32;

            // A small herd rather than a lone spawn, with each member
            // individually validated so a slope/tree doesn't put a pig
            // inside geometry.
            let wanted = 1 + self.rng.next_index(MAX_SPAWN_GROUP);
            let mut spawned = 0usize;
            for member in 0..wanted {
                if entities.len() >= MAX_SPAWNED_ANIMALS {
                    break;
                }
                let (dx, dz) = match member {
                    0 => (0, 0),
                    1 => (1, 0),
                    _ => (0, 1),
                };
                let Some(surface_y) =
                    self.find_grass_surface(ctx, center_x + dx, center_z + dz, y_hi, y_lo)
                else {
                    continue;
                };
                let coord = Vec3d::new(
                    f64::from(center_x + dx) + 0.5,
                    f64::from(surface_y + 1),
                    f64::from(center_z + dz) + 0.5,
                );
                let yaw = self.rng.range_f64(0.0, TAU);
                entities.spawn(EntityKind::Pig, coord, yaw);
                spawned += 1;
            }
            if spawned > 0 {
                break;
            }
        }
    }

    /// Find the y of a grass surface block at `(x, z)`, or `None` when the
    /// column is unloaded, has no grass top, or lacks two blocks of air /
    /// water-free headroom. Returns the **block** y; the caller spawns at
    /// `y + 1`.
    fn find_grass_surface(
        &self,
        ctx: &SpawnContext<'_>,
        x: i32,
        z: i32,
        y_hi: i32,
        y_lo: i32,
    ) -> Option<i32> {
        let mut surface = None;
        for y in (y_lo..=y_hi).rev() {
            let data = ctx.view.block(Vec3i::new(x, y, z))?;
            if ctx.registry.get(data.id).solid {
                surface = Some((y, data.id));
                break;
            }
        }
        let (surface_y, surface_id) = surface?;
        if surface_id != ctx.base.grass {
            return None;
        }
        for dy in 1..=2 {
            let above = ctx.view.block(Vec3i::new(x, surface_y + dy, z))?;
            // A tree trunk / leaf canopy above the grass is solid; water
            // means this is a lake bottom, not a meadow.
            if ctx.registry.get(above.id).solid
                || above.id == ctx.base.water
                || above.id == ctx.base.lava
            {
                return None;
            }
        }
        Some(surface_y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::blocks::{BlockData, BlockId};
    use crate::core::game::base_blocks::register_base_blocks;
    use crate::core::math::Aabbd;

    /// Synthetic column-aligned terrain used to exercise the spawn scan
    /// without touching `World`: a grass plane at `ground_y`, optional water
    /// above it, and a loaded/not-loaded toggle.
    struct FakeTerrain {
        base: BaseBlocks,
        ground_y: i32,
        loaded: bool,
        /// Water fills `ground_y < y <= water_top` when set.
        water_top: Option<i32>,
    }

    impl FakeTerrain {
        fn flat(base: BaseBlocks, ground_y: i32) -> Self {
            Self {
                base,
                ground_y,
                loaded: true,
                water_top: None,
            }
        }
    }

    impl BlockView for FakeTerrain {
        fn block(&self, coord: Vec3i) -> Option<BlockData> {
            if !self.loaded {
                return None;
            }
            let id = if coord.y < self.ground_y {
                self.base.grass
            } else if self
                .water_top
                .is_some_and(|top| coord.y > self.ground_y && coord.y <= top)
            {
                self.base.water
            } else {
                BlockId::default()
            };
            Some(BlockData {
                id,
                ..BlockData::default()
            })
        }

        fn hitboxes(&self, _box_: Aabbd) -> Option<Vec<Aabbd>> {
            Some(Vec::new())
        }

        fn in_water(&self, _box_: Aabbd) -> Option<bool> {
            Some(false)
        }
    }

    fn fixture() -> (BlockRegistry, BaseBlocks) {
        let mut registry = BlockRegistry::new();
        let base = register_base_blocks(&mut registry);
        (registry, base)
    }

    fn spawn_once(
        spawner: &mut EntitySpawner,
        manager: &mut EntityManager,
        view: &dyn BlockView,
        registry: &BlockRegistry,
        base: &BaseBlocks,
    ) {
        let ctx = SpawnContext {
            view,
            registry,
            base,
            player: Vec3d::new(0.0, 100.0, 0.0),
            render_distance_chunks: 16,
        };
        spawner.tick(0.0, manager, &ctx);
    }

    #[test]
    fn spawns_a_pig_on_flat_grass() {
        let (registry, base) = fixture();
        let view = FakeTerrain::flat(base, 99);
        let mut spawner = EntitySpawner::new(1);
        let mut manager = EntityManager::new(1);
        spawn_once(&mut spawner, &mut manager, &view, &registry, &base);
        assert!(
            (1..=MAX_SPAWN_GROUP).contains(&manager.len()),
            "expected a 1..={MAX_SPAWN_GROUP} pig herd, got {}",
            manager.len()
        );
        for pig in manager.iter() {
            assert_eq!(pig.kind(), EntityKind::Pig);
            assert_eq!(
                pig.coord().y,
                99.0,
                "feet sit one above the grass block at y = 98"
            );
            assert!(
                (pig.coord().x - 0.5).fract().abs() < 1e-9,
                "pig centred on a block column"
            );
            assert!(
                (pig.coord().z - 0.5).fract().abs() < 1e-9,
                "pig centred on a block column"
            );
        }
    }

    #[test]
    fn spawn_group_is_bounded() {
        let (registry, base) = fixture();
        let view = FakeTerrain::flat(base, 99);
        let mut spawner = EntitySpawner::new(2);
        let mut manager = EntityManager::new(2);
        // Try many intervals: each attempt is capped at MAX_SPAWN_GROUP and
        // the global cap holds regardless.
        for _ in 0..20 {
            spawn_once(&mut spawner, &mut manager, &view, &registry, &base);
        }
        assert!(
            manager.len() <= MAX_SPAWNED_ANIMALS,
            "spawner exceeded the animal cap"
        );
        assert!(
            manager.len() >= 2,
            "several intervals should produce a herd"
        );
    }

    #[test]
    fn does_not_spawn_in_unloaded_terrain() {
        let (registry, base) = fixture();
        let mut view = FakeTerrain::flat(base, 99);
        view.loaded = false;
        let mut spawner = EntitySpawner::new(3);
        let mut manager = EntityManager::new(3);
        spawn_once(&mut spawner, &mut manager, &view, &registry, &base);
        assert!(manager.is_empty());
    }

    #[test]
    fn does_not_spawn_under_water() {
        let (registry, base) = fixture();
        let mut view = FakeTerrain::flat(base, 99);
        view.water_top = Some(103);
        let mut spawner = EntitySpawner::new(4);
        let mut manager = EntityManager::new(4);
        spawn_once(&mut spawner, &mut manager, &view, &registry, &base);
        assert!(manager.is_empty(), "lake bottom is not a pig meadow");
    }

    #[test]
    fn cap_prevents_new_spawns() {
        let (registry, base) = fixture();
        let view = FakeTerrain::flat(base, 99);
        let mut spawner = EntitySpawner::new(5);
        let mut manager = EntityManager::new(5);
        for _ in 0..MAX_SPAWNED_ANIMALS {
            manager.spawn(EntityKind::Pig, Vec3d::new(0.0, 100.0, 0.0), 0.0);
        }
        spawn_once(&mut spawner, &mut manager, &view, &registry, &base);
        assert_eq!(manager.len(), MAX_SPAWNED_ANIMALS);
    }

    #[test]
    fn timer_gates_attempts() {
        let (registry, base) = fixture();
        let view = FakeTerrain::flat(base, 99);
        let mut spawner = EntitySpawner::new(6);
        let mut manager = EntityManager::new(6);
        let ctx = SpawnContext {
            view: &view,
            registry: &registry,
            base: &base,
            player: Vec3d::new(0.0, 100.0, 0.0),
            render_distance_chunks: 16,
        };
        spawner.tick(0.0, &mut manager, &ctx);
        let after_first = manager.len();
        assert!(after_first > 0);
        // Ticking again immediately must not spawn (timer reset).
        spawner.tick(0.1, &mut manager, &ctx);
        assert_eq!(manager.len(), after_first);
        assert!(spawner.time_until_next_spawn() > 1.0);
    }
}
