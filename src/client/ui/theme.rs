//! Central visual design system for the game UI.
//!
//! Before this module every widget leaned on egui's stock [`Visuals`],
//! which is designed for editor tooling, not for a game: flat grey
//! rectangles, tiny text, no accent colour and no depth. This module owns
//! the single source of truth for the game's look:
//!
//! * **Palette** — one warm amber accent (the only saturated hue in the
//!   UI, so primary actions never compete with the world behind them)
//!   plus neutral "glass" chrome that works over both the bright sky-cube
//!   menu backdrop and the dark in-game world.
//! * **Typography scale** — one size per [`TextStyle`], tuned for the
//!   bundled CJK font and a 1280×720 default window.
//! * **Geometry** — corner radii shared by every widget.
//! * **Backdrop** — the layered dimmer + vignette painted behind every
//!   menu, which is what makes the menus read as a designed surface
//!   instead of text floating on a blurred screenshot.
//! * **Painting helpers** — colour interpolation, soft shadows and
//!   gradients reused by the custom-painted widgets ([`super::widgets`]).
//!
//! Everything is theme-aware. [`apply`] is invoked every frame with the
//! live `Config::dark_theme` flag, so the options-screen theme toggle
//! takes effect immediately and no widget has to cache colours.

use std::collections::BTreeMap;

use egui::epaint::{Mesh, Vertex, WHITE_UV};
use egui::style::WidgetVisuals;
use egui::{
    Color32, Context, CornerRadius, FontId, Painter, Rect, Shadow, Stroke, StrokeKind, TextStyle,
    ThemePreference, Ui, Vec2, Visuals,
};

// ---------------------------------------------------------------------------
// Palette
// ---------------------------------------------------------------------------

/// Warm amber accent. Reads as gold against the daytime landscape behind
/// the menus and stays legible on the dark in-game scrim.
pub const ACCENT: Color32 = Color32::from_rgb(0xE8, 0xA3, 0x3D);
/// Hover state for accent-filled surfaces.
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(0xF5, 0xBC, 0x66);
/// Pressed state for accent-filled surfaces.
pub const ACCENT_PRESSED: Color32 = Color32::from_rgb(0xCB, 0x87, 0x24);
/// Foreground on top of an [`ACCENT`] fill — near-black warm brown, not
/// pure black, so it doesn't look like a rendering hole.
pub const ON_ACCENT: Color32 = Color32::from_rgb(0x1B, 0x12, 0x04);

/// Body text on the dark theme.
pub const TEXT_ON_DARK: Color32 = Color32::from_rgb(0xEC, 0xEF, 0xF4);
/// Body text on the light theme.
pub const TEXT_ON_LIGHT: Color32 = Color32::from_rgb(0x1B, 0x23, 0x2E);
/// Secondary/de-emphasised text on the dark theme.
pub const MUTED_ON_DARK: Color32 = Color32::from_rgb(0xA6, 0xAE, 0xBA);
/// Secondary/de-emphasised text on the light theme.
pub const MUTED_ON_LIGHT: Color32 = Color32::from_rgb(0x56, 0x62, 0x70);
/// Type painted directly on the menu backdrop. Both themes dim the scene
/// behind the UI, so this is always light — only text sitting on an actual
/// control surface follows the theme.
pub const ON_BACKDROP: Color32 = Color32::from_rgb(0xF2, 0xF4, 0xF8);
/// De-emphasised type on the backdrop (corner hints, footnotes).
pub const ON_BACKDROP_MUTED: Color32 = Color32::from_rgb(0xC2, 0xC9, 0xD4);
/// Error/destructive text.
pub const DANGER: Color32 = Color32::from_rgb(0xE8, 0x6A, 0x5E);
/// Warning text.
pub const WARNING: Color32 = Color32::from_rgb(0xF2, 0xC0, 0x5E);

// ---------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------

/// Corner radius for buttons, sliders and other interactive chrome.
pub const RADIUS: u8 = 12;
/// Corner radius for panels/cards.
pub const RADIUS_CARD: u8 = 14;
/// Corner radius for pill-shaped controls (list rows).
pub const RADIUS_ROW: u8 = 11;

/// Horizontal inset for text painted inside a button.
pub const BUTTON_TEXT_INSET: f32 = 16.0;

// ---------------------------------------------------------------------------
// Colour helpers
// ---------------------------------------------------------------------------

