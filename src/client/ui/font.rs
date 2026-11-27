//! Bundled UI font + its vertical-metric correction.
//!
//! NEWorld ships a single broad-coverage TTF (`assets/fonts/unicode.ttf`,
//! Source Han Sans CN Regular) as the only egui font, so *every* label,
//! button, tooltip, text field and HUD line is rendered from it.
//!
//! # Root cause of the "text sits high" problem
//!
//! epaint centres text by the **line box**, whose height and position come
//! straight from the font's vertical metrics:
//!
//! ```text
//! row_height = ascent - descent + line_gap
//! row_top    = baseline - ascent
//! ```
//!
//! Source Han Sans is typeset for print CJK, where `sTypoLineGap` is a
//! generous `500/1000 em`. The shipped metrics are
//!
//! ```text
//! ascent = 0.88 em   descent = -0.12 em   line_gap = 0.50 em
//! row_height = 1.50 em, row centre 0.13 em above the baseline
//! ```
//!
//! but the CJK ideographs fill the font's own ascent..descent band, so their
//! ink is centred `(ascent + descent) / 2 = 0.38 em` above the baseline. The
//! line box therefore carries 0.25 em of extra descent padding *below* the
//! ink, and any `CENTER_CENTER`-anchored text — i.e. everything egui centres
//! by default — drifts 0.25 em upwards: 4.25 px at 17 px type. That used to
//! be patched up widget by widget with ink-bounds offsets.
//!
//! # The fix
//!
//! Re-balance `ascent`/`descent` so the line box is centred on the ink band,
//! while the row height stays **exactly** where it was — layout sizes and
//! spacing are untouched, only the baseline moves down inside its existing
//! line box:
//!
//! ```text
//! ink_centre (font units) = (ascent + descent) / 2
//! row_height (unchanged)  = ascent - descent + line_gap
//! new ascent  = row_height / 2 + ink_centre
//! new descent = new ascent - row_height
//! new line_gap = 0
//! ```
//!
//! Rewriting `OS/2` (`sTypoAscender/Descender/LineGap`) and `hhea`
//! (`ascender/descender/lineGap`) in memory at startup fixes every text draw
//! path at once. The shipped `.ttf` stays pristine; skrifa reads the `OS/2`
//! values because the font sets `USE_TYPO_METRICS` (and `hhea` is kept
//! consistent for other consumers/tools). Checksums are not recomputed —
//! skrifa locates tables by offset and never validates them.

use std::sync::Arc;

/// Bundled TTF, embedded so the runtime doesn't depend on the asset file
/// being present next to the binary.
const FONT_BYTES: &[u8] = include_bytes!("../../../assets/fonts/unicode.ttf");

/// Name the font is registered under in egui's font definitions.
const FONT_NAME: &str = "neworld_unicode";

/// `OS/2.fsSelection` bit 7 — the font's typo metrics are authoritative
/// (what skrifa/FreeType use when deciding between `OS/2` and `hhea`).
const USE_TYPO_METRICS: u16 = 1 << 7;

/// Vertical metrics in font units, as skrifa would read them.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
struct VerticalMetrics {
    ascent: i16,
    descent: i16,
    line_gap: i16,
}

impl VerticalMetrics {
    /// Row height epaint will derive from these metrics, in font units.
    fn row_height(self) -> f32 {
        f32::from(self.ascent) - f32::from(self.descent) + f32::from(self.line_gap)
    }

    /// Centre of the CJK ink band above the baseline, in font units.
    fn ink_centre(self) -> f32 {
        (f32::from(self.ascent) + f32::from(self.descent)) * 0.5
    }
}

/// Install the bundled font, with corrected vertical metrics, as the sole
/// font for both the proportional and monospace families.
///
/// egui's `default_fonts` feature is disabled in `Cargo.toml`, so
/// `FontDefinitions::default()` has empty family lists and the game needs
/// exactly one font.
pub fn install(ctx: &egui::Context) {
    install_data(ctx, font_data());
}

/// Font data for egui with the corrected vertical metrics applied.
fn font_data() -> egui::FontData {
    egui::FontData::from_owned(patch_vertical_metrics(FONT_BYTES.to_vec()))
}

fn install_data(ctx: &egui::Context, data: egui::FontData) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(FONT_NAME.to_owned(), Arc::new(data));
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .insert(0, FONT_NAME.to_owned());
    }
    ctx.set_fonts(fonts);
}

