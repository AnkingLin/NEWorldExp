//! Entity simulation — living things that are not the player.
//!
//! This module is server-safe: it only knows about [`BlockView`], the block
//! registry, and plain coordinates. The renderer consumes [`EntityView`]s
//! and maps [`EntityKind`] to a cuboid model; networking/persistence of
//! entities is deliberately out of scope for this first animal.
//!
//! ## Coordinates and physics
//!
//! Like [`Player`](crate::core::game::player::Player), an entity's `coord`
//! is the **feet-centred ground-contact point**. Physics reuses the same
//! swept-AABB `clip_displacement` machinery the player uses, so pigs hop
//! over one-block ledges, collide with blocks, and freeze when their chunk
//! is not resident (rather than falling through ungenerated terrain).
//!
//! ## Ticking
//!
//! [`EntityManager::tick`] advances every entity by one fixed simulation
//! step (1/30 s), then reaps animals that wandered past
//! [`ENTITY_DESPAWN_DISTANCE`]. Rendering interpolates between the previous
//! and current coordinates with the frame's tick alpha via
//! [`EntityManager::views`].

mod animal;
mod rng;
mod spawn;

pub use self::animal::{AnimalBrain, AnimalIntent, AnimalState};
pub use self::spawn::{EntitySpawner, MAX_SPAWNED_ANIMALS, SPAWN_INTERVAL_SECS, SpawnContext};

use std::collections::BTreeMap;

use crate::core::blocks::BlockRegistry;
use crate::core::game::player::BlockView;
use crate::core::math::{Aabbd, Vec3d, Vec3i};

use self::rng::Rng;

/// Stable per-session entity identifier. Ids are assigned monotonically and
/// never reused, so a despawned id can safely be referenced by future
/// selection/network code.
pub type EntityId = u64;

/// Distance in blocks beyond which an animal despawns. Animals outside the
/// player's local area are not saved, so walking away and back re-rolls the
/// herd; 96 blocks is far enough that a pig never visibly pops out of
/// existence at default render distances.
pub const ENTITY_DESPAWN_DISTANCE: f64 = 96.0;

/// Gravity per simulation tick (blocks/tick²). Matches the player's
/// [`Player::update`](crate::core::game::player::Player::update) value so
/// entities and the player fall at the same rate.
const GRAVITY: f64 = 0.03;

/// Upward velocity applied by a hop. It reaches ~1.3 blocks at the top of
/// the arc (with the 0.03 gravity step), which clears a single block with a
/// little margin — all a pig needs.
const JUMP_VELOCITY: f64 = 0.28;

/// Maximum yaw change per second while steering toward a new heading.
const TURN_RATE: f64 = 4.0;

/// Radians of leg swing per second while walking. The renderer turns this
/// phase into per-leg rotations; the simulation only advances the clock.
const WALK_CYCLE_RATE: f32 = 9.0;

/// How often (seconds) a walking animal probes the column ahead for cliffs
/// and water. The probe is three block reads; every tick for a dozen
/// animals would be wasteful, and 5 Hz reacts fast enough for terrain.
const EDGE_PROBE_INTERVAL: f32 = 0.2;

/// How far ahead of its feet an animal looks for a drop.
const EDGE_PROBE_AHEAD: f64 = 0.8;

/// How long an animal stops advancing while it turns away from a cliff.
/// A half-turn at [`TURN_RATE`] takes π/4 ≈ 0.79 s; hold slightly longer so
/// the new heading is settled before the next edge probe.
const CLIFF_HOLD_SECS: f32 = 0.85;

/// An animal whose physics has been frozen by unloaded chunks for this many
/// seconds is reaped instead of occupying the ambient spawn budget forever.
/// Five seconds is long enough for normal streaming hiccups to resolve.
const ENTITY_FROZEN_DESPAWN_SECS: f32 = 5.0;

