//! Image — leaf element that paints a registered `egui::TextureId`,
//! using the same `BoxFit` + alignment shape as the C++
//! `ui::ImageBox` (`old/src/ui/controls/image_box.ixx`).
//!
//! Layout: takes the full constraint as the container size — like the
//! C++ original, the *container* fills the parent and the texture is
//! fit / aligned inside it according to [`BoxFit`] + [`Alignment`].
//!
//! Render: derives the fitted source-UV rect (for COVER cropping) and
//! the destination rect (for CONTAIN letterboxing) via [`apply_box_fit`],
//! then dispatches a single `Painter::image` call.

use egui::{Color32, Context, Pos2, Rect, TextureId, Ui};

use crate::ui::layout::{Alignment, Constraint, Element, Point, Size};

/// How an image fits its container.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum BoxFit {
    /// The image keeps its native size.
    #[default]
    None,
    /// Stretch to exactly fill the container, ignoring aspect ratio.
    Fill,
    /// Scale uniformly to be as large as possible while still fitting
    /// inside the container (letterboxes if aspect ratios differ).
    Contain,
    /// Scale uniformly to fully cover the container (crops if aspect
    /// ratios differ).
    Cover,
    /// Scale so the texture's width matches the container's; clip the
    /// height to the smaller of (container_height/scale, intrinsic_height).
    FitWidth,
    /// Scale so the texture's height matches the container's; clip the
    /// width similarly.
    FitHeight,
}

/// Direct port of the C++ `apply_box_fit`. Returns a tuple
/// `(fitted_inner_size, fitted_container_size)`:
/// * `fitted_inner_size` is the size of the source region inside the
///   texture that we ultimately sample. For COVER this is smaller than
///   the texture; for CONTAIN / FILL it equals the texture's size.
/// * `fitted_container_size` is the size of the destination rect inside
///   the container. For CONTAIN this is smaller than the container;
///   for COVER / FILL it equals the container's size.
pub fn apply_box_fit(fit: BoxFit, inner: Size, container: Size) -> (Size, Size) {
    match fit {
        BoxFit::None => {
            let clipped = Size::new(
                inner.width.min(container.width),
                inner.height.min(container.height),
            );
            (clipped, clipped)
        }
        BoxFit::Fill => (inner, container),
        BoxFit::Contain => {
            let scale = (container.width / inner.width.max(1e-6))
                .min(container.height / inner.height.max(1e-6));
            (inner, Size::new(inner.width * scale, inner.height * scale))
        }
        BoxFit::Cover => {
            let scale = (container.width / inner.width.max(1e-6))
                .max(container.height / inner.height.max(1e-6));
            (
                Size::new(container.width / scale, container.height / scale),
                container,
            )
        }
        BoxFit::FitWidth => {
            let scale = container.width / inner.width.max(1e-6);
            let width = inner.width;
            let height = inner.height.min(container.height / scale.max(1e-6));
            (
                Size::new(width, height),
                Size::new(width * scale, height * scale),
            )
        }
        BoxFit::FitHeight => {
            let scale = container.height / inner.height.max(1e-6);
            let width = inner.width.min(container.width / scale.max(1e-6));
            let height = inner.height;
            (
                Size::new(width, height),
                Size::new(width * scale, height * scale),
            )
        }
    }
}

/// Image leaf — mirrors C++ `ui::ImageBox`.
///
/// `texture` is the egui-side handle returned by
/// [`crate::render::EguiRenderer::register_native_textures`]; `intrinsic`
/// is the source PNG's pixel size (used for aspect-ratio fit math).
pub struct Image {
    texture: TextureId,
    intrinsic: Size,
    fit: BoxFit,
    alignment: Alignment,
    /// Optional silhouette drop shadow painted behind the fitted image
    /// rect. Uses the texture's own alpha (tinted black), so artwork with
    /// transparency casts a real shadow instead of sitting flat on the
    /// backdrop.
    drop_shadow: Option<Color32>,
    /// Optional dark outline drawn behind the artwork, expanded by the given
    /// number of points. Gives a light wordmark a crisp edge instead of
    /// letting it dissolve into the backdrop.
    contour: Option<(f32, Color32)>,
    /// Container size cached by [`Self::layout`] and consumed by
    /// [`Self::show`].
    size: Size,
}

