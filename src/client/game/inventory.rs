//! Inventory overlay (E5) — full grid + always-visible hotbar.
//!
//! The full grid (4 rows × 10 cols) shows when [`Inventory::open`] is true and
//! supports mouse drag-and-drop:
//!   * Left click — pick up the slot's stack into the cursor (or merge if the
//!     cursor already holds the same id, or swap if a different id).
//!   * Right click — split: pick up half of the slot's stack, or drop one
//!     item into the slot if the cursor already holds something.
//!
//! In **creative mode** the window additionally grows a Minecraft-style
//! item catalogue above the player's own rows: one tab per
//! [`CreativeCategory`] plus an aggregate "all" tab, each a scrollable grid
//! of every registered block in that group. Catalogue entries are painted
//! straight from the block registry every frame — picking one doesn't
//! remove it — so every item is an infinite source:
//!   * Left click — take a full stack (`ItemStack::MAX_COUNT`) on the cursor.
//!   * Right click — take a single item.
//!   * Shift + left click — send a full stack directly to the player's
//!     inventory / hotbar.
//!
//! The hotbar (row 3) is always drawn at the bottom of the screen, with the
//! currently-held slot highlighted. When the full inventory is closed,
//! mouse-wheel and Z/X cycle the held slot — that's wired in
//! `crate::game::Game::tick_render`, not here.
//!
//! Each non-empty slot paints the front-face block art via per-layer
//! `egui::TextureId`s sourced from the block-diffuse atlas (built once at
//! startup by `EguiRenderer::register_native_textures`).

use std::sync::{Arc, Mutex};

use egui::{Align2, Color32, Context, FontId, Pos2, Rect, Sense, Stroke, TextureId, Ui, vec2};

use crate::client::blocks::BlockRenderRegistry;
use crate::core::blocks::{BlockId, BlockRegistry, CreativeCategory};
use crate::core::game::player::{GameMode, Player};
use crate::globalization::I18n;
use crate::items::ItemStack;

/// Slot size in pixels. The C++ original used 32×32; 40 px scales the
/// always-visible hotbar to the rest of the menu type scale so the block
/// icons read at a glance.
const SLOT_SIZE: f32 = 40.0;
/// Gap between adjacent hotbar slots.
const SLOT_GAP: f32 = 4.0;
/// Padding inside the hotbar's rounded backing strip.
const HOTBAR_PAD: f32 = 6.0;
/// Catalog columns per row in the creative palette (matches the hotbar width).
const CREATIVE_COLS: usize = 10;
/// Maximum catalog rows visible before the palette scrolls. The actual row
/// count is shrunk on small viewports so the inventory window never spills
/// off-screen (see [`creative_palette_rows`]).
const CREATIVE_MAX_ROWS: usize = 4;
/// Gap between catalog slots — tighter than the hotbar so a full palette
/// fits inside the inventory window.
const CREATIVE_SLOT_GAP: f32 = 2.0;
/// Viewport height (egui points) below which the creative window drops the
/// player's three storage rows so the catalogue still fits on screen. Row 3
/// (the hotbar) is always kept — it's where placed items come from.
const CREATIVE_COMPACT_BELOW: f32 = 430.0;
/// Height (egui points) the full creative window spends on everything except
/// the catalogue: window chrome, tabs, the three storage rows, the hotbar
/// row and the hint line. Conservative so the palette never pushes the
/// window past the viewport.
const CREATIVE_FULL_CHROME: f32 = 377.0;
/// Same, for the compact layout (no storage rows).
const CREATIVE_COMPACT_CHROME: f32 = 215.0;

/// Inventory state — `open` flag plus the cursor's currently-held stack.
#[derive(Default)]
pub struct Inventory {
    pub open: bool,
    /// What the cursor is currently dragging. Empty when no transfer is in
    /// progress. Drawn under the cursor while non-empty.
    held: ItemStack,
    /// Creative-only: which catalogue tab is showing. Reset to [`CreativeTab::All`]
    /// whenever the player is back in survival, where the catalogue is hidden.
    creative_tab: CreativeTab,
}

/// One tab of the creative catalogue: the aggregate "all" tab plus one tab
/// per [`CreativeCategory`]. Mirrors Minecraft's creative-inventory strip.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash)]
enum CreativeTab {
    /// Every registered block, unfiltered.
    #[default]
    All,
    /// Blocks tagged with a specific [`CreativeCategory`].
    Category(CreativeCategory),
}

impl CreativeTab {
    /// Tabs in display order (the aggregate tab first, then the category
    /// tabs in [`CreativeCategory::ALL`] order).
    const ALL: [Self; 6] = [
        Self::All,
        Self::Category(CreativeCategory::Building),
        Self::Category(CreativeCategory::Natural),
        Self::Category(CreativeCategory::Decoration),
        Self::Category(CreativeCategory::Functional),
        Self::Category(CreativeCategory::Miscellaneous),
    ];

