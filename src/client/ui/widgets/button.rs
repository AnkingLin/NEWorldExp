//! Push-button — custom-painted so menu chrome carries the game's own
//! design language instead of egui's stock grey [`egui::Button`].
//!
//! Two visual weights:
//!
//! * [`ButtonKind::Secondary`] — frosted glass with a light rim. Used for
//!   every ordinary action (options, back, save, …).
//! * [`ButtonKind::Primary`] — solid accent fill with dark text. Used for
//!   the one action a screen wants to push (start game, create, enter).
//!   Because the accent is the only saturated hue in the UI, a screen with
//!   exactly one primary button reads instantly.
//!
//! Interaction still comes from egui (`Sense::click`), so hover/click
//! tracking, cursor changes and layering behave exactly like before; only
//! the painting is ours. Hover and press are animated rather than snapped,
//! labels are placed optically (see [`theme::text_ink_centered`]), and
//! navigation buttons carry a small chevron instead of an ASCII `>>`.

use egui::{Context, CornerRadius, Sense, Stroke, StrokeKind, TextStyle, Ui, Vec2};

use crate::client::ui::layout::{Constraint, Element, Point, Size, rect_at};
use crate::client::ui::theme;

/// Visual weight of a button.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonKind {
    /// Frosted glass chrome — the default for ordinary actions.
    #[default]
    Secondary,
    /// Accent-filled call to action.
    Primary,
}

/// Plain push-button. Fills the rect the parent passes.
/// Attach a `&mut bool` via [`Self::clicked`] to learn whether the user
/// released the mouse over the button this frame.
pub struct Button<'a> {
    text: &'a str,
    clicked: Option<&'a mut bool>,
    enabled: bool,
    kind: ButtonKind,
    chevron: bool,
    align_left: bool,
    size: Size,
}

impl<'a> Button<'a> {
    pub fn new(text: &'a str) -> Self {
        Self {
            text,
            enabled: true,
            clicked: None,
            kind: ButtonKind::Secondary,
            chevron: false,
            align_left: false,
            size: Size::default(),
        }
    }

    /// Promote this button to the screen's call to action.
    pub fn primary(mut self) -> Self {
        self.kind = ButtonKind::Primary;
        self
    }

    /// Mark this button as "opens another screen": paints a trailing chevron
    /// so navigation is expressed by an icon rather than by `>>` in the
    /// translated string.
    pub fn chevron(mut self) -> Self {
        self.chevron = true;
        self
    }

    /// Left-align the label (with a standard inset) instead of centring it.
    /// Used for action rows that must line up with a neighbouring list.
    pub fn align_left(mut self) -> Self {
        self.align_left = true;
        self
    }

    /// Explicit kind setter — for call sites that branch on state.
    pub fn kind(mut self, kind: ButtonKind) -> Self {
        self.kind = kind;
        self
    }

    pub fn clicked(mut self, clicked: &'a mut bool) -> Self {
        self.clicked = Some(clicked);
        self
    }

    pub fn enabled(mut self, v: bool) -> Self {
        self.enabled = v;
        self
    }
}

impl Element for Button<'_> {
    fn layout(&mut self, _ctx: &Context, c: Constraint) -> Size {
        self.size = c.max_size();
        self.size
    }

    fn show(&mut self, ui: &mut Ui, origin: Point) {
        let rect = rect_at(origin, self.size);
        // `allocate_rect` (not `next_auto_id` + `interact`) is what makes
        // the id unique: `next_auto_id` does not advance the counter, so
        // hand-rolling the id would give every button on the screen the
        // same interaction id and only the last one would ever receive
        // hover/clicks.
        let response = ui.allocate_rect(rect, Sense::click());

        let hovered = self.enabled && response.hovered();
        let pressed = self.enabled && response.is_pointer_button_down_on();
        let ctx = ui.ctx().clone();
        let hover_t = ctx.animate_bool_with_time(response.id.with("hover"), hovered, 0.12);
        let press_t = ctx.animate_bool_with_time(response.id.with("press"), pressed, 0.06);

        paint(
            ui,
            rect,
            PaintArgs {
                kind: self.kind,
                enabled: self.enabled,
                hover_t,
                press_t,
                focused: response.has_focus(),
                chevron: self.chevron,
                align_left: self.align_left,
            },
            self.text,
        );

        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if let Some(clicked) = &mut self.clicked {
            **clicked = self.enabled && response.clicked();
        }
    }
}

/// Everything [`paint`] needs beyond the rect and the label, bundled to keep
/// the argument list readable.
struct PaintArgs {
    kind: ButtonKind,
    enabled: bool,
    hover_t: f32,
    press_t: f32,
    focused: bool,
    chevron: bool,
    align_left: bool,
}