/// Rewrite the vertical metrics of a single-face sfnt font so its line box is
/// centred on the glyph ink band (see the module docs for the derivation).
///
/// Returns `bytes` untouched when it isn't a parseable single-face
/// TrueType/OpenType file, or its metrics are unusable — the UI keeps
/// working, it just keeps the font's own metrics.
fn patch_vertical_metrics(mut bytes: Vec<u8>) -> Vec<u8> {
    // 0x00010000 = TrueType outlines, "OTTO" = CFF outlines. Both use the
    // same sfnt table directory; anything else (e.g. a collection) is left
    // alone.
    let version = bytes.get(0..4);
    let is_sfnt = version == Some(&[0x00, 0x01, 0x00, 0x00][..]) || version == Some(&b"OTTO"[..]);
    if !is_sfnt {
        return bytes;
    }

    let Some(original) = read_vertical_metrics(&bytes) else {
        return bytes;
    };
    let Some(rebalanced) = original.rebalanced() else {
        return bytes;
    };

    // OS/2: sTypoAscender at +68, sTypoDescender at +70, sTypoLineGap at +72.
    if let Some((offset, length)) = table_span(&bytes, b"OS/2")
        && length >= 74
    {
        write_i16(&mut bytes, offset + 68, rebalanced.ascent);
        write_i16(&mut bytes, offset + 70, rebalanced.descent);
        write_i16(&mut bytes, offset + 72, rebalanced.line_gap);
    }
    // hhea: ascender at +4, descender at +6, lineGap at +8.
    if let Some((offset, length)) = table_span(&bytes, b"hhea")
        && length >= 10
    {
        write_i16(&mut bytes, offset + 4, rebalanced.ascent);
        write_i16(&mut bytes, offset + 6, rebalanced.descent);
        write_i16(&mut bytes, offset + 8, rebalanced.line_gap);
    }
    bytes
}

impl VerticalMetrics {
    /// Centre this line box on the ink band, keeping its height.
    fn rebalanced(self) -> Option<Self> {
        let row_height = self.row_height();
        if !(row_height.is_finite() && row_height > 0.0) {
            return None;
        }
        let ascent = (row_height * 0.5 + self.ink_centre()).round();
        let descent = (ascent - row_height).round();
        Some(Self {
            ascent: i16::try_from(ascent as i32).ok()?,
            descent: i16::try_from(descent as i32).ok()?,
            line_gap: 0,
        })
    }
}

/// Read the vertical metrics skrifa will use: `OS/2` when the font asks for
/// its typo metrics, `hhea` otherwise (the same selection FreeType makes).
fn read_vertical_metrics(bytes: &[u8]) -> Option<VerticalMetrics> {
    if let Some((offset, length)) = table_span(bytes, b"OS/2")
        && length >= 74
        && read_u16(bytes, offset + 62)? & USE_TYPO_METRICS != 0
    {
        return Some(VerticalMetrics {
            ascent: read_i16(bytes, offset + 68)?,
            descent: read_i16(bytes, offset + 70)?,
            line_gap: read_i16(bytes, offset + 72)?,
        });
    }
    let (offset, length) = table_span(bytes, b"hhea")?;
    if length < 10 {
        return None;
    }
    Some(VerticalMetrics {
        ascent: read_i16(bytes, offset + 4)?,
        descent: read_i16(bytes, offset + 6)?,
        line_gap: read_i16(bytes, offset + 8)?,
    })
}