    /// Category this tab shows (or `None` for the aggregate tab).
    const fn category(self) -> Option<CreativeCategory> {
        match self {
            Self::All => None,
            Self::Category(category) => Some(category),
        }
    }

    /// True iff a block in `category` belongs on this tab.
    fn includes(self, category: CreativeCategory) -> bool {
        match self {
            Self::All => true,
            Self::Category(mine) => mine == category,
        }
    }

    /// True when the tab would show at least one block. `All` is always
    /// shown; empty category tabs are hidden so mod-less registries don't
    /// grow a row of dead tabs.
    fn available(self, registry: &BlockRegistry) -> bool {
        match self.category() {
            None => true,
            Some(category) => registry
                .entries()
                .iter()
                .skip(1)
                .any(|info| info.creative_category == category),
        }
    }

    /// i18n key for the tab label.
    const fn i18n_key(self) -> &'static str {
        match self {
            Self::All => "NEWorld.inventory.tab.all",
            Self::Category(CreativeCategory::Building) => "NEWorld.inventory.tab.building",
            Self::Category(CreativeCategory::Natural) => "NEWorld.inventory.tab.natural",
            Self::Category(CreativeCategory::Decoration) => "NEWorld.inventory.tab.decoration",
            Self::Category(CreativeCategory::Functional) => "NEWorld.inventory.tab.functional",
            Self::Category(CreativeCategory::Miscellaneous) => "NEWorld.inventory.tab.misc",
        }
    }

    /// English label used when the language table has no (or an empty)
    /// translation for [`Self::i18n_key`].
    const fn fallback_label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Category(CreativeCategory::Building) => "Building",
            Self::Category(CreativeCategory::Natural) => "Natural",
            Self::Category(CreativeCategory::Decoration) => "Decoration",
            Self::Category(CreativeCategory::Functional) => "Functional",
            Self::Category(CreativeCategory::Miscellaneous) => "Misc",
        }
    }
}

/// Blocks shown in the creative catalogue for `tab`, sorted by display name
/// (ties broken by numeric id for a stable order). The reserved empty slot at
/// id 0 is always omitted.
///
/// The list is rebuilt from the registry every frame: nothing is ever
/// consumed, which is what makes every catalogue entry an infinite source.
fn creative_catalog(registry: &BlockRegistry, tab: CreativeTab) -> Vec<BlockId> {
    let mut ids: Vec<BlockId> = registry
        .entries()
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, info)| tab.includes(info.creative_category))
        .map(|(index, _)| BlockId::new(u16::try_from(index).expect("block id fits in u16")))
        .collect();
    ids.sort_by(|a, b| {
        let left = &registry.get(*a).display_name;
        let right = &registry.get(*b).display_name;
        left.cmp(right).then_with(|| a.get().cmp(&b.get()))
    });
    ids
}

/// Number of visible catalog rows that fit on the current viewport.
///
/// The inventory window already spends most of its height on the tabs, the
/// player's storage rows, the hotbar and the hint line. `chrome` approximates
/// that fixed part in egui points; whatever is left sizes the palette,
/// clamped to at least one row so the grid is still usable on tiny windows
/// and to [`CREATIVE_MAX_ROWS`] so it doesn't dwarf the player rows on large
/// ones.
fn creative_palette_rows(content_height: f32, compact: bool) -> usize {
    let stride = SLOT_SIZE + CREATIVE_SLOT_GAP;
    let chrome = if compact {
        CREATIVE_COMPACT_CHROME
    } else {
        CREATIVE_FULL_CHROME
    };
    // n rows are `n * SLOT_SIZE + (n - 1) * GAP = n * stride - GAP` tall.
    let budget = (content_height - chrome + CREATIVE_SLOT_GAP).max(SLOT_SIZE);
    let rows = (budget / stride).floor() as usize;
    rows.clamp(1, CREATIVE_MAX_ROWS)
}

/// Look up a translation, falling back to the supplied English string when
/// the language table has no entry (mirrors the menus' "blank caption"
/// tolerance but keeps the inventory readable on incomplete tables).
fn translate_or(i18n: &Arc<Mutex<I18n>>, key: &str, fallback: &str) -> String {
    let value = i18n
        .lock()
        .map(|table| table.get(key).to_owned())
        .unwrap_or_default();
    if value.is_empty() {
        fallback.to_owned()
    } else {
        value
    }
}

impl Inventory {
    /// Draw the always-visible hotbar; if `open`, also draw the full inventory
    /// window. `player` is borrowed mutably because clicks transfer items
    /// into / out of `player.inventory_item_stack_mut(...)`.
    pub fn render(
        &mut self,
        ctx: &Context,
        player: &mut Player,
        registry: &BlockRegistry,
        render_registry: &BlockRenderRegistry,
        block_icons: &[TextureId],
        i18n: &Arc<Mutex<I18n>>,
    ) {
        self.render_hotbar(ctx, player, registry, render_registry, block_icons);

        if self.open {
            self.render_full(ctx, player, registry, render_registry, block_icons, i18n);
        }
        // If the inventory is closed while `self.held` is non-empty, the
        // stack stays cached on the cursor and reappears the next time the
        // user opens the inventory. Items don't get lost, and we don't have
        // to deal with a "drop on the world" path right now.
    }