/// Kinds of non-player entity the simulation knows about.
///
/// Adding a species means adding a variant here (the renderer matches on it
/// exhaustively, so a missing model becomes a compile error rather than a
/// silent invisible mob).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum EntityKind {
    /// First animal: a passive pink pig that wanders grass.
    Pig,
}

impl EntityKind {
    /// Every implemented species, for spawn tables / tests / future tooling.
    pub const ALL: [Self; 1] = [Self::Pig];

    /// Human-readable name (debug panel, logs, chat feedback).
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Pig => "Pig",
        }
    }

    /// Half-extent of the collision box on x/z, in blocks.
    pub fn half_width(self) -> f64 {
        match self {
            Self::Pig => 0.40,
        }
    }

    /// Collision-box height in blocks.
    pub fn height(self) -> f64 {
        match self {
            Self::Pig => 0.90,
        }
    }

    /// Walking speed in blocks/tick. Slower than the player's walk so the
    /// pig reads as ambling rather than charging.
    pub fn walk_speed(self) -> f64 {
        match self {
            Self::Pig => 0.07,
        }
    }
}

/// A live non-player entity. Fields are private; rendering and HUD code use
/// [`Self::aabb`] / getters and [`EntityManager::views`].
#[derive(Clone, Debug)]
pub struct Entity {
    id: EntityId,
    kind: EntityKind,
    coord: Vec3d,
    prev_coord: Vec3d,
    velocity: Vec3d,
    yaw: f64,
    prev_yaw: f64,
    grounded: bool,
    in_water: bool,
    near_wall: bool,
    age: f32,
    walk_phase: f32,
    walk_amount: f32,
    edge_probe_timer: f32,
    /// Counts down while the pig stands still and turns away from a cliff.
    cliff_hold_timer: f32,
    /// Seconds physics has been frozen by unloaded chunks; drives the
    /// stranded-animal reap.
    frozen_secs: f32,
    brain: AnimalBrain,
}

impl Entity {
    fn new(id: EntityId, kind: EntityKind, coord: Vec3d, yaw: f64, seed: u64) -> Self {
        let yaw = yaw.rem_euclid(std::f64::consts::TAU);
        Self {
            id,
            kind,
            coord,
            prev_coord: coord,
            velocity: Vec3d::new(0.0, 0.0, 0.0),
            yaw,
            prev_yaw: yaw,
            grounded: false,
            in_water: false,
            near_wall: false,
            age: 0.0,
            walk_phase: 0.0,
            walk_amount: 0.0,
            edge_probe_timer: 0.0,
            cliff_hold_timer: 0.0,
            frozen_secs: 0.0,
            brain: AnimalBrain::new(seed),
        }
    }

    /// Stable id.
    pub fn id(&self) -> EntityId {
        self.id
    }

    /// Species.
    pub fn kind(&self) -> EntityKind {
        self.kind
    }

    /// Current feet-centred position.
    pub fn coord(&self) -> Vec3d {
        self.coord
    }

    pub fn velocity(&self) -> Vec3d {
        self.velocity
    }

    /// Facing yaw in radians (`0` faces `-Z`, matching the player/camera
    /// heading convention).
    pub fn yaw(&self) -> f64 {
        self.yaw
    }

    pub fn grounded(&self) -> bool {
        self.grounded
    }

    pub fn in_water(&self) -> bool {
        self.in_water
    }

    /// Seconds since spawn. Available for idle animation / future age-gated
    /// behaviour.
    pub fn age(&self) -> f32 {
        self.age
    }

    /// Current high-level behaviour, for tests and future HUD.
    pub fn brain_state(&self) -> AnimalState {
        self.brain.state()
    }

    fn body_half_width(&self) -> f64 {
        self.kind.half_width()
    }

    /// Collision box in world space. The box starts at the feet coordinate
    /// and extends up by the species height.
    pub fn aabb(&self) -> Aabbd {
        let half = self.body_half_width();
        Aabbd::new(
            self.coord - Vec3d::new(half, 0.0, half),
            self.coord + Vec3d::new(half, self.kind.height(), half),
        )
    }