/// `Color32` literal from straight (unmultiplied) RGBA.
pub fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// RGB literal helper for the palette section.
const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// Interpolate two colours in straight sRGB space. `t = 0` yields `a`,
/// `t = 1` yields `b`; `t` is clamped. Used for hover/press transitions
/// so animation stays perceptually monotonic (unlike interpolating
/// premultiplied bytes, which drags dark halos in at low alpha).
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let a = a.to_srgba_unmultiplied();
    let b = b.to_srgba_unmultiplied();
    let lerp = |i: usize| {
        let av = a[i] as f32;
        let bv = b[i] as f32;
        (av + (bv - av) * t).round().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_unmultiplied(lerp(0), lerp(1), lerp(2), lerp(3))
}

/// Multiply a colour's alpha channel by `f` (clamped to `[0, 1]`).
pub fn fade(color: Color32, f: f32) -> Color32 {
    let [r, g, b, a] = color.to_srgba_unmultiplied();
    let alpha = (a as f32 * f.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgba_unmultiplied(r, g, b, alpha)
}

/// Body type for text drawn on the menu backdrop (see [`ON_BACKDROP`]).
#[inline]
pub const fn on_backdrop() -> Color32 {
    ON_BACKDROP
}

/// Muted type for text drawn on the menu backdrop.
#[inline]
pub const fn on_backdrop_muted() -> Color32 {
    ON_BACKDROP_MUTED
}

/// Whether the active style is the dark theme.
#[inline]
pub fn is_dark(ui: &Ui) -> bool {
    ui.visuals().dark_mode
}

/// Primary body text colour for the active theme.
#[inline]
pub fn text(ui: &Ui) -> Color32 {
    if is_dark(ui) {
        TEXT_ON_DARK
    } else {
        TEXT_ON_LIGHT
    }
}

/// De-emphasised text colour for the active theme.
#[inline]
pub fn muted(ui: &Ui) -> Color32 {
    if is_dark(ui) {
        MUTED_ON_DARK
    } else {
        MUTED_ON_LIGHT
    }
}

/// [`muted`] for callers that only have a [`egui::Style`] (e.g. widget
/// `layout` passes, which run before a `Ui` exists).
#[inline]
pub fn muted_from_style(style: &egui::Style) -> Color32 {
    if style.visuals.dark_mode {
        MUTED_ON_DARK
    } else {
        MUTED_ON_LIGHT
    }
}

// ---------------------------------------------------------------------------
// Theme application
// ---------------------------------------------------------------------------

/// Re-apply the whole design system to `ctx`. Cheap enough to call every
/// frame (egui diffs the style internally); the app does so from
/// `apply_config` so the theme toggle and `ui_scale` changes are live.
pub fn apply(ctx: &Context, dark: bool) {
    ctx.set_theme(if dark {
        ThemePreference::Dark
    } else {
        ThemePreference::Light
    });
    // Write both theme slots so a later toggle doesn't briefly show the
    // stock egui style for one frame.
    ctx.all_styles_mut(|style| {
        style.visuals = visuals(dark);
        style.text_styles = text_styles();
        style.spacing.button_padding = Vec2::new(14.0, 6.0);
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.slider_width = 104.0;
        style.interaction.selectable_labels = false;
    });
}

/// Typography scale.
///
/// Deliberately only **three** sizes ship: one heading size, one size for
/// every piece of control text (button labels, setting names, numeric
/// values, list rows, inputs) and one size for fine print. Having a label
/// and its value render at different sizes is the fastest way to make a UI
/// feel assembled rather than designed, so `Body` and `Button` are the same
/// size and `Slider` pins the numeric readout to `Body` as well.
pub fn text_styles() -> BTreeMap<TextStyle, FontId> {
    let mut styles = BTreeMap::new();
    styles.insert(TextStyle::Small, FontId::proportional(12.5));
    styles.insert(TextStyle::Body, FontId::proportional(CONTROL_SIZE));
    styles.insert(TextStyle::Button, FontId::proportional(CONTROL_SIZE));
    styles.insert(TextStyle::Monospace, FontId::monospace(15.0));
    styles.insert(TextStyle::Heading, FontId::proportional(HEADING_SIZE));
    styles
}

/// Size of every control label (buttons, settings, values, rows).
pub const CONTROL_SIZE: f32 = 17.0;
/// Size of screen captions.
pub const HEADING_SIZE: f32 = 24.0;

/// Build the full [`Visuals`] for one theme.
pub fn visuals(dark: bool) -> Visuals {
    let mut v = if dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    v.dark_mode = dark;

    let radius = CornerRadius::same(RADIUS);
    let body = if dark { TEXT_ON_DARK } else { TEXT_ON_LIGHT };
    let weak = if dark { MUTED_ON_DARK } else { MUTED_ON_LIGHT };

    // Neutral "glass" chrome. Dark theme: white at low alpha over the
    // dimmed backdrop. Light theme: frosted white with a cool hairline.
    let (weak_idle, weak_hover, weak_active) = if dark {
        (
            rgba(255, 255, 255, 20),
            rgba(255, 255, 255, 40),
            rgba(255, 255, 255, 56),
        )
    } else {
        (rgba(255, 255, 255, 232), rgba(255, 255, 255, 255), rgba(255, 255, 255, 255))
    };
    let (stroke_idle, stroke_hover) = if dark {
        (rgba(255, 255, 255, 44), rgba(255, 255, 255, 92))
    } else {
        (rgba(24, 34, 50, 38), rgba(24, 34, 50, 76))
    };

    v.widgets.inactive = WidgetVisuals {
        bg_fill: if dark {
            rgba(255, 255, 255, 14)
        } else {
            rgba(255, 255, 255, 204)
        },
        weak_bg_fill: weak_idle,
        bg_stroke: Stroke::new(1.0_f32, stroke_idle),
        corner_radius: radius,
        fg_stroke: Stroke::new(1.0_f32, body),
        expansion: 0.0,
    };
    v.widgets.hovered = WidgetVisuals {
        bg_fill: if dark {
            rgba(255, 255, 255, 26)
        } else {
            rgba(255, 255, 255, 240)
        },
        weak_bg_fill: weak_hover,
        bg_stroke: Stroke::new(1.0_f32, stroke_hover),
        corner_radius: radius,
        fg_stroke: Stroke::new(1.0_f32, if dark { Color32::WHITE } else { TEXT_ON_LIGHT }),
        expansion: 0.0,
    };
    v.widgets.active = WidgetVisuals {
        bg_fill: if dark {
            rgba(255, 255, 255, 38)
        } else {
            rgba(236, 241, 248, 255)
        },
        weak_bg_fill: weak_active,
        // The accent ring is the only "this is live" cue in the UI.
        bg_stroke: Stroke::new(1.0_f32, ACCENT),
        corner_radius: radius,
        fg_stroke: Stroke::new(1.0_f32, if dark { Color32::WHITE } else { TEXT_ON_LIGHT }),
        expansion: 0.0,
    };
    v.widgets.open = v.widgets.hovered;

    v.widgets.noninteractive = WidgetVisuals {
        bg_fill: Color32::TRANSPARENT,
        weak_bg_fill: Color32::TRANSPARENT,
        bg_stroke: Stroke::NONE,
        corner_radius: radius,
        fg_stroke: Stroke::new(1.0_f32, body),
        expansion: 0.0,
    };

    v.selection.bg_fill = ACCENT;
    v.selection.stroke = Stroke::new(1.0_f32, ON_ACCENT);
    v.hyperlink_color = if dark { ACCENT_HOVER } else { rgb(0xA9, 0x6A, 0x14) };
    v.faint_bg_color = if dark {
        rgba(255, 255, 255, 10)
    } else {
        rgba(24, 34, 50, 12)
    };
    v.extreme_bg_color = if dark {
        rgba(6, 8, 12, 210)
    } else {
        rgba(255, 255, 255, 225)
    };
    // Text fields use the same frosted surface as buttons so a form row and
    // an action row read as one control family.
    v.text_edit_bg_color = Some(if dark {
        rgba(255, 255, 255, 24)
    } else {
        rgba(255, 255, 255, 205)
    });
    v.code_bg_color = v.extreme_bg_color;
    v.warn_fg_color = WARNING;
    v.error_fg_color = DANGER;
    v.panel_fill = Color32::TRANSPARENT;
    v.window_fill = if dark {
        rgba(20, 23, 29, 244)
    } else {
        rgba(250, 251, 253, 246)
    };
    v.window_stroke = Stroke::new(
        1.0_f32,
        if dark {
            rgba(255, 255, 255, 40)
        } else {
            rgba(24, 34, 50, 28)
        },
    );
    v.window_corner_radius = CornerRadius::same(RADIUS_CARD);
    v.menu_corner_radius = CornerRadius::same(RADIUS);
    v.override_text_color = Some(body);
    v.weak_text_color = Some(weak);
    v.weak_text_alpha = 1.0;
    v.slider_trailing_fill = true;
    v.striped = false;
    v.disabled_alpha = 0.42;
    let shadow = Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: if dark {
            rgba(0, 0, 0, 130)
        } else {
            rgba(24, 34, 50, 45)
        },
    };
    v.window_shadow = shadow;
    v.popup_shadow = shadow;
    v
}

