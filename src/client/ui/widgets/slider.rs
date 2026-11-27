//! Continuous numeric slider — hosts `egui::Slider` at our absolute rect.
//!
//! Laid out as a three-column settings row: **label · rail · value**. egui's
//! stock slider appends the label *after* the value, which reads as
//! "70.0 [rail] Render distance" and leaves the label floating at the cell
//! edge. Measuring the label first and giving the rail the remaining width
//! produces the familiar "setting name … control" rhythm, and works for any
//! language because the label column is sized from the shaped text.

use std::ops::RangeInclusive;

use egui::{Context, Stroke, Ui};

use crate::client::ui::layout::{Constraint, Element, Point, Size, rect_at};
use crate::client::ui::theme;

/// Minimum width the rail may shrink to before the row stops being usable.
const MIN_RAIL_WIDTH: f32 = 56.0;
/// Width reserved for the numeric readout at the trailing edge.
const VALUE_COLUMN: f32 = 58.0;

/// Continuous numeric slider — hosts `egui::Slider`. Value mutates in
/// place via `&mut T`; the `changed` slot is set when the user moves it.
pub struct Slider<'a, T: egui::emath::Numeric> {
    text: &'a str,
    value: &'a mut T,
    range: RangeInclusive<T>,
    changed: Option<&'a mut bool>,
    logarithmic: bool,
    size: Size,
}

impl<'a, T: egui::emath::Numeric> Slider<'a, T> {
    pub fn new(text: &'a str, value: &'a mut T, range: RangeInclusive<T>) -> Self {
        Self {
            text,
            value,
            range,
            changed: None,
            logarithmic: false,
            size: Size::default(),
        }
    }

    pub fn changed(mut self, changed: &'a mut bool) -> Self {
        self.changed = Some(changed);
        self
    }

    pub fn logarithmic(mut self, logarithmic: bool) -> Self {
        self.logarithmic = logarithmic;
        self
    }
}

