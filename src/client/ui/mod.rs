//! UI infrastructure — Rust-specific layout engine and widget set.
//!
//! Three halves:
//!
//! * [`theme`] — the design system: palette, typography scale, corner
//!   radii, the menu backdrop and shared painting helpers. Every visual
//!   constant the UI uses lives here, so the whole game reads as one
//!   product instead of stock egui chrome.
//! * [`layout`] — the core abstractions: geometry types ([`Point`],
//!   [`Size`], [`Constraint`], [`Alignment`]) and the [`Element`] trait
//!   that every widget implements. No widget-specific code lives here.
//! * [`widgets`] — the concrete elements: containers (Padding, Sizer,
//!   Spacer, Aligned, Flex, ScrollView) and atomic widget leaves (Label,
//!   Button, SelectButton, Slider, TextEdit), plus the top-level
//!   `run` / `run_overlay` entry points. Re-exports the core types from
//!   [`layout`] so menu authors can pull everything from one namespace.
//!
//! [`Point`]: layout::Point
//! [`Size`]: layout::Size
//! [`Constraint`]: layout::Constraint
//! [`Alignment`]: layout::Alignment
//! [`Element`]: layout::Element

use egui::Context;

use layout::{Constraint, Element, Point};

pub mod font;
pub mod layout;
pub mod theme;
pub mod widgets;

/// Build, layout, and show a single-frame view inside a transparent
/// `CentralPanel`. The root is taken by value (any concrete `E: Element`)
/// so no boxing happens at the top of the tree — it's monomorphised per
/// call site. Theming follows `ctx.global_style().visuals`; see
/// [`theme::apply`] for the design system that populates it.
///
/// The panel frame is forced to a transparent fill so whatever was drawn
/// to the surface before the egui pass — the rotating menu-background
/// (out-of-game) or the live world (paused in-game) — shows through.
/// [`theme::paint_backdrop`] is painted *under* the widget content (via
/// the same painter, before the layout root paints): a base dimmer plus a
/// four-sided vignette. That single surface is what makes every screen
/// share the same "designed" backdrop instead of relying on a flat scrim,
/// and it darkens the corners so the centred menu column keeps the eye.
/// Used by every menu screen including the in-game pause menu.
pub fn show<E: Element>(ctx: &Context, mut root: E) {
    egui::Area::new(egui::Id::new("root")).show(ctx, |ui| {
        let rect = ui.content_rect();
        theme::paint_backdrop(ui, rect);
        root.layout(ctx, Constraint::new(rect.width(), rect.height()));
        root.show(ui, Point::new(rect.min.x, rect.min.y));
    });
}