// ---------------------------------------------------------------------------
// Backdrop
// ---------------------------------------------------------------------------

/// Paint the layered backdrop behind every menu: a base dimmer that pushes
/// the world/haze back, plus a four-sided vignette that frames the centred
/// menu column and keeps the eye on it.
///
/// Called from [`crate::ui::show`] *before* the widget tree paints, on the
/// same painter, so widgets compose on top.
pub fn paint_backdrop(ui: &Ui, rect: Rect) {
    let painter = ui.painter();
    let dark = is_dark(ui);

    // 1. Base dimmer. Dark theme pulls toward black; light theme lays a cool
    //    slate wash over the scene — enough to make the glass chrome read as
    //    a lit surface, not so much that the world disappears.
    let base = if dark {
        rgba(6, 8, 12, 168)
    } else {
        rgba(38, 50, 66, 118)
    };
    painter.rect_filled(rect, CornerRadius::ZERO, base);

    // 2. Vignette — darker toward every edge, so the middle reads as the
    //    focal area and the corners recede. This is what gives the menus
    //    their "framed on a backdrop" feel instead of floating text.
    let edge = if dark {
        rgba(0, 0, 0, 205)
    } else {
        rgba(10, 16, 26, 180)
    };
    let clear = fade(edge, 0.0);
    let w = rect.width();
    let h = rect.height();

    let top = Rect::from_min_max(rect.min, egui::pos2(rect.max.x, rect.min.y + h * 0.38));
    fill_vertical(painter, top, edge, clear);

    let bottom = Rect::from_min_max(egui::pos2(rect.min.x, rect.max.y - h * 0.44), rect.max);
    fill_vertical(painter, bottom, clear, edge);

    let left = Rect::from_min_max(rect.min, egui::pos2(rect.min.x + w * 0.20, rect.max.y));
    fill_horizontal(painter, left, edge, clear);

    let right = Rect::from_min_max(egui::pos2(rect.max.x - w * 0.20, rect.min.y), rect.max);
    fill_horizontal(painter, right, clear, edge);
}

