//! Base-game block definitions (server-safe).
//!
//! Each block is registered under the `"neworld."` namespace as its
//! internal name; the `display_name` is the free-form UI label. Texture
//! references live in `client::blocks::register_base_block_visuals`,
//! keyed by the [`BaseBlocks`] ids returned here.

use std::borrow::Cow;

use crate::core::blocks::{BlockFaceMapping, BlockId, BlockInfo, BlockRegistry, CreativeCategory};

/// Namespace prefix applied to every base-game block's internal name.
const NS: &str = "neworld";

/// Ids assigned by [`register_base_blocks`]. Stored alongside the
/// registry by the caller.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Default)]
pub struct BaseBlocks {
    pub rock: BlockId,
    pub grass: BlockId,
    pub dirt: BlockId,
    pub stone: BlockId,
    pub plank: BlockId,
    pub wood: BlockId,
    pub bedrock: BlockId,
    pub leaf: BlockId,
    pub glass: BlockId,
    pub water: BlockId,
    pub lava: BlockId,
    pub glowstone: BlockId,
    pub sand: BlockId,
    pub cement: BlockId,
    pub ice: BlockId,
    pub coal: BlockId,
    pub iron: BlockId,
    pub tnt: BlockId,
}

impl BaseBlocks {
    /// Every base-game block id, in registration order. Handy for tests
    /// and catalogue sweeps that shouldn't have to spell out 18 fields.
    pub const fn all(&self) -> [BlockId; 18] {
        [
            self.rock,
            self.grass,
            self.dirt,
            self.stone,
            self.plank,
            self.wood,
            self.bedrock,
            self.leaf,
            self.glass,
            self.water,
            self.lava,
            self.glowstone,
            self.sand,
            self.cement,
            self.ice,
            self.coal,
            self.iron,
            self.tnt,
        ]
    }
}

/// Build a fully-qualified block name (`"neworld.<id>"`).
fn ns(id: &str) -> Cow<'static, str> {
    Cow::Owned(format!("{NS}.{id}"))
}

