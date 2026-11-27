//! Selectable (toggle-style) button — a list-row entry that reports single
//! and double clicks independently.
//!
//! Painted in the game's own chrome rather than hosted from
//! `egui::Button::selectable`: world rows are the one place where the
//! selected row has to be obvious at a glance, and a stock egui selected
//! button is a barely-visible tinted fill. Here the selected row gets an
//! accent rail on the leading edge, an accent-tinted glass fill and a
//! brighter label, so "which world is selected" is unambiguous even with
//! a busy backdrop behind it.
//!
//! Text is left-aligned with a standard inset: list rows are read
//! left-to-right, and centring a world name inside a 72 px row makes the
//! list feel like a pile of buttons instead of a list.

use egui::{Context, CornerRadius, Pos2, Sense, Stroke, TextStyle, Ui, Vec2};

use crate::client::ui::layout::{Constraint, Element, Point, Size, rect_at};
use crate::client::ui::theme;

/// Selectable button — list-row entry. Reports single and double clicks
/// independently; attach `&mut bool` slots only for whichever events
/// the caller cares about via [`Self::clicked`] / [`Self::double_clicked`].
pub struct SelectButton<'a> {
    text: &'a str,
    selected: bool,
    clicked: Option<&'a mut bool>,
    double_clicked: Option<&'a mut bool>,
    size: Size,
}

impl<'a> SelectButton<'a> {
    pub fn new(text: &'a str, selected: bool) -> Self {
        Self {
            text,
            selected,
            clicked: None,
            double_clicked: None,
            size: Size::default(),
        }
    }

    pub fn clicked(mut self, clicked: &'a mut bool) -> Self {
        self.clicked = Some(clicked);
        self
    }

    pub fn double_clicked(mut self, double_clicked: &'a mut bool) -> Self {
        self.double_clicked = Some(double_clicked);
        self
    }
}

impl Element for SelectButton<'_> {
    fn layout(&mut self, _ctx: &Context, c: Constraint) -> Size {
        self.size = c.max_size();
        self.size
    }

    fn show(&mut self, ui: &mut Ui, origin: Point) {
        let rect = rect_at(origin, self.size);
        // See `Button::show` — `allocate_rect` keeps the per-widget id
        // unique; a hand-rolled id would collide across rows.
        let response = ui.allocate_rect(rect, Sense::click());

        let hovered = response.hovered();
        let hover_t = ui
            .ctx()
            .animate_bool_with_time(response.id.with("hover"), hovered, 0.12);
        let sel_t = ui
            .ctx()
            .animate_bool_with_time(response.id.with("selected"), self.selected, 0.18);

        let dark = theme::is_dark(ui);
        let painter = ui.painter();
        let body = rect.shrink(0.5);
        let radius = theme::RADIUS_ROW;

        // Unselected chrome: the same translucent glass as secondary
        // buttons, a touch dimmer so rows recede behind the selected one.
        let (idle_fill, hover_fill, border) = if dark {
            (
                theme::rgba(255, 255, 255, 14),
                theme::rgba(255, 255, 255, 34),
                theme::rgba(255, 255, 255, 38),
            )
        } else {
            (
                theme::rgba(255, 255, 255, 214),
                theme::rgba(255, 255, 255, 255),
                theme::rgba(24, 34, 50, 34),
            )
        };
        let mut fill = theme::mix(idle_fill, hover_fill, hover_t);
        let mut border = theme::mix(border, if dark {
            theme::rgba(255, 255, 255, 84)
        } else {
            theme::rgba(24, 34, 50, 72)
        }, hover_t);
        let mut text_color = theme::text(ui);

        // Selected: accent-tinted fill + accent border + accent rail.
        if sel_t > 0.0 {
            let accent_tint = theme::mix(fill, theme::ACCENT, if dark { 0.22 } else { 0.30 });
            fill = theme::mix(fill, accent_tint, sel_t);
            border = theme::mix(border, theme::fade(theme::ACCENT, 0.78), sel_t);
            let selected_text = if dark {
                theme::mix(theme::TEXT_ON_DARK, theme::ACCENT_HOVER, 0.55)
            } else {
                theme::mix(theme::TEXT_ON_LIGHT, theme::ACCENT_PRESSED, 0.6)
            };
            text_color = theme::mix(text_color, selected_text, sel_t);
        }

        if hovered || self.selected {
            let shadow = if dark {
                theme::rgba(0, 0, 0, 170)
            } else {
                theme::rgba(24, 34, 50, 60)
            };
            theme::soft_shadow(
                painter,
                body,
                radius,
                theme::fade(shadow, if self.selected { 1.0 } else { 0.6 } + hover_t * 0.3),
                Vec2::new(0.0, 2.0),
                3.0,
            );
        }
        theme::surface(painter, body, radius, fill, border);

        // Leading accent rail — the unambiguous "this row is selected" cue.
        if sel_t > 0.0 {
            let rail = egui::Rect::from_min_max(
                Pos2::new(body.left() + 1.0, body.top() + 9.0),
                Pos2::new(body.left() + 4.0, body.bottom() - 9.0),
            );
            painter.rect_filled(
                rail,
                CornerRadius::same(2),
                theme::fade(theme::ACCENT, sel_t),
            );
        }

        let font = TextStyle::Button.resolve(ui.style());
        theme::text_ink_left(
            painter,
            body.left() + theme::BUTTON_TEXT_INSET + 4.0,
            body.center().y,
            self.text,
            font,
            text_color,
        );

        // A right-pointing chevron on hover/selection hints "openable".
        let cue = sel_t.max(hover_t);
        if cue > 0.01 {
            let c = Pos2::new(body.right() - 20.0, body.center().y);
            let h = 5.0;
            let stroke = Stroke::new(1.6_f32, theme::fade(text_color, cue * 0.8));
            painter.add(egui::Shape::line(
                vec![
                    Pos2::new(c.x - h * 0.5, c.y - h),
                    Pos2::new(c.x + h * 0.5, c.y),
                    Pos2::new(c.x - h * 0.5, c.y + h),
                ],
                stroke,
            ));
        }

        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if let Some(clicked) = &mut self.clicked {
            **clicked = response.clicked();
        }
        if let Some(double_clicked) = &mut self.double_clicked {
            **double_clicked = response.double_clicked();
        }
    }
}