    /// Bottom-of-screen hotbar — 10 slots, the held slot highlighted. Always
    /// rendered, regardless of `open`.
    fn render_hotbar(
        &mut self,
        ctx: &Context,
        player: &mut Player,
        registry: &BlockRegistry,
        render_registry: &BlockRenderRegistry,
        block_icons: &[TextureId],
    ) {
        use crate::client::ui::theme;

        let row = 3;
        let held_idx = player.held_item_stack_index();
        let total_w = 10.0 * SLOT_SIZE + 9.0 * SLOT_GAP;
        egui::Area::new("hotbar".into())
            .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -10.0))
            .interactable(false)
            .show(ctx, |ui| {
                // One rounded glass strip behind all slots: it groups the
                // hotbar into a single HUD element instead of ten floating
                // squares, and keeps the block icons readable over bright
                // terrain.
                let strip_size = vec2(
                    total_w + HOTBAR_PAD * 2.0,
                    SLOT_SIZE + HOTBAR_PAD * 2.0,
                );
                let (strip, _) = ui.allocate_exact_size(strip_size, Sense::hover());
                let dark = ui.visuals().dark_mode;
                let strip_fill = if dark {
                    theme::rgba(14, 16, 22, 150)
                } else {
                    theme::rgba(255, 255, 255, 108)
                };
                let strip_border = if dark {
                    theme::rgba(255, 255, 255, 40)
                } else {
                    theme::rgba(255, 255, 255, 150)
                };
                theme::soft_shadow(
                    ui.painter(),
                    strip,
                    16,
                    if dark {
                        theme::rgba(0, 0, 0, 200)
                    } else {
                        theme::rgba(24, 34, 50, 90)
                    },
                    vec2(0.0, 3.0),
                    6.0,
                );
                theme::surface(ui.painter(), strip, 16, strip_fill, strip_border);

                for col in 0..10 {
                    let slot = *player.inventory_item_stack(row, col);
                    let highlighted = col == held_idx;
                    let slot_rect = Rect::from_min_size(
                        Pos2::new(
                            strip.left() + HOTBAR_PAD + col as f32 * (SLOT_SIZE + SLOT_GAP),
                            strip.top() + HOTBAR_PAD,
                        ),
                        vec2(SLOT_SIZE, SLOT_SIZE),
                    );
                    Self::paint_slot_into(
                        ui.painter(),
                        slot_rect,
                        slot,
                        registry,
                        render_registry,
                        block_icons,
                        highlighted,
                        false,
                    );
                }
            });
    }

    /// Centered window with the upper 3 rows of the inventory plus the hotbar
    /// at the bottom. In creative mode a categorised item catalogue is drawn
    /// above the player's rows. Each slot is interactable with the mouse.
    #[allow(clippy::too_many_lines)] // single-screen UI; splitting hurts more than it helps
    #[allow(clippy::too_many_arguments)] // mirrors `render`; grouping hurts more
    fn render_full(
        &mut self,
        ctx: &Context,
        player: &mut Player,
        registry: &BlockRegistry,
        render_registry: &BlockRenderRegistry,
        block_icons: &[TextureId],
        i18n: &Arc<Mutex<I18n>>,
    ) {
        let creative = player.game_mode() == GameMode::Creative;
        if !creative {
            // Forget the last creative tab so re-entering creative mode
            // starts on the aggregate tab again.
            self.creative_tab = CreativeTab::All;
        }
        // Tight viewports (big UI scale on a small window) drop the three
        // storage rows in creative mode so the catalogue still fits; the
        // hotbar row and shift-click quick-move keep the inventory usable.
        let compact_creative = creative && ctx.content_rect().height() < CREATIVE_COMPACT_BELOW;
        let title = if creative {
            translate_or(i18n, "NEWorld.inventory.creative_title", "Creative Inventory")
        } else {
            translate_or(i18n, "NEWorld.inventory.title", "Inventory")
        };
        // Background dimmer behind the window so the world is muted.
        egui::Area::new("inv_dim".into())
            .anchor(Align2::LEFT_TOP, vec2(0.0, 0.0))
            .interactable(false)
            .order(egui::Order::Background)
            .show(ctx, |ui| {
                let rect = ctx.content_rect();
                ui.painter()
                    .rect_filled(rect, 0.0, Color32::from_black_alpha(120));
            });

        // Panel frame follows the menu design system: translucent surface,
        // hairline border, generous rounding, soft drop shadow.
        let style = ctx.global_style();
        let panel_dark = style.visuals.dark_mode;
        let panel_fill = if panel_dark {
            crate::client::ui::theme::rgba(18, 21, 27, 238)
        } else {
            crate::client::ui::theme::rgba(248, 250, 253, 240)
        };
        let panel_stroke = if panel_dark {
            crate::client::ui::theme::rgba(255, 255, 255, 44)
        } else {
            crate::client::ui::theme::rgba(24, 34, 50, 34)
        };
        let frame = egui::Frame::window(&style)
            .fill(panel_fill)
            .stroke(Stroke::new(1.0_f32, panel_stroke))
            .corner_radius(egui::CornerRadius::same(16))
            .inner_margin(egui::Margin::same(18))
            .shadow(egui::epaint::Shadow {
                offset: [0, 10],
                blur: 32,
                spread: 0,
                color: if panel_dark {
                    crate::client::ui::theme::rgba(0, 0, 0, 170)
                } else {
                    crate::client::ui::theme::rgba(24, 34, 50, 70)
                },
            });

        egui::Window::new(title)
            .id(egui::Id::new("inventory_window"))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .frame(frame)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                if creative {
                    // Infinite catalogue first (MC-style tabs + palette),
                    // then the player's own storage underneath.
                    self.render_creative_section(
                        ui,
                        player,
                        registry,
                        render_registry,
                        block_icons,
                        i18n,
                        compact_creative,
                    );
                    ui.separator();
                }
                if !compact_creative {
                    // Rows 0..3 in inventory order (top to bottom). The
                    // hotbar is row 3 in the player's storage; we render it
                    // last with a visual separator.
                    for row in 0..3 {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            for col in 0..10 {
                                self.handle_slot(
                                    ui,
                                    player,
                                    registry,
                                    render_registry,
                                    block_icons,
                                    row,
                                    col,
                                );
                            }
                        });
                        ui.add_space(2.0);
                    }
                    ui.separator();
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let held_idx = player.held_item_stack_index();
                    for col in 0..10 {
                        let highlighted = col == held_idx;
                        self.handle_slot_with_highlight(
                            ui,
                            player,
                            registry,
                            render_registry,
                            block_icons,
                            3,
                            col,
                            highlighted,
                        );
                    }
                });
                if creative {
                    // One-line interaction legend under the window; wrapped
                    // because the localized string is longer than the grid.
                    let hint = translate_or(
                        i18n,
                        "NEWorld.inventory.creative.hint",
                        "Click: take a stack · Right-click: take one · \
                         Shift+click: to inventory",
                    );
                    let hint = egui::RichText::new(hint)
                        .small()
                        .color(crate::client::ui::theme::muted(ui));
                    ui.add(egui::Label::new(hint).wrap());
                }
            });

        // Held stack follows the cursor. Drawn on top of everything via the
        // `Foreground` layer.
        if !self.held.empty()
            && let Some(pos) = ctx.pointer_latest_pos()
        {
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("inv_cursor"),
            ));
            let rect = Rect::from_min_size(
                Pos2::new(pos.x - SLOT_SIZE * 0.5, pos.y - SLOT_SIZE * 0.5),
                vec2(SLOT_SIZE, SLOT_SIZE),
            );
            Self::paint_slot_into(
                &painter,
                rect,
                self.held,
                registry,
                render_registry,
                block_icons,
                false,
                true,
            );
        }
    }

    /// Draw the creative catalogue: category tabs on top, then a scrollable
    /// grid of every registered block in the selected category.
    ///
    /// The grid is rebuilt from `registry` each frame and never removes an
    /// entry, so every item is infinitely obtainable. Clicks fill the cursor
    /// stack (left = full stack, right = one item); shift-click quick-moves a
    /// full stack into the player's inventory, mirroring MC.
    ///
    /// `compact` is true when the window is too short for the storage rows;
    /// the palette then gets the space they would have used.
    #[allow(clippy::too_many_arguments)] // same shape as `render_full`
    fn render_creative_section(
        &mut self,
        ui: &mut Ui,
        player: &mut Player,
        registry: &BlockRegistry,
        render_registry: &BlockRenderRegistry,
        block_icons: &[TextureId],
        i18n: &Arc<Mutex<I18n>>,
        compact: bool,
    ) {
        use crate::client::ui::theme;

        // A category can disappear when the registry changes underneath us
        // (e.g. a mod reload). Fall back to the aggregate tab instead of
        // painting a permanently empty panel.
        if !self.creative_tab.available(registry) {
            self.creative_tab = CreativeTab::All;
        }

        // ---- Tabs ----
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
            ui.spacing_mut().button_padding = vec2(8.0, 3.0);
            for tab in CreativeTab::ALL {
                if !tab.available(registry) {
                    continue;
                }
                let selected = self.creative_tab == tab;
                let label = translate_or(i18n, tab.i18n_key(), tab.fallback_label());
                let text = egui::RichText::new(label).size(15.0);
                if ui.add(egui::Button::selectable(selected, text)).clicked() {
                    self.creative_tab = tab;
                }
            }
        });
        ui.add_space(2.0);

        // ---- Palette ----
        let rows = creative_palette_rows(ui.ctx().content_rect().height(), compact);
        let palette_height = rows as f32 * SLOT_SIZE + (rows as f32 - 1.0) * CREATIVE_SLOT_GAP;
        let catalog = creative_catalog(registry, self.creative_tab);
        // Always draw a full fixed-size grid (padded with empty placeholders
        // like MC's catalogue), so switching tabs doesn't resize the window.
        // Tabs with more entries than fit scroll.
        let grid_rows = rows.max(catalog.len().div_ceil(CREATIVE_COLS));
        // Picked-up stacks are applied after the grid so the catalogue loop
        // doesn't fight the borrow checker over `self.held`.
        let mut picked: Option<(BlockId, bool)> = None;
        egui::ScrollArea::vertical()
            // Include the tab in the id so switching categories starts the
            // new grid at the top instead of inheriting the old scroll offset.
            .id_salt(("creative_palette", self.creative_tab))
            .max_height(palette_height)
            // Fixed viewport height regardless of how many entries the tab
            // holds (or none at all), so the window doesn't jump when
            // switching categories; width still follows the grid.
            .auto_shrink([true, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(CREATIVE_SLOT_GAP, CREATIVE_SLOT_GAP);
                if catalog.is_empty() {
                    let empty = translate_or(
                        i18n,
                        "NEWorld.inventory.creative.empty",
                        "No blocks in this category yet.",
                    );
                    ui.label(egui::RichText::new(empty).small().color(theme::muted(ui)));
                }
                for row in 0..grid_rows {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = CREATIVE_SLOT_GAP;
                        for col in 0..CREATIVE_COLS {
                            let Some(&id) = catalog.get(row * CREATIVE_COLS + col) else {
                                // Empty placeholder cell.
                                let (rect, _) = ui.allocate_exact_size(
                                    vec2(SLOT_SIZE, SLOT_SIZE),
                                    Sense::hover(),
                                );
                                Self::paint_slot_into(
                                    ui.painter(),
                                    rect,
                                    ItemStack::default(),
                                    registry,
                                    render_registry,
                                    block_icons,
                                    false,
                                    false,
                                );
                                continue;
                            };
                            // Count 1 = no count text: the palette shows the
                            // block art only, like MC's creative catalogue.
                            let stack = ItemStack::new(id, 1);
                            let response = Self::draw_slot(
                                ui,
                                stack,
                                registry,
                                render_registry,
                                block_icons,
                                false,
                                true,
                            );
                            let display_name = registry.get(id).display_name.to_string();
                            let response = response.on_hover_text(display_name);
                            if response.clicked() {
                                if ui.input(|input| input.modifiers.shift) {
                                    // Quick-move: a whole stack straight into
                                    // the player's storage, no cursor round-trip.
                                    player.add_item(ItemStack::new(id, ItemStack::MAX_COUNT));
                                } else {
                                    picked = Some((id, true));
                                }
                            } else if response.secondary_clicked() {
                                picked = Some((id, false));
                            }
                        }
                    });
                }
            });
        if let Some((id, full)) = picked {
            self.take_from_catalog(id, full);
        }
    }

    /// Put a creative-catalogue pick on the cursor: `full` selects a whole
    /// stack (left click), otherwise a single item (right click).
    ///
    /// The catalogue entry itself is never consumed — the palette is rebuilt
    /// from the block registry every frame — so this can be repeated forever.
    fn take_from_catalog(&mut self, id: BlockId, full: bool) {
        let count = if full { ItemStack::MAX_COUNT } else { 1 };
        self.held = ItemStack::new(id, count);
    }

    /// Render one slot with click handling. Pure dispatch wrapper around
    /// [`Self::handle_slot_with_highlight`] with `highlighted=false`.
    #[allow(clippy::too_many_arguments)]
    fn handle_slot(
        &mut self,
        ui: &mut Ui,
        player: &mut Player,
        registry: &BlockRegistry,
        render_registry: &BlockRenderRegistry,
        block_icons: &[TextureId],
        row: usize,
        col: usize,
    ) {
        self.handle_slot_with_highlight(
            ui,
            player,
            registry,
            render_registry,
            block_icons,
            row,
            col,
            false,
        );
    }

    /// Render one slot and react to clicks. Mutates the player's slot and
    /// `self.held` to model the C++ `draw_inventory` interactions:
    ///   * left click + cursor empty + slot non-empty → cursor takes slot.
    ///   * left click + cursor non-empty, same id, slot non-full → cursor
    ///     deposits into slot (capped at MAX_COUNT).
    ///   * left click + ids differ (or one side empty) → swap.
    ///   * right click + cursor non-empty + slot empty/same id → drop one.
    ///   * right click + cursor empty + slot non-empty → take half (rounded up).
    #[allow(clippy::too_many_arguments)] // grouping the args into a struct hurts more than it helps
    fn handle_slot_with_highlight(
        &mut self,
        ui: &mut Ui,
        player: &mut Player,
        registry: &BlockRegistry,
        render_registry: &BlockRenderRegistry,
        block_icons: &[TextureId],
        row: usize,
        col: usize,
        highlighted: bool,
    ) {
        let slot = *player.inventory_item_stack(row, col);
        let response = Self::draw_slot(
            ui,
            slot,
            registry,
            render_registry,
            block_icons,
            highlighted,
            true,
        );

        if response.clicked() {
            self.left_click_slot(player, row, col);
        } else if response.secondary_clicked() {
            self.right_click_slot(player, row, col);
        }
    }

    fn left_click_slot(&mut self, player: &mut Player, row: usize, col: usize) {
        let slot = player.inventory_item_stack_mut(row, col);
        if self.held.empty() {
            // Cursor empty + slot has stuff → cursor takes the whole slot.
            self.held = *slot;
            *slot = ItemStack::default();
        } else if slot.empty() {
            // Cursor non-empty + slot empty → drop everything into slot.
            *slot = self.held;
            self.held = ItemStack::default();
        } else if slot.id == self.held.id {
            // Same id, both non-empty → top up the slot, leftover stays held.
            slot.merge_into(&mut self.held);
        } else {
            // Different ids → swap.
            std::mem::swap(slot, &mut self.held);
        }
    }

    fn right_click_slot(&mut self, player: &mut Player, row: usize, col: usize) {
        let slot = player.inventory_item_stack_mut(row, col);
        if self.held.empty() {
            // Cursor empty + slot non-empty → take half (rounded up so a
            // single item picks itself up rather than nothing).
            if slot.empty() {
                return;
            }
            let take = slot.count / 2 + slot.count % 2;
            self.held = ItemStack::new(slot.id, take);
            slot.count -= take;
            if slot.count == 0 {
                *slot = ItemStack::default();
            }
        } else if slot.empty() {
            // Cursor has items + slot empty → place one.
            *slot = ItemStack::new(self.held.id, 1);
            self.held.count -= 1;
            if self.held.count == 0 {
                self.held = ItemStack::default();
            }
        } else if slot.id == self.held.id && !slot.is_full() {
            // Same id, room left → drop one in.
            slot.count += 1;
            self.held.count -= 1;
            if self.held.count == 0 {
                self.held = ItemStack::default();
            }
        }
    }

    /// Allocate a slot-sized rectangle and paint it. Returns the egui
    /// response so the caller can react to clicks.
    #[allow(clippy::too_many_arguments)] // grouping into a struct hurts more than it helps here
    fn draw_slot(
        ui: &mut Ui,
        stack: ItemStack,
        registry: &BlockRegistry,
        render_registry: &BlockRenderRegistry,
        block_icons: &[TextureId],
        highlighted: bool,
        interactive: bool,
    ) -> egui::Response {
        let sense = if interactive {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, response) = ui.allocate_exact_size(vec2(SLOT_SIZE, SLOT_SIZE), sense);
        let hovered = response.hovered();
        Self::paint_slot_into(
            ui.painter(),
            rect,
            stack,
            registry,
            render_registry,
            block_icons,
            highlighted,
            hovered,
        );
        response
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_slot_into(
        painter: &egui::Painter,
        rect: Rect,
        stack: ItemStack,
        registry: &BlockRegistry,
        render_registry: &BlockRenderRegistry,
        block_icons: &[TextureId],
        highlighted: bool,
        hovered: bool,
    ) {
        // Source the theme from the painter's context so the inventory
        // tracks the live `Config::dark_theme` setting without each call
        // site having to thread the bool through.
        let dark = painter.ctx().global_style().visuals.dark_mode;
        let (bg, border, fallback_text, count_text, count_shadow) =
            slot_palette(dark, highlighted, hovered);
        let radius = egui::CornerRadius::same(9);
        if highlighted {
            // Held slot: an accent halo under the slot plus a 2 px accent
            // ring. The halo bleeds into the 4 px inter-slot gap, which is
            // exactly the "selected" cue without shifting the grid.
            painter.rect_filled(
                rect.expand(2.0),
                egui::CornerRadius::same(11),
                crate::client::ui::theme::fade(crate::client::ui::theme::ACCENT, 0.32),
            );
        }
        painter.rect_filled(rect, radius, bg);
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(if highlighted { 2.0_f32 } else { 1.0_f32 }, border),
            egui::StrokeKind::Inside,
        );

        if stack.empty() || stack.id == BlockId::default() {
            return;
        }

        let info = registry.get(stack.id);
        // Block icon — face(0) is the front-facing texture index in the
        // block-diffuse atlas. Fall back to a centred letter abbreviation
        // when the icon would be out of range (registries with more block
        // ids than texture layers, or block_icons not yet populated in the
        // unit tests).
        let layer = render_registry.face(stack.id, 0).0 as usize;
        if let Some(tex_id) = block_icons.get(layer) {
            // Inset so the slot border and radius stay visible around the
            // block art.
            let icon_rect = rect.shrink(5.0);
            painter.image(
                *tex_id,
                icon_rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            let label = abbreviate(&info.display_name);
            painter.text(
                rect.center() + vec2(0.0, -4.0),
                Align2::CENTER_CENTER,
                label,
                FontId::proportional(17.0),
                fallback_text,
            );
        }
        // Count in the bottom-right corner. Drawn over the icon with a
        // small contrasting drop-shadow so it stays readable against any
        // block art on either theme.
        if stack.count > 1 {
            let text = format!("{}", stack.count);
            let pos = rect.right_bottom() + vec2(-3.0, -2.0);
            painter.text(
                pos + vec2(1.0, 1.0),
                Align2::RIGHT_BOTTOM,
                &text,
                FontId::proportional(12.5),
                count_shadow,
            );
            painter.text(
                pos,
                Align2::RIGHT_BOTTOM,
                text,
                FontId::proportional(12.5),
                count_text,
            );
        }
    }
}