    /// One fixed simulation step.
    fn tick(&mut self, dt: f32, view: &dyn BlockView, registry: &BlockRegistry) {
        self.prev_coord = self.coord;
        self.prev_yaw = self.yaw;
        self.age += dt;
        self.edge_probe_timer = (self.edge_probe_timer - dt).max(0.0);
        let was_blocked = self.near_wall;
        let mut holding_for_cliff = self.cliff_hold_timer > 0.0;
        self.cliff_hold_timer = (self.cliff_hold_timer - dt).max(0.0);

        let intent = self
            .brain
            .think(dt, self.grounded, self.in_water, was_blocked);
        self.near_wall = false;

        // Steering. Yaw is wrapped so it never grows without bound (the
        // renderer interpolates the shortest arc, but keeping the value
        // bounded keeps debug output readable).
        if let Some(heading) = intent.heading {
            self.yaw = turn_towards(self.yaw, heading, TURN_RATE * f64::from(dt))
                .rem_euclid(std::f64::consts::TAU);
            // Cliff guard, throttled. When the column ahead drops away:
            // pick a U-turn heading and stand still while turning. Holding
            // still is what makes the guard work — otherwise the pig keeps
            // advancing over the ledge while slowly rotating, and a probe
            // during the turn would stack another π onto the target.
            if !holding_for_cliff && self.grounded && !self.in_water && self.edge_probe_timer == 0.0
            {
                self.edge_probe_timer = EDGE_PROBE_INTERVAL;
                if self.cliff_ahead(view, registry) {
                    self.brain.turn_around();
                    self.cliff_hold_timer = CLIFF_HOLD_SECS;
                    holding_for_cliff = true;
                    self.yaw =
                        turn_towards(self.yaw, self.brain.heading(), TURN_RATE * f64::from(dt))
                            .rem_euclid(std::f64::consts::TAU);
                }
            }
        }

        // While turning away from an edge the animal stops advancing
        // (`walking` false) but still turns above.
        let walking = intent.heading.is_some() && !holding_for_cliff;
        let speed = self.kind.walk_speed()
            * if self.in_water {
                0.5
            } else if self.grounded {
                1.0
            } else {
                0.75
            };
        let (sin_yaw, cos_yaw) = self.yaw.sin_cos();
        if walking {
            self.velocity.x = -sin_yaw * speed;
            self.velocity.z = -cos_yaw * speed;
        } else {
            // Friction while grazing / turning. 0.6 mirrors the player's
            // per-tick damping so idle animals slide to a stop instead of
            // snapping.
            self.velocity.x *= 0.6;
            self.velocity.z *= 0.6;
        }
        if intent.jump {
            self.velocity.y = JUMP_VELOCITY;
        }

        // Vertical motion: buoyancy in water, gravity otherwise. Buoyancy
        // is what keeps a pig that fell into a lake bobbing at the surface
        // instead of sinking to the bottom and never being seen again.
        if self.in_water {
            self.velocity.y = (self.velocity.y + 0.08).min(0.12);
            // Land-style hops need `grounded`, which is never true while
            // buoyant. Give a pig pressed against a bank enough lift to
            // climb out, otherwise it would bob at the shoreline forever
            // and occupy an ambient-spawn slot.
            if was_blocked {
                self.velocity.y = JUMP_VELOCITY;
            }
        } else {
            self.velocity.y -= GRAVITY;
        }

        // Swept-AABB collision. `hitboxes` returns `None` when any chunk in
        // the scan region is unloaded: freeze for this step instead of
        // treating missing terrain as air (same contract as the player).
        let aabb = self.aabb();
        let probe = aabb.extend(self.velocity);
        let Some(boxes) = view.hitboxes(probe) else {
            self.velocity = Vec3d::new(0.0, 0.0, 0.0);
            self.walk_amount = (self.walk_amount - dt * 8.0).max(0.0);
            self.frozen_secs += dt;
            return;
        };
        self.frozen_secs = 0.0;
        let velocity_before = self.velocity;
        self.velocity = aabb.clip_displacement(&boxes, self.velocity, 1e-8);
        self.coord += self.velocity;

        self.grounded = velocity_before.y < 0.0 && self.velocity.y != velocity_before.y;
        self.near_wall =
            velocity_before.x != self.velocity.x || velocity_before.z != self.velocity.z;

        // Water state for next tick's buoyancy/AI. The hitbox query above
        // already proved this region loaded, so a `None` here is a rare
        // window-edge race; keep the previous state in that case.
        if let Some(in_water) = view.in_water(aabb) {
            self.in_water = in_water;
        }

        // Walk cycle used by the renderer for leg swing. `walk_amount`
        // smooths the 0/1 gait switch so settling legs don't snap.
        let horizontal_speed =
            (self.velocity.x * self.velocity.x + self.velocity.z * self.velocity.z).sqrt();
        let moving = walking && horizontal_speed > 0.005;
        let target = if moving { 1.0 } else { 0.0 };
        self.walk_amount += (target - self.walk_amount) * (dt * 8.0).min(1.0);
        if moving {
            self.walk_phase =
                (self.walk_phase + dt * WALK_CYCLE_RATE).rem_euclid(std::f32::consts::TAU);
        }
    }