/// Register the base-game blocks in a fresh `BlockRegistry`.
///
/// Slot 0 (the registry's reserved empty entry) is left untouched.
/// `BaseBlocks.air` is set to [`BlockId::EMPTY`] so existing `base.air`
/// lookups still resolve to that slot by id.
///
/// The 18 base-game blocks (`rock` … `tnt`) are appended in the legacy
/// order under the `"neworld."` namespace so existing world saves keep
/// their numeric ids. To register the matching face textures, call
/// `client::blocks::register_base_block_visuals(&base, ...)` with the
/// result.
///
/// Each block also declares its `creative_category`, which groups it into
/// the client's Minecraft-style creative inventory tabs. Every base block
/// is explicitly categorised — [`CreativeCategory::Miscellaneous`] is
/// reserved for mods that don't pick a tab.
pub fn register_base_blocks(blocks: &mut BlockRegistry) -> BaseBlocks {
    let rock = blocks.add(
        BlockInfo::new(ns("rock"), "Rock")
            .solid(true)
            .opaque(true)
            .hardness(2.0)
            .creative_category(CreativeCategory::Building),
    );
    let grass = blocks.add(
        BlockInfo::new(ns("grass"), "Grass")
            .solid(true)
            .opaque(true)
            .hardness(0.3)
            .creative_category(CreativeCategory::Natural),
    );
    let dirt = blocks.add(
        BlockInfo::new(ns("dirt"), "Dirt")
            .solid(true)
            .opaque(true)
            .hardness(0.3)
            .creative_category(CreativeCategory::Natural),
    );
    let stone = blocks.add(
        BlockInfo::new(ns("stone"), "Stone")
            .solid(true)
            .opaque(true)
            .hardness(1.0)
            .creative_category(CreativeCategory::Building),
    );
    let plank = blocks.add(
        BlockInfo::new(ns("plank"), "Plank")
            .solid(true)
            .opaque(true)
            .hardness(1.0)
            .creative_category(CreativeCategory::Building),
    );
    let wood = blocks.add(
        BlockInfo::new(ns("wood"), "Wood")
            .solid(true)
            .opaque(true)
            .hardness(2.0)
            .face_mapping(BlockFaceMapping::AxisAligned)
            .creative_category(CreativeCategory::Natural),
    );
    let bedrock = blocks.add(
        BlockInfo::new(ns("bedrock"), "Bedrock")
            .solid(true)
            .opaque(true)
            .hardness(10.0)
            .creative_category(CreativeCategory::Building),
    );
    let leaf = blocks.add(
        BlockInfo::new(ns("leaf"), "Leaf")
            .solid(true)
            .hardness(0.2)
            .creative_category(CreativeCategory::Decoration),
    );
    let glass = blocks.add(
        BlockInfo::new(ns("glass"), "Glass")
            .solid(true)
            .hardness(0.2)
            .creative_category(CreativeCategory::Decoration),
    );
    let water = blocks.add(
        BlockInfo::new(ns("water"), "Water")
            .translucent(true)
            .creative_category(CreativeCategory::Natural),
    );
    let lava = blocks.add(
        BlockInfo::new(ns("lava"), "Lava")
            .translucent(true)
            .creative_category(CreativeCategory::Natural),
    );
    let glowstone = blocks.add(
        BlockInfo::new(ns("glowstone"), "Glow Stone")
            .solid(true)
            .opaque(true)
            .hardness(1.0)
            .creative_category(CreativeCategory::Decoration),
    );
    let sand = blocks.add(
        BlockInfo::new(ns("sand"), "Sand")
            .solid(true)
            .opaque(true)
            .hardness(0.2)
            .creative_category(CreativeCategory::Natural),
    );
    let cement = blocks.add(
        BlockInfo::new(ns("cement"), "Cement")
            .solid(true)
            .opaque(true)
            .hardness(3.0)
            .creative_category(CreativeCategory::Building),
    );
    let ice = blocks.add(
        BlockInfo::new(ns("ice"), "Ice")
            .solid(true)
            .translucent(true)
            .hardness(0.2)
            .creative_category(CreativeCategory::Natural),
    );
    let coal = blocks.add(
        BlockInfo::new(ns("coal"), "Coal Block")
            .solid(true)
            .opaque(true)
            .hardness(0.2)
            .creative_category(CreativeCategory::Building),
    );
    let iron = blocks.add(
        BlockInfo::new(ns("iron"), "Iron Block")
            .solid(true)
            .opaque(true)
            .hardness(3.0)
            .creative_category(CreativeCategory::Building),
    );
    let tnt = blocks.add(
        BlockInfo::new(ns("tnt"), "TNT")
            .solid(true)
            .opaque(true)
            .hardness(0.2)
            .creative_category(CreativeCategory::Functional),
    );
    BaseBlocks {
        rock,
        grass,
        dirt,
        stone,
        plank,
        wood,
        bedrock,
        leaf,
        glass,
        water,
        lava,
        glowstone,
        sand,
        cement,
        ice,
        coal,
        iron,
        tnt,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_base_block_has_an_explicit_creative_category() {
        let mut registry = BlockRegistry::new();
        let base = register_base_blocks(&mut registry);
        for id in base.all() {
            let info = registry.get(id);
            assert_ne!(
                info.creative_category,
                CreativeCategory::Miscellaneous,
                "{} is uncategorised",
                info.name
            );
        }
    }

    #[test]
    fn creative_categories_cover_every_tab_but_misc() {
        let mut registry = BlockRegistry::new();
        register_base_blocks(&mut registry);
        for category in [
            CreativeCategory::Building,
            CreativeCategory::Natural,
            CreativeCategory::Decoration,
            CreativeCategory::Functional,
        ] {
            assert!(
                registry
                    .entries()
                    .iter()
                    .skip(1)
                    .any(|info| info.creative_category == category),
                "no base block in {category:?}"
            );
        }
    }
}
