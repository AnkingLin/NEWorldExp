# Entities and animals

NEWorld's entity layer arrived with the first animal, a **pig**. This
document covers the simulation (`core::game::entity`), the spawning policy,
and the instanced cuboid renderer (`client::render::entity_rendering`). It
also lists the deliberate v1 limitations so the next round can extend the
system without reverse-engineering it.

## What is in the game

* A herd of pigs spawns automatically on grass around the player.
* Pigs wander, graze, hop over one-block obstacles, turn away from cliffs
  (and deep water), float if they fall in, and despawn once they wander past
  96 blocks.
* Pigs are drawn as animated instanced cuboid models (body, head, snout,
  eyes, ears, four swinging legs, tail) in the same forward overlay pass as
  particles, player avatars, and the block-selection wireframe.
* `/spawnpig [count]` spawns 1–8 pigs in front of the player; useful for
  testing the renderer without hunting for a meadow.
* The F3 debug panel shows `entities <rendered> rendered, <alive> alive`.

## Module layout

```
core/game/entity/
  mod.rs        EntityId, EntityKind, Entity, EntityManager, EntityView,
                swept-AABB physics, despawn reaping, render interpolation
  animal.rs     AnimalBrain: idle/walk timers, obstacle hops, U-turns
  spawn.rs      EntitySpawner: timed herd placement on grass columns
  rng.rs        tiny deterministic LCG used by brains and the spawner

client/render/entity_rendering.rs
                Part/PartAnim models, per-frame instance build, EntityMesh,
                EntityPipeline (wgpu)
shaders/entity.wgsl
                instanced cuboid vertex stage + Lambert/ambient fragment
```

`core::game::entity` is server-safe: it reads blocks only through the
existing [`BlockView`](../src/core/game/player/mod.rs) trait and never
references wgpu, egui, the client, or network types. `EntityView` is the
one-way hand-off to the renderer (core → client).

## Simulation model

### Coordinates and collision

Entities are **feet-centred**, exactly like the player: `coord` is the
ground-contact point at the x/z centre of the body. `Entity::aabb` returns
a box from `coord` up to `kind.height()`, and physics runs the same
`Aabb::extend` + `Aabb::clip_displacement` sweep the player uses. The result
is that pigs collide with terrain, hop over single-block ledges when the
sweep reports a horizontal block, and settle on the ground without a
separate ground-snap special case.

When the swept region straddles an unloaded chunk, `BlockView::hitboxes`
returns `None` and the animal **freezes for that tick** rather than falling
through ungenerated space. This is the same contract player and particle
physics already use.

### Fixed tick and interpolation

`EntityManager::tick` advances every animal once per 30 Hz simulation tick
(see `Game::tick_sim`). Rendering happens at the display frame rate, so
`EntityManager::views(tick_alpha)` linearly interpolates position and
shortest-arc interpolates yaw between the previous and current tick. This is
the entity analogue of the camera's `look - velocity * (1 - alpha)`
interpolation.

### Pig brain

`AnimalBrain` is a two-state timer machine:

| State | Duration | Behaviour |
|-------|----------|-----------|
| `Idle` | 1.5–4.5 s | Grazes; horizontal velocity damped at 0.6/tick. |
| `Walking` | 1.5–3.5 s | Picks a random heading, turns at ≤ 4 rad/s, moves at 0.07 blocks/tick. |

Extra rules:

* Blocked while grounded and dry → hop (`velocity.y = 0.28`, 1 s cooldown).
  35 % of the time it gives up and grazes instead of repeatedly hitting the
  same wall.
* Every 0.2 s while walking on land, probes the column 0.8 blocks ahead. If
  no solid ground is found in the top three cells below the probe point
  (deep water counts as a drop), the pig U-turns and **stands still while
  turning** (heading ± up to 0.6 rad jitter so a herd does not move as one).
* In water, buoyancy (up to +0.12 y/tick) keeps a fallen pig bobbing at the
  surface; horizontal speed is halved. A pig pressed against a bank gets
  the hop impulse so it can climb out instead of bobbing at the shore
  forever.
* Brains are seeded from the `EntityManager` PRNG, so a given world replays
  the same decisions. Ids are monotonic and never reused.

### Spawning

`EntitySpawner` runs every 2 s:

1. Skip if the live population is at `MAX_SPAWNED_ANIMALS` (12; the
   `/spawnpig` debug command may exceed this ambient cap).
2. Pick a random bearing and radius. Normal play uses a 16–40 block ring
   (the config clamps render distance to ≥4 chunks, so the compact-window
   branch is only reachable in tests).
3. For each of up to 8 candidate columns, scan top-down through loaded
   chunks to the first solid block. Accept only if it is **grass** and the
   two cells above are non-solid and neither water nor lava.
4. Spawn a herd of 1–3 pigs (each adjacent column validated independently)
   at block-centre x/z and one block above the grass.