/// Paint one button. Split out of [`Element::show`] to keep the element
/// implementation about behaviour and this about look.
fn paint(ui: &Ui, rect: egui::Rect, args: PaintArgs, text: &str) {
    let PaintArgs {
        kind,
        enabled,
        hover_t,
        press_t,
        focused,
        chevron,
        align_left,
    } = args;
    let dark = theme::is_dark(ui);
    let painter = ui.painter();
    let radius = theme::RADIUS;

    // A pressed button sinks by a pixel; everything else stays put, which
    // reads as physical feedback without moving the text off-baseline.
    let sink = Vec2::new(0.0, press_t * 1.0);
    let body = rect.translate(sink).shrink(0.5);

    let (fill, border, rim, fg) = match kind {
        ButtonKind::Primary => {
            let base = theme::mix(theme::ACCENT, theme::ACCENT_HOVER, hover_t);
            let fill = theme::mix(base, theme::ACCENT_PRESSED, press_t);
            let border = theme::mix(theme::ACCENT_HOVER, egui::Color32::WHITE, 0.35 * hover_t);
            (fill, border, 0.30, theme::ON_ACCENT)
        }
        ButtonKind::Secondary => {
            let (idle, hover, press) = if dark {
                (
                    theme::rgba(255, 255, 255, 22),
                    theme::rgba(255, 255, 255, 46),
                    theme::rgba(255, 255, 255, 32),
                )
            } else {
                (
                    theme::rgba(255, 255, 255, 205),
                    theme::rgba(255, 255, 255, 240),
                    theme::rgba(238, 243, 250, 255),
                )
            };
            let fill = theme::mix(theme::mix(idle, hover, hover_t), press, press_t);
            let (idle_border, hover_border) = if dark {
                (
                    theme::rgba(255, 255, 255, 48),
                    theme::rgba(255, 255, 255, 104),
                )
            } else {
                (
                    theme::rgba(255, 255, 255, 235),
                    theme::rgba(255, 255, 255, 255),
                )
            };
            let border = theme::mix(idle_border, hover_border, hover_t);
            let rim = if dark { 0.10 } else { 0.45 };
            (fill, border, rim, theme::text(ui))
        }
    };

    let (fill, border, fg) = if enabled {
        (fill, border, fg)
    } else {
        // Disabled chrome stays a visible surface — it just loses all
        // emphasis. Alpha-fading the whole button (egui's approach) leaves
        // a ghost on a busy backdrop; collapsing the fill toward the
        // backdrop and muting the label reads as "not available yet" while
        // keeping the layout intact.
        let ghost_fill = if dark {
            theme::rgba(255, 255, 255, 8)
        } else {
            theme::rgba(255, 255, 255, 96)
        };
        let ghost_border = if dark {
            theme::rgba(255, 255, 255, 22)
        } else {
            theme::rgba(255, 255, 255, 120)
        };
        (
            theme::mix(fill, ghost_fill, 0.7),
            theme::mix(border, ghost_border, 0.7),
            theme::fade(theme::muted(ui), 0.65),
        )
    };

    // Depth: a soft drop shadow below the body, tinted with the accent for
    // primary buttons so they glow rather than cast grey.
    if enabled {
        let shadow_color = if kind == ButtonKind::Primary {
            theme::fade(theme::ACCENT, 0.55)
        } else if dark {
            theme::rgba(0, 0, 0, 200)
        } else {
            theme::rgba(15, 23, 42, 120)
        };
        let shadow_strength = 1.0 - press_t * 0.5;
        theme::soft_shadow(
            painter,
            body,
            radius,
            theme::fade(shadow_color, shadow_strength),
            Vec2::new(0.0, 3.0 + press_t),
            6.0,
        );
    }

    theme::surface(painter, body, radius, fill, border);

    // Rim light — a hairline just inside the border that catches the
    // "light" and keeps the fill from reading as a flat decal.
    if rim > 0.0 {
        painter.rect_stroke(
            body.shrink(1.0),
            CornerRadius::same(radius.saturating_sub(1)),
            Stroke::new(1.0_f32, theme::fade(egui::Color32::WHITE, rim)),
            StrokeKind::Inside,
        );
    }

    // Focus ring — the only keyboard affordance the custom-painted buttons
    // have, since we don't allocate egui widget state for them.
    if focused {
        painter.rect_stroke(
            body.expand(2.0),
            CornerRadius::same(radius.saturating_add(2)),
            Stroke::new(1.5_f32, theme::fade(theme::ACCENT, 0.75)),
            StrokeKind::Outside,
        );
    }

    // Label. Text is not shadowed: the button's own fill already provides
    // contrast, and a shadow under CJK glyphs turns them to mush.
    let font = TextStyle::Button.resolve(ui.style());
    if align_left {
        theme::text_ink_left(
            painter,
            body.left() + theme::BUTTON_TEXT_INSET + 4.0,
            body.center().y,
            text,
            font,
            fg,
        );
    } else {
        let center = if chevron {
            body.center() - Vec2::new(6.0, 0.0)
        } else {
            body.center()
        };
        theme::text_ink_centered(painter, center, text, font, fg);
    }

    if chevron {
        // Right-pointing chevron: "opens another screen", drawn as an icon
        // so the translated label stays pure text.
        let c = egui::pos2(body.right() - 22.0, body.center().y);
        let h = 4.5;
        let color = theme::fade(fg, 0.55 + hover_t * 0.35);
        painter.add(egui::Shape::line(
            vec![
                c + Vec2::new(-h * 0.5, -h),
                c + Vec2::new(h * 0.5, 0.0),
                c + Vec2::new(-h * 0.5, h),
            ],
            Stroke::new(1.8_f32, color),
        ));
    }
}
