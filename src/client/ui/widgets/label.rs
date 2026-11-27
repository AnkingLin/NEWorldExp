//! Label — a leaf element drawn directly via `egui::Painter` (not via
//! `ui.put`, so we don't pay for egui's widget allocation machinery for
//! something that's purely visual).
//!
//! Supports the three text roles the menus need:
//!
//! * **heading** — screen captions; the [`TextStyle::Heading`] size, body
//!   colour and an automatic soft drop shadow so it stays legible on the
//!   busy blurred backdrop.
//! * **body** — default; the configured [`TextStyle::Body`] size.
//! * **muted** — de-emphasised footnotes and hints.

use std::sync::Arc;

use egui::epaint::text::Galley;
use egui::{Color32, Context, FontId, Pos2, TextStyle, Ui, Vec2};

use crate::client::ui::layout::{Constraint, Element, Point, Size};
use crate::client::ui::theme;

pub struct Label<'a> {
    text: &'a str,
    font: Option<FontId>,
    style: Option<TextStyle>,
    color: Option<Color32>,
    muted: bool,
    shadow: bool,
    galley: Option<Arc<Galley>>,
}

impl<'a> Label<'a> {
    pub fn new(text: &'a str) -> Self {
        Self {
            text,
            font: None,
            style: None,
            color: None,
            muted: false,
            shadow: false,
            galley: None,
        }
    }

    /// Render at an explicit font.
    pub fn font(mut self, id: FontId) -> Self {
        self.font = Some(id);
        self
    }

    /// Render at one of the theme's [`TextStyle`] sizes.
    pub fn style(mut self, style: TextStyle) -> Self {
        self.style = Some(style);
        self
    }

    /// Screen-caption role: heading size + body colour + drop shadow.
    pub fn heading(mut self) -> Self {
        self.style = Some(TextStyle::Heading);
        self.shadow = true;
        self
    }

    /// De-emphasised role: muted colour at body size.
    pub fn muted(mut self) -> Self {
        self.muted = true;
        self
    }

    /// Override the colour (e.g. [`theme::DANGER`] for an error line).
    pub fn color(mut self, c: Color32) -> Self {
        self.color = Some(c);
        self
    }

    /// Force the soft drop shadow on or off. Headings enable it by default;
    /// text sitting on its own filled surface should leave it off.
    pub fn shadow(mut self, enabled: bool) -> Self {
        self.shadow = enabled;
        self
    }

    fn resolved_font(&self, ctx: &Context) -> FontId {
        if let Some(font) = &self.font {
            return font.clone();
        }
        match &self.style {
            Some(style) => style.resolve(&ctx.global_style()),
            None => default_body_font(ctx),
        }
    }

    fn resolved_color(&self, _ctx: &Context) -> Color32 {
        if let Some(c) = self.color {
            return c;
        }
        // Labels are painted straight onto the menu backdrop, which is
        // dimmed in both themes — so they are always light type.
        if self.muted {
            return theme::ON_BACKDROP_MUTED;
        }
        theme::ON_BACKDROP
    }
}

impl<'a> Element for Label<'a> {
    fn layout(&mut self, ctx: &Context, c: Constraint) -> Size {
        let font = self.resolved_font(ctx);
        let color = self.resolved_color(ctx);
        // `layout_no_wrap` is a `&mut` method on FontsView (it memoizes
        // galleys), so we go through `fonts_mut`. The returned Arc is
        // cheap to keep around for the show pass.
        let galley = ctx.fonts_mut(|f| f.layout_no_wrap(self.text.into(), font, color));
        let s = galley.size();
        let size = Size::new(s.x.min(c.max_width), s.y.min(c.max_height));
        self.galley = Some(galley);
        size
    }

    fn show(&mut self, ui: &mut Ui, origin: Point) {
        if let Some(g) = &self.galley {
            let color = self.resolved_color(ui.ctx());
            // egui lays text out by the line box (ascent + descent), which
            // leaves CJK glyphs sitting high inside a centred row. Shift the
            // draw so the *ink* is centred in the box the layout reserved —
            // every parent then centres the text optically for free.
            let ink = g.mesh_bounds;
            let dy = if ink.is_finite() {
                g.size().y * 0.5 - ink.center().y
            } else {
                0.0
            };
            let pos = Pos2::new(origin.x, origin.y + dy);

            if self.shadow {
                let shadow = theme::rgba(0, 0, 0, 160);
                ui.painter()
                    .galley(pos + Vec2::new(0.0, 1.0), g.clone(), shadow);
            }
            ui.painter().galley(pos, g.clone(), color);

            // Screen captions get a short accent rule underneath, which is
            // what stops the header from reading as a stray line of text
            // floating over the backdrop. Kept to a fraction of the text
            // width so it works for both short captions and longer ones.
            if matches!(self.style, Some(TextStyle::Heading)) {
                let text_w = g.size().x;
                let rule_w = (text_w * 0.30).clamp(20.0, 96.0);
                let ink_bottom = if ink.is_finite() {
                    ink.max.y
                } else {
                    g.size().y
                };
                let rule = egui::Rect::from_min_size(
                    Pos2::new(pos.x + (text_w - rule_w) * 0.5, pos.y + ink_bottom + 4.0),
                    Vec2::new(rule_w, 2.0),
                );
                ui.painter().rect_filled(
                    rule,
                    egui::CornerRadius::same(1),
                    theme::fade(theme::ACCENT, 0.85),
                );
            }
        }
    }
}

/// Resolve the default body font from the context's global style. Used by
/// every widget that needs to draw text but doesn't specify a font explicitly.
fn default_body_font(ctx: &Context) -> FontId {
    TextStyle::Body.resolve(&ctx.global_style())
}