    /// True when the ground disappears (or turns to water) within the next
    /// few blocks ahead. Three block reads: foot level, one below, two
    /// below — a two-block drop is still walkable, a real ledge is not.
    fn cliff_ahead(&self, view: &dyn BlockView, registry: &BlockRegistry) -> bool {
        let (sin_yaw, cos_yaw) = self.yaw.sin_cos();
        let ahead_x = (self.coord.x - sin_yaw * EDGE_PROBE_AHEAD).floor() as i32;
        let ahead_z = (self.coord.z - cos_yaw * EDGE_PROBE_AHEAD).floor() as i32;
        let foot_y = (self.coord.y - 0.1).floor() as i32;
        for drop in 0..=2 {
            match view.block(Vec3i::new(ahead_x, foot_y - drop, ahead_z)) {
                Some(data) if registry.get(data.id).solid => return false,
                // Air / water: keep probing downward.
                Some(_) => {}
                // Unloaded: physics will freeze this tick anyway; steering
                // on unknown terrain would make animals jitter at the
                // load-window edge.
                None => return false,
            }
        }
        true
    }
}

/// Owns every live entity and the PRNG stream their brains are seeded from.
#[derive(Debug)]
pub struct EntityManager {
    entities: BTreeMap<EntityId, Entity>,
    next_id: EntityId,
    rng: Rng,
}

impl EntityManager {
    /// Fresh manager. `seed` makes spawning/AI deterministic for tests and
    /// gives each world a stable starting personality.
    pub fn new(seed: u64) -> Self {
        Self {
            entities: BTreeMap::new(),
            next_id: 1,
            rng: Rng::new(seed),
        }
    }

    /// Spawn an entity at a feet-centred position facing `yaw` (radians,
    /// `0` = `-Z`). Returns its new id.
    pub fn spawn(&mut self, kind: EntityKind, coord: Vec3d, yaw: f64) -> EntityId {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let seed = self.rng.next_u64();
        self.entities
            .insert(id, Entity::new(id, kind, coord, yaw, seed));
        id
    }

    /// Remove one entity, returning it if it was alive.
    pub fn despawn(&mut self, id: EntityId) -> Option<Entity> {
        self.entities.remove(&id)
    }