/// Locate a table's `(offset, length)` inside an sfnt table directory.
fn table_span(bytes: &[u8], tag: &[u8; 4]) -> Option<(usize, usize)> {
    let num_tables = usize::from(read_u16(bytes, 4)?);
    // Sanity bound: a real font has a few dozen tables at most. Guards
    // against trusting a corrupt header and scanning arbitrary offsets.
    if num_tables == 0 || num_tables > 512 {
        return None;
    }
    for index in 0..num_tables {
        let record = 12 + index * 16;
        if bytes.get(record..record + 4)? != tag {
            continue;
        }
        let offset = usize::try_from(read_u32(bytes, record + 8)?).ok()?;
        let length = usize::try_from(read_u32(bytes, record + 12)?).ok()?;
        return (offset.checked_add(length)? <= bytes.len()).then_some((offset, length));
    }
    None
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        bytes.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn read_i16(bytes: &[u8], offset: usize) -> Option<i16> {
    Some(i16::from_be_bytes(
        bytes.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

fn write_i16(bytes: &mut [u8], offset: usize, value: i16) -> bool {
    let Some(slot) = bytes.get_mut(offset..offset + 2) else {
        return false;
    };
    slot.copy_from_slice(&value.to_be_bytes());
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Color32, FontId, Pos2, RawInput, Rect, Vec2};

    /// `box_centre - ink_centre` for one line of `text`, in egui points.
    ///
    /// Positive means the glyph ink sits *above* the centre of the line box
    /// it is laid out in — i.e. text that egui's `CENTER_CENTER` anchoring
    /// would draw too high. Zero means a centred line is optically centred.
    fn centring_offset(data: egui::FontData, text: &str, size: f32) -> f32 {
        let ctx = egui::Context::default();
        install_data(&ctx, data);
        let mut offset = f32::NAN;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0))),
            ..Default::default()
        };
        let _ = ctx.run_ui(input, |ui| {
            let galley = ui.ctx().fonts_mut(|fonts| {
                fonts.layout_no_wrap(text.to_owned(), FontId::proportional(size), Color32::WHITE)
            });
            offset = galley.size().y * 0.5 - galley.mesh_bounds.center().y;
        });
        offset
    }

    fn patched() -> Vec<u8> {
        patch_vertical_metrics(FONT_BYTES.to_vec())
    }

    #[test]
    fn correction_preserves_the_row_height_and_centres_the_ink_band() {
        let original = read_vertical_metrics(FONT_BYTES).expect("shipped metrics");
        let corrected = read_vertical_metrics(&patched()).expect("patched metrics");

        // Row height unchanged: 1.5 em, so no widget/row/line spacing moves.
        assert!((corrected.row_height() - original.row_height()).abs() < 0.5);
        assert!((corrected.row_height() - 1500.0).abs() < 0.5);

        // The new line-box centre is the old ink band centre.
        let line_box_centre =
            f32::from(corrected.ascent) - corrected.row_height() * 0.5 + 0.0;
        assert!(
            (line_box_centre - original.ink_centre()).abs() < 0.5,
            "line box centre {line_box_centre} != ink centre {}",
            original.ink_centre()
        );
        // Source Han Sans: 0.88 em ascent, 0.12 em descent => 0.38 em ink
        // centre, so the corrected metrics are ascent 1.13 em / descent -0.37 em.
        assert_eq!(corrected, VerticalMetrics { ascent: 1130, descent: -370, line_gap: 0 });
    }

    #[test]
    fn every_patched_table_agrees_on_the_metrics() {
        let bytes = patched();
        let expected = read_vertical_metrics(&bytes).expect("patched metrics");
        let (os2, os2_len) = table_span(&bytes, b"OS/2").expect("OS/2 table");
        assert!(os2_len >= 74);
        assert_eq!(read_i16(&bytes, os2 + 68), Some(expected.ascent));
        assert_eq!(read_i16(&bytes, os2 + 70), Some(expected.descent));
        assert_eq!(read_i16(&bytes, os2 + 72), Some(0));

        let (hhea, hhea_len) = table_span(&bytes, b"hhea").expect("hhea table");
        assert!(hhea_len >= 10);
        assert_eq!(read_i16(&bytes, hhea + 4), Some(expected.ascent));
        assert_eq!(read_i16(&bytes, hhea + 6), Some(expected.descent));
        assert_eq!(read_i16(&bytes, hhea + 8), Some(0));
    }

    #[test]
    fn shipped_font_reproduces_the_reported_offset() {
        // Negative control: with the original metrics a centred line of CJK
        // text sits ~0.25 em high — the bug this module fixes.
        let offset = centring_offset(egui::FontData::from_static(FONT_BYTES), "创造模式物品栏", 17.0);
        assert!(
            (3.5..=5.0).contains(&offset),
            "expected the shipped font to sit high by ~4.25 px at 17 px, got {offset}"
        );
    }

    #[test]
    fn patched_font_centre_cjk_and_latin_lines() {
        // CJK ink fills the em box, so after the correction the line-box
        // centre and the ink centre coincide for every size.
        for (text, size) in [
            ("创造模式物品栏", 24.0),
            ("全部", 15.0),
            ("物品栏", 17.0),
            ("建筑", 15.0),
        ] {
            let offset = centring_offset(font_data(), text, size);
            assert!(
                offset.abs() <= 1.0,
                "{text:?} at {size} px is off-centre by {offset} px"
            );
        }

        // Latin ascender-only strings land within a fraction of a pixel too.
        for (text, size) in [("NEWorld 0.6.0", 11.0), ("NEWorld", 24.0)] {
            let offset = centring_offset(font_data(), text, size);
            assert!(
                offset.abs() <= 1.0,
                "{text:?} at {size} px is off-centre by {offset} px"
            );
        }

        // Strings containing descenders intentionally hang ~0.13 em below
        // the line-box centre — that's normal typographic alignment, not the
        // old 0.25 em *upward* bug (which measured ~+4.25 px at 17 px).
        for (text, size) in [("Inventory", 17.0), ("Continue game", 17.0)] {
            let offset = centring_offset(font_data(), text, size);
            assert!(
                (-3.0..=0.0).contains(&offset),
                "{text:?} at {size} px should sit at most one descender low, got {offset} px"
            );
        }
    }

    #[test]
    fn patched_font_keeps_the_row_height() {
        let ctx = egui::Context::default();
        install_data(&ctx, font_data());
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0))),
            ..Default::default()
        };
        let mut row_height = 0.0;
        let _ = ctx.run_ui(input, |ui| {
            row_height = ui
                .ctx()
                .fonts_mut(|fonts| fonts.row_height(&FontId::proportional(17.0)));
        });
        // 1.5 em, exactly as before the correction: no layout shift.
        assert!(
            (25.0..=26.0).contains(&row_height),
            "row height changed: {row_height}"
        );
    }

    /// Add one native egui button and return
    /// `(button_centre_y - ink_centre_y, button_rect)`.
    ///
    /// Positive means the label's ink sits *above* the button centre (the
    /// reported bug); zero means the label is optically centred. This is the
    /// user-visible symptom end to end: a stock `egui::Button` centres its
    /// label by line box, so its label's ink is only centred once the font
    /// metrics are right. The creative-inventory category tabs are exactly
    /// this widget.
    fn native_button_label_offset(data: egui::FontData) -> (f32, egui::Rect) {
        let ctx = egui::Context::default();
        install_data(&ctx, data);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0))),
            ..Default::default()
        };
        let mut button_rect = Rect::NOTHING;
        let output = ctx.run_ui(input, |ui| {
            button_rect = ui.add(egui::Button::new("全部")).rect;
        });
        let mut ink_centre = f32::NAN;
        for clipped in &output.shapes {
            if let egui::Shape::Text(text) = &clipped.shape
                && text.galley.job.text == "全部"
            {
                ink_centre = text.pos.y + text.galley.mesh_bounds.center().y;
            }
        }
        (button_rect.center().y - ink_centre, button_rect)
    }

    #[test]
    fn shipped_font_pushed_native_button_labels_high() {
        let (offset, button) = native_button_label_offset(egui::FontData::from_static(FONT_BYTES));
        assert!(
            (1.0..=5.0).contains(&offset),
            "expected the stock button label to sit high in a {} px button, got {offset}",
            button.height()
        );
    }

    #[test]
    fn patched_font_centres_native_button_labels() {
        let (offset, button) = native_button_label_offset(font_data());
        assert!(
            offset.abs() <= 1.0,
            "stock button label off-centre by {offset} px in a {} px button",
            button.height()
        );
    }

    /// The creative-inventory category strip is a native
    /// `egui::Button::selectable` at 15 px with the theme's button padding.
    /// Return `button_centre - ink_centre` for `全部` in that exact widget.
    fn creative_tab_label_offset(pixels_per_point: f32, selected: bool) -> f32 {
        let ctx = egui::Context::default();
        install_data(&ctx, font_data());
        ctx.set_pixels_per_point(pixels_per_point);
        crate::client::ui::theme::apply(&ctx, false);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0))),
            ..Default::default()
        };
        let mut rect = Rect::NOTHING;
        let output = ctx.run_ui(input, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            ui.spacing_mut().button_padding = Vec2::new(8.0, 3.0);
            rect = ui
                .add(egui::Button::selectable(
                    selected,
                    egui::RichText::new("全部").size(15.0),
                ))
                .rect;
        });
        let mut ink_centre = f32::NAN;
        for clipped in &output.shapes {
            if let egui::Shape::Text(text) = &clipped.shape
                && text.galley.job.text == "全部"
            {
                ink_centre = text.pos.y + text.galley.mesh_bounds.center().y;
            }
        }
        rect.center().y - ink_centre
    }

    #[test]
    fn creative_category_tab_centres_its_label_at_every_ui_scale() {
        // Covers ui_scale 1.0 and the game's 1.56 setting at 100 %/125 %
        // OS DPI, plus the larger factors. Half-pixel rounding at fractional
        // scales is allowed; a visible vertical drift is not.
        for ppp in [1.0_f32, 1.25, 1.56, 1.75, 1.95, 2.0, 2.44] {
            for selected in [true, false] {
                let offset = creative_tab_label_offset(ppp, selected);
                assert!(
                    offset.abs() <= 1.0,
                    "creative tab label off-centre by {offset} px at ppp {ppp} (selected={selected})"
                );
            }
        }
    }

    #[test]
    fn non_sfnt_input_is_returned_untouched() {
        let garbage = vec![0xDE, 0xAD, 0xBE, 0xEF, 0, 0, 0, 0];
        assert_eq!(patch_vertical_metrics(garbage.clone()), garbage);
        assert!(patch_vertical_metrics(Vec::new()).is_empty());
    }
}