/// Vertical two-stop gradient fill (top → bottom).
pub fn fill_vertical(painter: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    fill_corners(painter, rect, top, top, bottom, bottom);
}

/// Horizontal two-stop gradient fill (left → right).
pub fn fill_horizontal(painter: &Painter, rect: Rect, left: Color32, right: Color32) {
    fill_corners(painter, rect, left, right, left, right);
}

/// Four-corner gradient fill. egui has no gradient shape, but a two-triangle
/// mesh with per-vertex colours interpolates exactly, which is what the
/// backdrop vignette and any future tinted surface needs.
fn fill_corners(
    painter: &Painter,
    rect: Rect,
    top_left: Color32,
    top_right: Color32,
    bottom_left: Color32,
    bottom_right: Color32,
) {
    let vertex = |pos: egui::Pos2, color: Color32| Vertex {
        pos,
        uv: WHITE_UV,
        color,
    };
    let mesh = Mesh {
        indices: vec![0, 1, 2, 2, 1, 3],
        vertices: vec![
            vertex(rect.left_top(), top_left),
            vertex(rect.right_top(), top_right),
            vertex(rect.left_bottom(), bottom_left),
            vertex(rect.right_bottom(), bottom_right),
        ],
        texture_id: egui::TextureId::default(),
    };
    painter.add(egui::Shape::mesh(mesh));
}

// ---------------------------------------------------------------------------
// Shared painting helpers
// ---------------------------------------------------------------------------