impl<T: egui::emath::Numeric> Element for Slider<'_, T> {
    fn layout(&mut self, _ctx: &Context, c: Constraint) -> Size {
        self.size = c.max_size();
        self.size
    }

    fn show(&mut self, ui: &mut Ui, origin: Point) {
        let rect = rect_at(origin, self.size);
        let painter = ui.painter();

        // ---- label column --------------------------------------------
        // Shaped first so the rail starts after it regardless of language
        // (Chinese labels are ~4 glyphs, English ones can be much longer).
        let label_font = egui::TextStyle::Body.resolve(ui.style());
        let label_color = theme::on_backdrop();
        let galley = painter.layout_no_wrap(self.text.to_owned(), label_font, label_color);
        let ink = galley.mesh_bounds;
        let label_w = (ink.width() + 16.0).min(rect.width() * 0.55);
        if ink.is_finite() {
            painter.galley(
                egui::pos2(rect.left() - ink.min.x, rect.center().y - ink.center().y),
                galley,
                label_color,
            );
        }

        // ---- rail + value column -------------------------------------
        // Vertically centred: menus give every row a uniform height, while
        // the slider itself is only ~18 px tall.
        let band_h = ui.spacing().interact_size.y;
        let track = egui::Rect::from_min_size(
            egui::pos2(rect.left() + label_w, rect.center().y - band_h * 0.5),
            egui::vec2(
                (rect.width() - label_w).max(MIN_RAIL_WIDTH),
                band_h,
            ),
        );

        // The numeric readout is an `egui::DragValue`, which renders as a
        // framed button — a white pill that reads as a form field pasted
        // next to a glass button. Scope a style for just this widget that
        // drops the frame and tints the number with the UI accent.
        let dark = theme::is_dark(ui);
        let accent = theme::accent_text(dark);
        let rail_w = (track.width() - VALUE_COLUMN).max(MIN_RAIL_WIDTH);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(track));
        {
            let style = child.style_mut();
            style.spacing.slider_width = rail_w;
            // Slimmer rail than egui's stock 8 px — reads as a control, not
            // a loading bar.
            style.spacing.slider_rail_height = 6.0;
            style.visuals.button_frame = false;
            // The numeric readout is part of the row's text, so it uses the
            // same size as the setting label (egui defaults it to `Button`).
            style.drag_value_text_style = egui::TextStyle::Body;
            // egui paints the trailing fill from the rail's left edge to
            // `handle_center + corner_radius`. With the UI's global 12 px
            // rounding that makes the accent fill poke 12 px *past* the
            // handle — the amber nub sticking out of every slider. The rail
            // is only 6 px tall, so give it its own small rounding.
            let rail_radius = egui::CornerRadius::same(2);
            // egui's default handle is a rounded *rect* whose rounding comes
            // from `corner_radius` — with the 2 px rail rounding above it
            // renders as a boxy little rectangle. Force a circle so the
            // handle is independent of the rail chrome.
            style.visuals.handle_shape = egui::style::HandleShape::Circle;
            style.visuals.widgets.inactive.corner_radius = rail_radius;
            style.visuals.widgets.hovered.corner_radius = rail_radius;
            style.visuals.widgets.active.corner_radius = rail_radius;
            style.visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, accent);
            style.visuals.widgets.hovered.fg_stroke =
                Stroke::new(1.0_f32, theme::mix(accent, egui::Color32::WHITE, 0.3));
            style.visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, accent);
        }

        let resp = child.put(
            track,
            egui::Slider::new(self.value, self.range.clone())
                .logarithmic(self.logarithmic)
                .trailing_fill(false),
        );

        // ---- opaque handle -------------------------------------------------
        // egui's handle is a *translucent* disc, so the accent trailing fill
        // (which it paints up to slightly past the handle centre) shows
        // through it — the amber "nub" bleeding out of the handle. Painting
        // an opaque disc over the handle's exact position both hides the
        // bleed and gives the control a crisp white knob with an accent ring.
        {
            let painter = ui.painter();
            // Mirror egui's internal geometry so the overlay lands exactly
            // on the widget's own handle:
            //   * the handle radius is derived from the *row* height
            //     (`resp.rect`), not from the visual rail height,
            //   * the rail spans `spacing.slider_width` (`rail_w`) from the
            //     widget's left edge,
            //   * the handle travels inside that rail shrunk by its radius.
            let row = resp.rect;
            let handle_radius = row.height() / 2.5;
            let rail_left = row.left();
            let rail_right = (row.left() + rail_w).min(row.right());
            let fraction = value_fraction(
                self.value.to_f64(),
                self.range.start().to_f64(),
                self.range.end().to_f64(),
                self.logarithmic,
            );
            let travel = (rail_right - rail_left - handle_radius * 2.0).max(0.0);
            let center = egui::pos2(
                rail_left + handle_radius + fraction * travel,
                row.center().y,
            );

            // Filled portion of the rail. We draw it ourselves (egui's
            // trailing fill is disabled) so it stops exactly at the handle
            // centre instead of overshooting by the rail's corner radius.
            let rail_half = ui.spacing().slider_rail_height * 0.5;
            if fraction > 0.0 {
                let fill = egui::Rect::from_min_max(
                    egui::pos2(rail_left, center.y - rail_half),
                    egui::pos2(center.x, center.y + rail_half),
                );
                painter.rect_filled(
                    fill,
                    egui::CornerRadius::same(rail_half.clamp(1.0, 4.0) as u8),
                    theme::ACCENT,
                );
            }
            let active = resp.hovered() || resp.dragged();
            let ring = if active {
                theme::mix(accent, egui::Color32::WHITE, 0.2)
            } else {
                accent
            };
            let knob_fill = if dark {
                theme::rgba(238, 241, 246, 255)
            } else {
                egui::Color32::WHITE
            };
            painter.circle(
                center,
                handle_radius + 0.5,
                knob_fill,
                Stroke::new(1.6_f32, ring),
            );
        }

        if let Some(changed) = &mut self.changed {
            **changed = resp.changed();
        }
    }
}

/// Map a value onto `[0, 1]` within `min..=max`, matching egui's own
/// linear/logarithmic slider mapping so the overlay handle lands exactly
/// where the widget's built-in handle is.
fn value_fraction(value: f64, min: f64, max: f64, logarithmic: bool) -> f32 {
    let fraction = if logarithmic && min > 0.0 && max > 0.0 && value > 0.0 {
        (value.ln() - min.ln()) / (max.ln() - min.ln())
    } else if (max - min).abs() > f64::EPSILON {
        (value - min) / (max - min)
    } else {
        0.0
    };
    fraction.clamp(0.0, 1.0) as f32
}
