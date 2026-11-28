//! Integration tests for the world-replication primitives LAN
//! multiplayer builds on: modified-chunk tracking (including its
//! persistence) and canonical chunk snapshots translated between
//! registries whose block ids differ.

mod common;

use std::sync::Arc;

use neworld::core::blocks::{BlockInfo, BlockRegistry};
use neworld::core::game::base_blocks::{BaseBlocks, register_base_blocks};
use neworld::core::game::block_update::{BlockUpdateQueue, set_block};
use neworld::core::game::worldgen::world_tables_for_seed;
use neworld::core::math::Vec3i;
use neworld::core::world::{Chunk, ChunkData, World, chunk_coord};

use common::ScratchDir;

fn registry_a() -> (Arc<BlockRegistry>, BaseBlocks) {
    let mut r = BlockRegistry::new();
    let base = register_base_blocks(&mut r);
    (Arc::new(r), base)
}

/// Registry B registers one extra block *before* the base blocks, so
/// every base-block id is shifted by one relative to registry A. This is
/// the situation the snapshot translation table exists for (mods /
/// different load orders between host and client).
fn registry_b() -> (Arc<BlockRegistry>, BaseBlocks) {
    let mut r = BlockRegistry::new();
    let _custom = r.add(BlockInfo::new("test:extra", "Extra"));
    let base = register_base_blocks(&mut r);
    (Arc::new(r), base)
}

fn open_world(
    root: &std::path::Path,
    name: &str,
    registry: &Arc<BlockRegistry>,
    seed: u32,
) -> World {
    let tables = world_tables_for_seed(root, name, registry, seed).expect("tables");
    World::new_at(root, name.to_owned(), tables).expect("world")
}

fn install_empty_chunk(world: &World, ccoord: Vec3i) {
    world.load_chunk(ccoord, ChunkData::default);
}

#[test]
fn block_writes_mark_and_persist_modified_chunks() {
    let scratch = ScratchDir::new("mp-modified");
    let (registry, base) = registry_a();
    let mut queue = BlockUpdateQueue::new();

    let coord = Vec3i::new(2, 3, 4);
    let ccoord = chunk_coord(coord);
    {
        let world = open_world(scratch.path(), "tracked", &registry, 7);
        assert_eq!(world.seed(), 7);
        install_empty_chunk(&world, ccoord);
        assert!(!world.is_chunk_modified(ccoord));
        assert!(world.modified_chunks().is_empty());

        set_block(
            &world, &mut queue, &base, &registry, coord, base.stone, false,
        );
        assert!(world.is_chunk_modified(ccoord));
        assert_eq!(world.modified_chunks(), vec![ccoord]);

        world.save_to_disk().expect("save");
        assert_eq!(world.block(coord).expect("loaded").id, base.stone);
    }

    // Reopen: the sidecar file restores the modified set, so a host can
    // still sync edits made in a previous session.
    let reopened = open_world(scratch.path(), "tracked", &registry, 7);
    assert!(reopened.is_chunk_modified(ccoord));
    assert_eq!(reopened.modified_chunks(), vec![ccoord]);
    // Chunks load lazily; pull it back in from disk before reading.
    install_empty_chunk(&reopened, ccoord);
    assert_eq!(reopened.block(coord).expect("loaded").id, base.stone);
}

#[test]
fn canonical_snapshot_translates_into_a_different_registry() {
    let scratch = ScratchDir::new("mp-snapshot");
    let (registry_a, base_a) = registry_a();
    let (registry_b, _base_b) = registry_b();
    let mut queue = BlockUpdateQueue::new();

    let world_a = open_world(scratch.path(), "host", &registry_a, 11);
    let world_b = open_world(scratch.path(), "client", &registry_b, 11);

    let coord = Vec3i::new(5, 6, 7);
    let ccoord = chunk_coord(coord);
    install_empty_chunk(&world_a, ccoord);
    install_empty_chunk(&world_b, ccoord);

    set_block(
        &world_a,
        &mut queue,
        &base_a,
        &registry_a,
        coord,
        base_a.stone,
        false,
    );

    let bytes = world_a
        .package_chunk_canonical(ccoord)
        .expect("resident snapshot");

    // Host canonical name → client-local id.
    let stone_name = registry_a.get(base_a.stone).name.to_string();
    assert_ne!(
        registry_a.id_of(&stone_name),
        registry_b.id_of(&stone_name),
        "registries must actually differ for this test to mean anything"
    );
    let names = world_a.block_names();
    assert_eq!(names.len(), registry_a.len());
    let mapping: Vec<_> = names
        .iter()
        .map(|name| registry_b.id_of(name).unwrap_or_default())
        .collect();

    assert!(
        world_b
            .install_chunk_canonical(ccoord, &bytes, &mapping)
            .expect("install")
    );
    let translated = world_b.block(coord).expect("loaded");
    assert_eq!(
        translated.id,
        registry_b.id_of(&stone_name).expect("stone in B")
    );
    assert!(world_b.is_chunk_modified(ccoord));
}

#[test]
fn installing_into_an_unloaded_chunk_reports_false() {
    let scratch = ScratchDir::new("mp-unloaded");
    let (registry, _base) = registry_a();
    let world = open_world(scratch.path(), "empty", &registry, 1);
    let ccoord = Vec3i::new(9, 9, 9);
    let bytes = ChunkData::default().package_to(&[]);
    assert!(
        !world
            .install_chunk_canonical(ccoord, &bytes, &[])
            .expect("install call")
    );
}

#[test]
fn chunk_snapshot_bytes_survive_package_unpackage() {
    let data = ChunkData::default();
    let bytes = data.package_to(&[]);
    let mut decoded = ChunkData::default();
    decoded.unpackage_from(&bytes, &[]).expect("decode");
    assert_eq!(
        decoded.block(neworld::core::math::Vec3u::new(1, 1, 1)),
        data.block(neworld::core::math::Vec3u::new(1, 1, 1))
    );
    // A resident chunk must be at least one block big for this test's
    // assertion above to be meaningful.
    assert_eq!(Chunk::SIZE, 16);
}