/// Soft drop shadow behind a rounded rectangle: a small stack of
/// progressively larger, progressively fainter rounded rects. egui has no
/// blur filter, and a hard 1 px outline reads as a wireframe rather than
/// depth, so this fakes the penumbra well enough at UI scale.
pub fn soft_shadow(
    painter: &Painter,
    rect: Rect,
    corner_radius: u8,
    color: Color32,
    offset: Vec2,
    spread: f32,
) {
    /// Number of faked penumbra layers.
    const LAYERS: u8 = 4;
    for i in 0..LAYERS {
        let f = (i + 1) as f32 / LAYERS as f32;
        let grow = spread * f;
        let alpha = 0.42 * (1.0 - f).powi(2);
        let layer = rect
            .translate(offset)
            .expand(grow)
            .expand(0.5);
        painter.rect_filled(
            layer,
            CornerRadius::same(corner_radius.saturating_add(i)),
            fade(color, alpha),
        );
    }
}

/// Rounded surface with fill + 1 px border, the base of every control.
pub fn surface(painter: &Painter, rect: Rect, corner_radius: u8, fill: Color32, border: Color32) {
    painter.rect_filled(rect, CornerRadius::same(corner_radius), fill);
    painter.rect_stroke(
        rect,
        CornerRadius::same(corner_radius),
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
}

/// Text painted with a 1 px soft drop shadow for legibility over the busy
/// menu backdrop. Used for headings and the corner help line, never for
/// text sitting on a control's own fill.
pub fn text_with_shadow(
    painter: &Painter,
    pos: egui::Pos2,
    anchor: egui::Align2,
    text: impl ToString,
    font: FontId,
    color: Color32,
) {
    // Backdrop type is light on a dimmed scene in both themes, so the
    // legibility shadow is always dark.
    let shadow = rgba(0, 0, 0, 160);
    painter.text(
        pos + Vec2::new(0.0, 1.0),
        anchor,
        text.to_string(),
        font.clone(),
        shadow,
    );
    painter.text(pos, anchor, text, font, color);
}

// ---------------------------------------------------------------------------
// Optical text placement
// ---------------------------------------------------------------------------
//
// The bundled font's vertical metrics are corrected when the font is loaded
// (see `crate::client::ui::font`), so egui's own line-box centring already
// lands on the real glyph ink — native labels, tooltips, text fields and HUD
// text are all vertically centred without per-widget adjustments.
//
// These helpers are for custom-painted single-line controls that want the
// next step up from line-box centring: they anchor on `Galley::mesh_bounds`
// (the *ink* rectangle), so two labels with different glyph coverage — one
// with a descender, one without — both read as visually centred in their
// button instead of sharing a baseline-driven line box.

/// Paint `text` so the *ink* is centred on `center` (both axes).
pub fn text_ink_centered(
    painter: &Painter,
    center: egui::Pos2,
    text: impl ToString,
    font: FontId,
    color: Color32,
) {
    let galley = painter.layout_no_wrap(text.to_string(), font, color);
    let ink = galley.mesh_bounds;
    if !ink.is_finite() {
        return;
    }
    painter.galley(center - ink.center().to_vec2(), galley, color);
}

/// Paint `text` with its ink left edge at `x` and ink centre at `center_y`.
pub fn text_ink_left(
    painter: &Painter,
    x: f32,
    center_y: f32,
    text: impl ToString,
    font: FontId,
    color: Color32,
) {
    let galley = painter.layout_no_wrap(text.to_string(), font, color);
    let ink = galley.mesh_bounds;
    if !ink.is_finite() {
        return;
    }
    painter.galley(
        egui::pos2(x - ink.min.x, center_y - ink.center().y),
        galley,
        color,
    );
}

/// Paint `text` anchored by its ink to the bottom-left corner point `(x, bottom)`,
/// with an optional 1 px drop shadow for legibility over artwork.
pub fn text_ink_bottom_left(
    painter: &Painter,
    x: f32,
    bottom: f32,
    text: impl ToString,
    font: FontId,
    color: Color32,
    shadow: Option<Color32>,
) {
    let galley = painter.layout_no_wrap(text.to_string(), font, color);
    let ink = galley.mesh_bounds;
    if !ink.is_finite() {
        return;
    }
    let pos = egui::pos2(x - ink.min.x, bottom - ink.max.y);
    if let Some(shadow_color) = shadow {
        painter.galley(pos + Vec2::new(0.0, 1.0), galley.clone(), shadow_color);
    }
    painter.galley(pos, galley, color);
}

/// Deeper accent for text/glyphs on light surfaces, where the bright
/// [`ACCENT`] is too low-contrast to read as type.
pub fn accent_text(dark: bool) -> Color32 {
    if dark {
        ACCENT_HOVER
    } else {
        rgb(0xB0, 0x6E, 0x12)
    }
}