/// Pick the per-slot palette for a given theme + state combo. Returns
/// `(background, border, fallback_text, count_text, count_shadow)`.
///
/// Slots are translucent glass so the block icons sit on the world rather
/// than on a second opaque layer; the held slot mixes toward the UI accent
/// so the HUD reads as part of the same design system as the menus.
fn slot_palette(
    dark: bool,
    highlighted: bool,
    hovered: bool,
) -> (Color32, Color32, Color32, Color32, Color32) {
    use crate::client::ui::theme;

    let idle = if dark {
        theme::rgba(255, 255, 255, 18)
    } else {
        theme::rgba(255, 255, 255, 210)
    };
    let hover = if dark {
        theme::rgba(255, 255, 255, 40)
    } else {
        theme::rgba(255, 255, 255, 246)
    };
    let mut bg = if hovered { hover } else { idle };
    let mut border = if dark {
        theme::rgba(255, 255, 255, 48)
    } else {
        theme::rgba(24, 34, 50, 46)
    };
    if highlighted {
        bg = theme::mix(bg, theme::ACCENT, if dark { 0.30 } else { 0.38 });
        border = theme::ACCENT;
    }
    (
        bg,
        border,
        if dark {
            theme::TEXT_ON_DARK
        } else {
            theme::TEXT_ON_LIGHT
        },
        if dark {
            Color32::WHITE
        } else {
            theme::TEXT_ON_LIGHT
        },
        if dark {
            theme::rgba(0, 0, 0, 190)
        } else {
            theme::rgba(255, 255, 255, 200)
        },
    )
}