    /// Number of live entities.
    pub fn len(&self) -> usize {
        self.entities.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// Live entity lookup by id.
    pub fn get(&self, id: EntityId) -> Option<&Entity> {
        self.entities.get(&id)
    }

    /// All live entities, in id order (deterministic for tests/replays).
    pub fn iter(&self) -> impl Iterator<Item = &Entity> {
        self.entities.values()
    }

    /// Drop every entity (world teardown / tests).
    pub fn clear(&mut self) {
        self.entities.clear();
    }

    /// Advance every entity one fixed step and reap the ones that wandered
    /// too far from the player, fell out of the world, or stayed frozen in
    /// unloaded chunks past [`ENTITY_FROZEN_DESPAWN_SECS`].
    pub fn tick(
        &mut self,
        dt: f32,
        view: &dyn BlockView,
        registry: &BlockRegistry,
        player_coord: Vec3d,
    ) {
        self.entities.retain(|_, entity| {
            let offset = entity.coord - player_coord;
            let distance_sq = offset.x * offset.x + offset.y * offset.y + offset.z * offset.z;
            if distance_sq > ENTITY_DESPAWN_DISTANCE * ENTITY_DESPAWN_DISTANCE
                || entity.coord.y < -32.0
            {
                return false;
            }
            entity.tick(dt, view, registry);
            // Stranded animals whose chunks have not come back keep the
            // ambient cap; reap them after a grace period instead of
            // letting them sit frozen forever.
            entity.frozen_secs < ENTITY_FROZEN_DESPAWN_SECS
        });
    }

    /// Snapshot for the renderer, interpolated by `alpha` between the
    /// previous and current simulation tick. Positions and yaw use the
    /// shortest arc so render-rate motion stays smooth at 30 Hz physics.
    pub fn views(&self, alpha: f32) -> Vec<EntityView> {
        let t = f64::from(alpha.clamp(0.0, 1.0));
        self.entities
            .values()
            .map(|entity| EntityView {
                id: entity.id,
                kind: entity.kind,
                coord: entity.prev_coord + (entity.coord - entity.prev_coord) * t,
                yaw: lerp_yaw(entity.prev_yaw, entity.yaw, t),
                age: entity.age,
                walk_phase: entity.walk_phase,
                walk_amount: entity.walk_amount,
            })
            .collect()
    }
}

/// Renderer-facing snapshot of one entity. Kept in `core` so the client can
/// consume core data without the core depending on rendering types.
#[derive(Clone, Copy, Debug)]
pub struct EntityView {
    pub id: EntityId,
    pub kind: EntityKind,
    /// Interpolated feet-centred position.
    pub coord: Vec3d,
    /// Interpolated facing yaw in radians.
    pub yaw: f64,
    /// Seconds since spawn.
    pub age: f32,
    /// Radians of accumulated walk cycle.
    pub walk_phase: f32,
    /// Smoothed `[0, 1]` gait weight; 0 = standing, 1 = full swing.
    pub walk_amount: f32,
}

/// Rotate `current` toward `target` by at most `max_step` radians, taking
/// the shortest way around the circle.
fn turn_towards(current: f64, target: f64, max_step: f64) -> f64 {
    let two_pi = std::f64::consts::TAU;
    let mut delta = (target - current).rem_euclid(two_pi);
    if delta > std::f64::consts::PI {
        delta -= two_pi;
    }
    current + delta.clamp(-max_step, max_step)
}

/// Shortest-arc angular interpolate, used when building render views.
fn lerp_yaw(from: f64, to: f64, t: f64) -> f64 {
    let two_pi = std::f64::consts::TAU;
    let mut delta = (to - from).rem_euclid(two_pi);
    if delta > std::f64::consts::PI {
        delta -= two_pi;
    }
    from + delta * t
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::blocks::{BlockData, BlockId};
    use crate::core::game::base_blocks::register_base_blocks;

    /// Flat world: solid grass below y = 0, air above, no water. Collision
    /// boxes are returned unconditionally; `clip_displacement` only reacts
    /// to boxes that actually overlap the swept volume.
    struct FlatWorld {
        grass: BlockId,
    }

    impl FlatWorld {
        fn new() -> (Self, BlockRegistry) {
            let mut registry = BlockRegistry::new();
            let base = register_base_blocks(&mut registry);
            (Self { grass: base.grass }, registry)
        }
    }

    /// A chunk that never arrives: every query returns `None`, which is the
    /// "scan inconclusive / freeze" contract.
    struct Unloaded;

    impl BlockView for Unloaded {
        fn block(&self, _coord: Vec3i) -> Option<BlockData> {
            None
        }
        fn hitboxes(&self, _box_: Aabbd) -> Option<Vec<Aabbd>> {
            None
        }
        fn in_water(&self, _box_: Aabbd) -> Option<bool> {
            None
        }
    }

    /// Water everywhere plus one wall ahead. Used to check that a pig
    /// pressed against a bank gets the escape lift even though it can never
    /// be `grounded` while buoyant.
    struct WaterWall;

    impl BlockView for WaterWall {
        fn block(&self, _coord: Vec3i) -> Option<BlockData> {
            Some(BlockData::default())
        }
        fn hitboxes(&self, _box_: Aabbd) -> Option<Vec<Aabbd>> {
            Some(vec![Aabbd::new(
                Vec3d::new(-10.0, -10.0, -2.0),
                Vec3d::new(10.0, 10.0, -0.5),
            )])
        }
        fn in_water(&self, _box_: Aabbd) -> Option<bool> {
            Some(true)
        }
    }

    /// Infinite floor for physics, but solid *ground* only for `z >= 0`:
    /// walking toward `-Z` faces a cliff. The collision floor is returned
    /// everywhere so merely stepping past the edge does not launch the test
    /// pig into the void — the cliff guard is what has to stop it.
    struct CliffWorld {
        grass: BlockId,
    }

    impl CliffWorld {
        fn new() -> (Self, BlockRegistry) {
            let mut registry = BlockRegistry::new();
            let base = register_base_blocks(&mut registry);
            (Self { grass: base.grass }, registry)
        }
    }

    impl BlockView for CliffWorld {
        fn block(&self, coord: Vec3i) -> Option<BlockData> {
            Some(if coord.y < 0 && coord.z >= 0 {
                BlockData {
                    id: self.grass,
                    ..BlockData::default()
                }
            } else {
                BlockData::default()
            })
        }

        fn hitboxes(&self, _box_: Aabbd) -> Option<Vec<Aabbd>> {
            Some(vec![Aabbd::new(
                Vec3d::new(-1_000.0, -10.0, -1_000.0),
                Vec3d::new(1_000.0, 0.0, 1_000.0),
            )])
        }

        fn in_water(&self, _box_: Aabbd) -> Option<bool> {
            Some(false)
        }
    }

    impl BlockView for FlatWorld {
        fn block(&self, coord: Vec3i) -> Option<BlockData> {
            Some(if coord.y < 0 {
                BlockData {
                    id: self.grass,
                    ..BlockData::default()
                }
            } else {
                BlockData::default()
            })
        }

        fn hitboxes(&self, _box_: Aabbd) -> Option<Vec<Aabbd>> {
            Some(vec![Aabbd::new(
                Vec3d::new(-1_000.0, -10.0, -1_000.0),
                Vec3d::new(1_000.0, 0.0, 1_000.0),
            )])
        }

        fn in_water(&self, _box_: Aabbd) -> Option<bool> {
            Some(false)
        }
    }

    #[test]
    fn spawn_assigns_unique_ids_and_positions() {
        let mut manager = EntityManager::new(1);
        let a = manager.spawn(EntityKind::Pig, Vec3d::new(1.0, 2.0, 3.0), 0.0);
        let b = manager.spawn(EntityKind::Pig, Vec3d::new(4.0, 5.0, 6.0), 1.0);
        assert_ne!(a, b);
        assert_eq!(manager.len(), 2);
        assert_eq!(
            manager.get(a).expect("a alive").coord(),
            Vec3d::new(1.0, 2.0, 3.0)
        );
        assert_eq!(manager.iter().count(), 2);
        manager.despawn(a);
        assert!(manager.get(a).is_none());
        assert_eq!(manager.len(), 1);
    }

    #[test]
    fn physics_lands_on_the_ground() {
        let (world, registry) = FlatWorld::new();
        let mut manager = EntityManager::new(2);
        let id = manager.spawn(EntityKind::Pig, Vec3d::new(0.5, 8.0, 0.5), 0.0);
        for _ in 0..240 {
            manager.tick(1.0 / 30.0, &world, &registry, Vec3d::new(0.5, 8.0, 0.5));
        }
        let entity = manager.get(id).expect("pig survives");
        assert!(
            (entity.coord().y - 0.0).abs() < 1e-6,
            "expected pig on floor, got y={}",
            entity.coord().y
        );
        assert!(entity.grounded());
    }

    #[test]
    fn pigs_freeze_when_their_chunks_are_not_loaded() {
        let mut manager = EntityManager::new(3);
        let id = manager.spawn(EntityKind::Pig, Vec3d::new(0.0, 10.0, 0.0), 0.0);
        let before = manager.get(id).expect("alive").coord();
        for _ in 0..30 {
            manager.tick(1.0 / 30.0, &Unloaded, &BlockRegistry::new(), before);
        }
        let after = manager.get(id).expect("alive").coord();
        assert_eq!(
            before, after,
            "entity must not move through unknown terrain"
        );
    }

    #[test]
    fn stranded_entities_are_reaped_after_the_grace_period() {
        let mut manager = EntityManager::new(31);
        manager.spawn(EntityKind::Pig, Vec3d::new(0.0, 10.0, 0.0), 0.0);
        let registry = BlockRegistry::new();
        let player = Vec3d::new(0.0, 10.0, 0.0);
        // Three seconds of frozen physics: still within the grace period.
        for _ in 0..90 {
            manager.tick(1.0 / 30.0, &Unloaded, &registry, player);
        }
        assert_eq!(manager.len(), 1, "pig should survive a streaming hiccup");
        // Past the grace period the stranded pig is reaped so it stops
        // occupying the ambient spawn cap.
        for _ in 0..90 {
            manager.tick(1.0 / 30.0, &Unloaded, &registry, player);
        }
        assert!(manager.is_empty(), "stranded pig should despawn");
    }

    #[test]
    fn cliff_guard_stops_and_turns_instead_of_walking_off() {
        let (world, registry) = CliffWorld::new();
        let mut manager = EntityManager::new(32);
        let id = manager.spawn(EntityKind::Pig, Vec3d::new(0.5, 0.0, 0.5), 0.0);
        {
            let entity = manager.entities.get_mut(&id).expect("alive");
            entity.grounded = true;
            entity.brain.force_walk(0.0, 5.0);
        }
        let player = Vec3d::new(0.5, 0.0, 0.5);
        let mut min_z = f64::INFINITY;
        for _ in 0..120 {
            manager.tick(1.0 / 30.0, &world, &registry, player);
            min_z = min_z.min(manager.get(id).expect("alive").coord().z);
        }
        let entity = manager.get(id).expect("alive");
        // The guard probed the drop on the first walking tick and held the
        // pig at the edge while it completed a U-turn toward +Z.
        assert!(min_z > 0.4, "pig walked {min_z} toward the cliff edge");
        assert!(
            entity.coord().z > 0.5,
            "pig should retreat away from the edge, got z={}",
            entity.coord().z
        );
        // Yaw should be roughly reversed from the initial heading (-Z).
        let turned = (entity.yaw() - 0.0).rem_euclid(std::f64::consts::TAU);
        assert!(
            (turned - std::f64::consts::PI).abs() < 0.8,
            "expected a U-turn, yaw={}",
            entity.yaw()
        );
    }

    #[test]
    fn blocked_swimming_pig_gets_a_bank_escape_lift() {
        let mut manager = EntityManager::new(33);
        let id = manager.spawn(EntityKind::Pig, Vec3d::new(0.5, 0.5, 0.5), 0.0);
        {
            let entity = manager.entities.get_mut(&id).expect("alive");
            entity.brain.force_walk(0.0, 10.0);
            entity.in_water = true;
        }
        let player = Vec3d::new(0.5, 0.5, 0.5);
        let mut max_vy = 0.0_f64;
        for _ in 0..120 {
            manager.tick(1.0 / 30.0, &WaterWall, &BlockRegistry::new(), player);
            if let Some(entity) = manager.get(id) {
                max_vy = max_vy.max(entity.velocity().y);
            }
        }
        // Buoyancy alone caps at 0.12/tick; the bank-escape impulse is the
        // full hop velocity, so a blocked swimmer must exceed the buoyancy
        // cap at least once.
        assert!(
            max_vy > 0.2,
            "blocked swimming pig never got the escape lift (max vy {max_vy})"
        );
    }

    #[test]
    fn distant_entities_despawn() {
        let (world, registry) = FlatWorld::new();
        let mut manager = EntityManager::new(4);
        manager.spawn(
            EntityKind::Pig,
            Vec3d::new(ENTITY_DESPAWN_DISTANCE + 1.0, 0.0, 0.0),
            0.0,
        );
        manager.tick(1.0 / 30.0, &world, &registry, Vec3d::new(0.0, 0.0, 0.0));
        assert!(manager.is_empty(), "far pig should despawn");
    }

    #[test]
    fn views_interpolate_between_ticks() {
        let mut manager = EntityManager::new(5);
        let id = manager.spawn(EntityKind::Pig, Vec3d::new(0.0, 0.0, 0.0), 0.0);
        // Force a start/end snapshot without running physics.
        {
            let entity = manager.entities.get_mut(&id).expect("alive");
            entity.prev_coord = Vec3d::new(0.0, 0.0, 0.0);
            entity.coord = Vec3d::new(2.0, 4.0, 6.0);
            entity.prev_yaw = 0.0;
            entity.yaw = std::f64::consts::PI;
        }
        let halfway = manager.views(0.5);
        assert_eq!(halfway.len(), 1);
        assert_eq!(halfway[0].coord, Vec3d::new(1.0, 2.0, 3.0));
        assert!((halfway[0].yaw - std::f64::consts::FRAC_PI_2).abs() < 1e-6);
        let at_end = manager.views(1.0);
        assert_eq!(at_end[0].coord, Vec3d::new(2.0, 4.0, 6.0));
    }

    #[test]
    fn turn_towards_wraps_the_short_way() {
        // From 10° to 350° the short arc is -20°, so a full-radian step
        // must land on the -20° side of the start, not 350°+.
        let current = 10.0_f64.to_radians();
        let target = 350.0_f64.to_radians();
        let turned = turn_towards(current, target, 1.0);
        assert!(turned < current);
        let short_arc = std::f64::consts::TAU - (target - current);
        assert!((turned - (current - short_arc)).abs() < 1e-12);
    }

    #[test]
    fn aabb_tracks_species_dimensions() {
        let mut manager = EntityManager::new(6);
        let id = manager.spawn(EntityKind::Pig, Vec3d::new(5.0, 3.0, 5.0), 0.0);
        let entity = manager.get(id).expect("alive");
        let aabb = entity.aabb();
        assert_eq!(aabb.min, Vec3d::new(5.0 - 0.4, 3.0, 5.0 - 0.4));
        assert_eq!(aabb.max, Vec3d::new(5.0 + 0.4, 3.0 + 0.9, 5.0 + 0.4));
    }

    #[test]
    fn pig_metadata_is_sane() {
        // Lock the pig's walking speed to a sane ambling range and keep
        // the species table in sync with the enum.
        assert!((0.02..0.15).contains(&EntityKind::Pig.walk_speed()));
        assert_eq!(EntityKind::ALL, [EntityKind::Pig]);
        assert_eq!(EntityKind::Pig.display_name(), "Pig");
        assert!(EntityKind::Pig.half_width() > 0.0);
        assert!(EntityKind::Pig.height() > EntityKind::Pig.half_width());
    }
}