Beaches (sand), lakes (water above grass), tree canopies (leaves are solid)
and unloaded columns fail the test and consume an attempt. Spawning only
happens near the player's vertical range (`y ± [−64, +32]`), which keeps
pigs in the player's biome rather than surfacing from deep caves.

The manager reaps animals beyond 96 blocks from the player (or below y =
−32) so herds follow the player and the physics budget stays bounded.
Animals whose chunks stay unloaded for more than 5 s are also reaped, so a
streaming hiccup cannot strand a frozen pig in an ambient-spawn slot
forever. Animals are **not persisted**: walking away and returning re-rolls
the local herd.

## Rendering

### Model format

A species is a `&'static [Part]`; each part has a local centre, size,
palette colour, animation pivot and `PartAnim` tag. The pig has 12 parts.
Forward is `-Z` at yaw 0, matching the player/camera heading convention.

The visual model is intentionally a little larger than the physics box —
the snout and tail overhang it, Minecraft-style — so `Game` frustum-culls
with `entity_rendering::visual_half_extents` rather than the collision AABB.
### Instancing

Every part of every visible entity is one instance of a shared unit cube.
Instance layout (72 bytes):

| Field | Type | Meaning |
|-------|------|---------|
| `offset` | `[f32; 3]` | world-space cuboid centre |
| `size` | `[f32; 3]` | cuboid edge lengths |
| `color` | `[f32; 3]` | flat palette colour |
| `basis` | `[f32; 9]` | 3×3 rotation, three column vectors |

All model-space work happens on the CPU each frame: limb rotations around
their pivots, then the entity yaw, then the feet translation. The shader
only scales the cube, applies `basis`, translates, and lights it with the
same sun + ambient model as player avatars. With a dozen pigs the rebuild
is a few hundred instances — the same order as the remote-player mesh.

`Game::cull_entity_views` frustum-tests each entity AABB before the mesh
rebuild; the despawn radius already bounds the candidate list.

### Pass placement

Entities are opaque, depth-writing forward overlays drawn after the
deferred composition pass (basic or advanced) in `Game::record_world_pass`:
particles → remote players → **animals** → selection wireframe → underwater
tint → crosshair. They therefore occlude/are occluded by terrain and each
other through the G-buffer depth, and appear beneath water tint and UI.

## Commands and tuning

```
/spawnpig          one pig three blocks ahead, on the first solid surface
/spawnpig 8        a small herd (clamped to 1–8)
```

Key constants:

| Constant | Value | Location |
|----------|-------|----------|
| `MAX_SPAWNED_ANIMALS` | 12 (ambient cap) | `core/game/entity/spawn.rs` |
| `SPAWN_INTERVAL_SECS` | 2.0 | `core/game/entity/spawn.rs` |
| spawn ring | 16–40 blocks in normal play (config clamps render distance) | `core/game/entity/spawn.rs` |
| `ENTITY_DESPAWN_DISTANCE` | 96 blocks | `core/game/entity/mod.rs` |
| pig walk speed | 0.07 blocks/tick | `EntityKind::walk_speed` |
| gravity / hop | 0.03 / 0.28 | `core/game/entity/mod.rs` |

## Deliberate v1 limitations

These are scoped out, not accidental:

* **Networking.** The LAN protocol does not carry entity state. Every peer
  (host or client) simulates its own local herd around its own player, so
  two nearby players may see different pigs. `docs/multiplayer.md` records
  this.
* **Persistence.** Animals live only for the current world session; no
  `entities.bin` is written or read.
* **Collision with players/other animals.** Only terrain collision exists;
  you can walk through pigs and pigs can overlap each other.
* **Combat and drops.** No health, damage, knockback, panic/flee behaviour,
  or item drops.
* **Shadows.** Entities are forward overlays, so they neither cast into the
  shadow map nor receive shadowing in advanced mode. They are lit by the
  same flat sun + ambient model as player avatars.
* **Textured skins.** Flat palette colours only; there is no entity texture
  atlas yet. The cuboid model format is ready for a texture layer when one
  is added.
* **More species.** `EntityKind::Pig` is the only variant. Adding a species
  requires a variant plus an exhaustive model arm in
  `client::render::entity_rendering` (the compiler enforces the model).

## Tests

`core::game::entity` unit tests cover deterministic brains, walk/idle
transitions, wall hops (only when grounded and dry), turning, gravity and
ground contact, the unloaded-chunk freeze contract, despawn distance, view
interpolation, and spawner rules (grass only, water/unloaded rejection,
herd cap, timer gating). It also locks the cliff guard down: a forced
walk toward a drop must stop at the edge and complete a U-turn instead of
stepping off. `client::render::entity_rendering` tests cover the GPU
layout, part count, model extents against the culling bounds, forward
orientation at yaw 0 and 90°, orthonormal instance bases, leg swing vs.
static body, and palette range. `tests/smoke.rs` exercises `/spawnpig`
through a real `World` + `CommandContext`, including the surface scan.