/// Pick a short, readable label for a block name. Used as the fallback when
/// no atlas icon is registered for the block id (e.g. unit tests). Strips the
/// leading capital of multi-word names ("Stone Bricks" → "SB") and truncates
/// otherwise.
fn abbreviate(name: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().collect();
    if words.len() >= 2 {
        words
            .iter()
            .filter_map(|w| w.chars().next())
            .map(|c| c.to_ascii_uppercase())
            .take(3)
            .collect()
    } else {
        let mut chars = name.chars();
        let first = chars.next().map_or('?', |c| c.to_ascii_uppercase());
        let rest: String = chars.take(2).collect();
        format!("{first}{rest}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::blocks::BlockInfo;
    use crate::core::game::base_blocks::register_base_blocks;

    /// Fresh registry holding only the 18 base-game blocks.
    fn base_registry() -> (BlockRegistry, crate::core::game::base_blocks::BaseBlocks) {
        let mut registry = BlockRegistry::new();
        let base = register_base_blocks(&mut registry);
        (registry, base)
    }

    #[test]
    fn abbreviate_single_word_returns_first_three_chars() {
        assert_eq!(abbreviate("stone"), "Sto");
        assert_eq!(abbreviate("dirt"), "Dir");
        assert_eq!(abbreviate("a"), "A");
    }

    #[test]
    fn abbreviate_multi_word_uses_initials() {
        assert_eq!(abbreviate("stone bricks"), "SB");
        assert_eq!(abbreviate("nether stone bricks"), "NSB");
    }

    #[test]
    fn creative_catalog_all_contains_every_registered_block_sorted_by_name() {
        let (registry, base) = base_registry();
        let catalog = creative_catalog(&registry, CreativeTab::All);
        assert_eq!(catalog.len(), 18);
        // No empty slot in the catalogue.
        assert!(!catalog.contains(&BlockId::default()));
        // Every base block id is present exactly once.
        for id in base.all() {
            assert_eq!(catalog.iter().filter(|&&candidate| candidate == id).count(), 1);
        }
        // Sorted by display name, case-sensitive at the first char.
        let names: Vec<&str> = catalog
            .iter()
            .map(|id| registry.get(*id).display_name.as_ref())
            .collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted);
    }

    #[test]
    fn creative_catalog_filters_by_category() {
        let (registry, base) = base_registry();
        let natural = creative_catalog(&registry, CreativeTab::Category(CreativeCategory::Natural));
        assert!(natural.contains(&base.grass));
        assert!(natural.contains(&base.dirt));
        assert!(natural.contains(&base.sand));
        assert!(!natural.contains(&base.stone));
        assert!(!natural.contains(&base.tnt));

        let functional =
            creative_catalog(&registry, CreativeTab::Category(CreativeCategory::Functional));
        assert_eq!(functional, vec![base.tnt]);
    }

    #[test]
    fn creative_catalog_includes_unclassified_blocks_in_misc_only() {
        let (mut registry, _) = base_registry();
        // A mod-style block that never picks a tab.
        let modded = registry.add(BlockInfo::new("mod.gizmo", "Gizmo"));
        let misc =
            creative_catalog(&registry, CreativeTab::Category(CreativeCategory::Miscellaneous));
        assert_eq!(misc, vec![modded]);
        // …and it still appears on the aggregate tab.
        assert!(creative_catalog(&registry, CreativeTab::All).contains(&modded));
    }

    #[test]
    fn empty_category_tabs_are_hidden_until_a_block_uses_them() {
        let (mut registry, _) = base_registry();
        assert!(!CreativeTab::Category(CreativeCategory::Miscellaneous).available(&registry));
        // The aggregate tab is always available.
        assert!(CreativeTab::All.available(&registry));
        // Registering one block in the category makes its tab appear.
        registry.add(
            BlockInfo::new("mod.gizmo", "Gizmo")
                .creative_category(CreativeCategory::Miscellaneous),
        );
        assert!(CreativeTab::Category(CreativeCategory::Miscellaneous).available(&registry));
    }

    #[test]
    fn tab_i18n_keys_and_fallbacks_are_distinct() {
        let keys: Vec<&str> = CreativeTab::ALL.iter().map(|tab| tab.i18n_key()).collect();
        let labels: Vec<&str> = CreativeTab::ALL.iter().map(|tab| tab.fallback_label()).collect();
        assert_eq!(keys.len(), CreativeTab::ALL.len());
        for (index, key) in keys.iter().enumerate() {
            assert!(key.starts_with("NEWorld.inventory.tab."));
            assert!(!labels[index].is_empty());
            // No duplicate keys / duplicate English labels.
            assert!(!keys[..index].contains(key));
            assert!(!labels[..index].contains(&labels[index]));
        }
    }

    /// Height the palette needs for `rows` rows, mirroring the render code.
    fn palette_height(rows: usize) -> f32 {
        rows as f32 * SLOT_SIZE + (rows as f32 - 1.0) * CREATIVE_SLOT_GAP
    }

    #[test]
    fn palette_rows_are_clamped_and_fit_the_viewport_budget() {
        // Tall viewports get the full grid cap.
        assert_eq!(creative_palette_rows(10_000.0, false), CREATIVE_MAX_ROWS);
        assert_eq!(creative_palette_rows(10_000.0, true), CREATIVE_MAX_ROWS);
        // Tiny viewports still get one usable row.
        assert_eq!(creative_palette_rows(1.0, false), 1);
        assert_eq!(creative_palette_rows(1.0, true), 1);

        for height in [330.0, 369.0, 430.0, 461.5, 600.0, 720.0] {
            let full = creative_palette_rows(height, false);
            let compact = creative_palette_rows(height, true);
            assert!((1..=CREATIVE_MAX_ROWS).contains(&full));
            assert!((1..=CREATIVE_MAX_ROWS).contains(&compact));
            // Dropping the storage rows never hurts the palette.
            assert!(compact >= full);
        }

        // Above the chrome floor the computed palette must fit on screen.
        for height in [430.0, 461.5, 600.0, 720.0] {
            let full = creative_palette_rows(height, false);
            assert!(
                palette_height(full) + CREATIVE_FULL_CHROME <= height + 0.01,
                "full layout overflows at {height}pt: {full} rows"
            );
        }
        for height in [330.0, 369.0, 430.0, 461.5, 600.0, 720.0] {
            let compact = creative_palette_rows(height, true);
            assert!(
                palette_height(compact) + CREATIVE_COMPACT_CHROME <= height + 0.01,
                "compact layout overflows at {height}pt: {compact} rows"
            );
        }
    }

    #[test]
    fn palette_grid_covers_the_whole_catalog_for_base_blocks() {
        let (registry, _) = base_registry();
        let catalog = creative_catalog(&registry, CreativeTab::All);
        // 18 base blocks fit in two 10-wide rows — no scrolling needed.
        assert_eq!(catalog.len().div_ceil(CREATIVE_COLS), 2);
    }

    #[test]
    fn catalog_pick_puts_a_full_or_single_stack_on_the_cursor() {
        let mut inventory = Inventory::default();
        let stone = BlockId::new(15);

        // Left click: a whole stack.
        inventory.take_from_catalog(stone, true);
        assert_eq!(
            inventory.held,
            ItemStack::new(stone, ItemStack::MAX_COUNT)
        );
        // Right click: exactly one item.
        inventory.take_from_catalog(stone, false);
        assert_eq!(inventory.held, ItemStack::new(stone, 1));
        // Unlimited: picking the same entry again refills the cursor even
        // after the stack would have been "used" elsewhere.
        inventory.held = ItemStack::default();
        inventory.take_from_catalog(stone, true);
        assert_eq!(inventory.held.count, ItemStack::MAX_COUNT);
        assert_eq!(inventory.held.id, stone);
    }
}