impl Image {
    /// Build an Image from a registered texture id and the source PNG's
    /// pixel dimensions.
    pub fn new(texture: TextureId, width: f32, height: f32) -> Self {
        Self {
            texture,
            intrinsic: Size::new(width, height),
            fit: BoxFit::default(),
            alignment: Alignment::TopLeft,
            drop_shadow: None,
            contour: None,
            size: Size::default(),
        }
    }

    /// Draw a dark contour around the artwork: the texture is painted once,
    /// expanded by `width` points and tinted `color`, before the real image.
    pub fn contour(mut self, width: f32, color: Color32) -> Self {
        self.contour = Some((width, color));
        self
    }

    /// Paint a silhouette drop shadow behind the artwork (texture alpha,
    /// tinted `color`, offset down). Used by the title screen logo so the
    /// artwork separates from the blurred backdrop.
    pub fn drop_shadow(mut self, color: Color32) -> Self {
        self.drop_shadow = Some(color);
        self
    }

    /// Set the [`BoxFit`] mode. Defaults to [`BoxFit::None`] (mirrors
    /// the C++ `ImageBox::Args::fit` default).
    pub fn fit(mut self, fit: BoxFit) -> Self {
        self.fit = fit;
        self
    }

    /// Set the alignment of the image inside its container. Defaults to
    /// [`Alignment::TopLeft`] (mirrors the C++ default).
    pub fn alignment(mut self, alignment: Alignment) -> Self {
        self.alignment = alignment;
        self
    }
}

impl Element for Image {
    fn layout(&mut self, _ctx: &Context, c: Constraint) -> Size {
        // C++ `ImageBox::layout` returns the full constraint — the image
        // is rendered inside this container; the inner-fit math runs at
        // render time.
        self.size = c.max_size();
        self.size
    }

    fn show(&mut self, ui: &mut Ui, origin: Point) {
        if self.size.width <= 0.0 || self.size.height <= 0.0 {
            return;
        }
        let inner = Size::new(
            self.intrinsic.width.max(1.0),
            self.intrinsic.height.max(1.0),
        );
        let container = self.size;
        let (fitted_inner, fitted_container) = apply_box_fit(self.fit, inner, container);
        let (ax, ay) = self.alignment.fractions();

        // Source UV rect: in [0..1] coordinates over the texture. With
        // BoxFit::Cover the source is cropped — fitted_inner is smaller
        // than `inner` and the alignment fractions decide which slice
        // we keep.
        let inner_left = (inner.width - fitted_inner.width) * ax;
        let inner_top = (inner.height - fitted_inner.height) * ay;
        let uv_min = Pos2::new(inner_left / inner.width, inner_top / inner.height);
        let uv_max = Pos2::new(
            (inner_left + fitted_inner.width) / inner.width,
            (inner_top + fitted_inner.height) / inner.height,
        );

        // Destination rect inside the container. With BoxFit::Contain
        // the destination is letterboxed — fitted_container is smaller
        // than `container` and the alignment fractions decide where it
        // sits.
        let container_left = (container.width - fitted_container.width) * ax;
        let container_top = (container.height - fitted_container.height) * ay;
        let dst_min = Pos2::new(origin.x + container_left, origin.y + container_top);
        let dst_max = Pos2::new(
            dst_min.x + fitted_container.width,
            dst_min.y + fitted_container.height,
        );

        let dst = Rect::from_min_max(dst_min, dst_max);
        let uv = Rect::from_min_max(uv_min, uv_max);

        // Shadow first, so the artwork composites on top of it. Two offset
        // passes (a slightly expanded faint one, then a tighter one) fake a
        // soft penumbra without a blur pass — egui's painter can only tint
        // the texture, so this reuses the artwork's own alpha as a
        // silhouette.
        if let Some((width, color)) = self.contour {
            ui.painter().image(self.texture, dst.expand(width), uv, color);
        }
        if let Some(color) = self.drop_shadow {
            let offset = egui::vec2(0.0, dst.height() * 0.035 + 4.0);
            let shadow = dst.translate(offset);
            ui.painter()
                .image(self.texture, shadow.expand(3.0), uv, crate::client::ui::theme::fade(color, 0.55));
            ui.painter()
                .image(self.texture, shadow, uv, crate::client::ui::theme::fade(color, 0.9));
        }

        ui.painter().image(self.texture, dst, uv, Color32::WHITE);
    }
}
