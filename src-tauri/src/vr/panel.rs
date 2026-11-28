//! Draws the receipt panel into an RGBA pixmap.
//!
//! Everything here is pure: given a [`Receipt`] and an optional picture, it
//! produces pixels. That keeps the drawing testable as a PNG on disk, and means
//! milestone 2 only has to hand this buffer to OpenVR.
//!
//! ## Shape
//!
//! The picture is the panel. It is drawn full-bleed to the panel's rounded
//! frame, and the caption is layered over its lower band behind a gradient
//! scrim, the same way the gallery cards in the desktop app label their images.
//! A screenshot popup whose subject is a screenshot should not spend most of
//! its area on chrome.
//!
//! ## Channel order
//!
//! `tiny-skia` produces **RGBA**. OpenVR's `SetOverlayRaw` takes a raw pointer
//! with no format argument and is widely reported to expect **BGRA** on
//! Windows. The swap therefore happens at submission time, not here, so the
//! renderer stays in one canonical order and the single uncertain conversion
//! lives next to the OpenVR call.

use tiny_skia::{Color, FillRule, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Transform};

use super::layout::{Layout, Rect};
use super::text;
use super::{theme, HEIGHT, WIDTH};

/// What the receipt says. Text is pre-formatted by the caller so the renderer
/// never touches the database or the clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    /// World the shot was taken in, or an empty string when unknown.
    pub world_name: String,
    /// Resolution and time, e.g. "1920×1080  ·  23:47".
    pub subtitle: String,
    /// Status pill, e.g. "Added to library".
    pub status: String,
    /// Whether the world is now in the library, which selects the pill colour.
    pub in_library: bool,
    /// Absolute path of the screenshot, used by the "open" action.
    pub path: String,
}

impl Receipt {
    fn title(&self) -> &str {
        if self.world_name.trim().is_empty() {
            "Screenshot"
        } else {
            self.world_name.trim()
        }
    }
}

/// Render a receipt, using `photo` (already scaled to the panel's aspect) when
/// one is available. A missing photo is drawn as a placeholder rather than
/// failing, because the picture is often still being written when the panel
/// first appears.
pub fn render(receipt: &Receipt, photo: Option<&Pixmap>) -> Pixmap {
    let layout = super::layout::receipt();
    let mut pixmap = Pixmap::new(WIDTH, HEIGHT).expect("panel size is non-zero");
    pixmap.fill(Color::TRANSPARENT);

    let frame = rounded(Rect::new(0.0, 0.0, WIDTH as f32, HEIGHT as f32), theme::RADIUS);

    draw_picture(&mut pixmap, &layout, photo);
    draw_close(&mut pixmap, &layout);

    if let Some(fonts) = text::fonts() {
        draw_caption(&mut pixmap, &layout, receipt, fonts);
        draw_pills(&mut pixmap, &layout, receipt, fonts);
    }

    // The picture is drawn to the panel's edges, so the rounded corners have to
    // be cut last, after everything else has been composited on top.
    let mut mask = tiny_skia::Mask::new(WIDTH, HEIGHT).expect("panel size is non-zero");
    mask.fill_path(&frame, FillRule::Winding, true, Transform::identity());
    pixmap.apply_mask(&mask);

    // A hairline border reads as a frame rather than a floating cut-out. Kept
    // to one pixel and low contrast so it does not eat into the picture.
    pixmap.stroke_path(
        &rounded(
            Rect::new(0.5, 0.5, WIDTH as f32 - 1.0, HEIGHT as f32 - 1.0),
            theme::RADIUS,
        ),
        &paint(Color::from_rgba8(255, 255, 255, 30)),
        &tiny_skia::Stroke {
            width: 1.0,
            ..Default::default()
        },
        Transform::identity(),
        None,
    );

    pixmap
}

fn draw_picture(pixmap: &mut Pixmap, layout: &Layout, photo: Option<&Pixmap>) {
    match photo {
        Some(image) => {
            // Cover the panel: scale by the larger ratio so there are never
            // letterbox bars, then centre. A 16:9 source lands exactly.
            let scale = (layout.image.w / image.width() as f32)
                .max(layout.image.h / image.height() as f32);
            let drawn_w = image.width() as f32 * scale;
            let drawn_h = image.height() as f32 * scale;
            let offset_x = layout.image.x + (layout.image.w - drawn_w) / 2.0;
            let offset_y = layout.image.y + (layout.image.h - drawn_h) / 2.0;

            pixmap.draw_pixmap(
                offset_x.round() as i32,
                offset_y.round() as i32,
                image.as_ref(),
                &PixmapPaint::default(),
                Transform::from_scale(scale, scale),
                None,
            );
        }
        None => {
            pixmap.fill_path(
                &rounded(layout.image, theme::RADIUS),
                &paint(theme::placeholder()),
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }
}

fn draw_close(pixmap: &mut Pixmap, layout: &Layout) {
    let rect = layout.close;
    let disc = rounded(rect, rect.w / 2.0);
    // A dim disc so the glyph is legible over a bright sky.
    pixmap.fill_path(
        &disc,
        &paint(Color::from_rgba8(0, 0, 0, 120)),
        FillRule::Winding,
        Transform::identity(),
        None,
    );

    let Some(fonts) = text::fonts() else {
        return;
    };
    // A multiplication sign is the closest thing to an X in a text face and
    // avoids hand-drawing two strokes.
        text::draw_centered(
            pixmap,
            &fonts.regular,
            "×",
            rect.x,
            rect.w,
            text::baseline_in(rect, 24.0),
            24.0,
            theme::text(),
        );
}

fn draw_caption(pixmap: &mut Pixmap, layout: &Layout, receipt: &Receipt, fonts: &text::Fonts) {
    let title = text::fit(&fonts.bold, receipt.title(), theme::TITLE_PX, layout.title.w);
    text::draw_shadowed(
        pixmap,
        &fonts.bold,
        &title,
        layout.title.x,
        text::baseline_in(layout.title, theme::TITLE_PX),
        theme::TITLE_PX,
        theme::text(),
    );

    if !receipt.subtitle.is_empty() {
        let subtitle = text::fit(
            &fonts.regular,
            &receipt.subtitle,
            theme::SUB_PX,
            layout.sub.w,
        );
        text::draw_shadowed(
            pixmap,
            &fonts.regular,
            &subtitle,
            layout.sub.x,
            text::baseline_in(layout.sub, theme::SUB_PX),
            theme::SUB_PX,
            theme::muted(),
        );
    }
}

fn draw_pills(pixmap: &mut Pixmap, layout: &Layout, receipt: &Receipt, fonts: &text::Fonts) {
    // Library status is not an action, so it gets no button: a dot and a word,
    // in the same quiet register as the subtitle. A filled pill here would pull
    // the eye away from the picture for something the user already knows.
    if !receipt.status.is_empty() {
        let rect = layout.status;
        let label = text::fit(
            &fonts.regular,
            &receipt.status,
            theme::PILL_PX,
            rect.w - 24.0,
        );
        let label_w = text::measure(&fonts.regular, &label, theme::PILL_PX);
        let dot_radius = 4.0;

        // Right-aligned against the open chip so the row reads as one group.
        let label_x = rect.right() - label_w;
        let dot_cx = label_x - dot_radius - 8.0;
        let dot_cy = rect.y + rect.h / 2.0;

        let dot = rounded(
            Rect::new(
                dot_cx - dot_radius,
                dot_cy - dot_radius,
                dot_radius * 2.0,
                dot_radius * 2.0,
            ),
            dot_radius,
        );
        let dot_color = if receipt.in_library {
            theme::accent()
        } else {
            theme::muted()
        };
        pixmap.fill_path(
            &dot,
            &paint(dot_color),
            FillRule::Winding,
            Transform::identity(),
            None,
        );

        text::draw_shadowed(
            pixmap,
            &fonts.regular,
            &label,
            label_x,
            text::baseline_in(rect, theme::PILL_PX),
            theme::PILL_PX,
            theme::muted(),
        );
    }

    // The one clickable thing in the caption. A translucent chip rather than a
    // filled accent button: it has to be findable, not loud.
    let rect = layout.open;
    let pill = rounded(rect, rect.h / 2.0);
    pixmap.fill_path(
        &pill,
        &paint(Color::from_rgba8(0, 0, 0, 140)),
        FillRule::Winding,
        Transform::identity(),
        None,
    );
    pixmap.stroke_path(
        &pill,
        &paint(Color::from_rgba8(255, 255, 255, 46)),
        &tiny_skia::Stroke {
            width: 1.5,
            ..Default::default()
        },
        Transform::identity(),
        None,
    );
    text::draw_centered(
        pixmap,
        &fonts.regular,
        "Open in App",
        rect.x,
        rect.w,
        text::baseline_in(rect, theme::PILL_PX),
        theme::PILL_PX,
        theme::text(),
    );
}

/// A rectangle with circular corners.
///
/// `tiny-skia` has no rounded-rectangle constructor, so each corner is two
/// quarter-circle cubic segments. The magic constant is the standard cubic
/// approximation of a quarter circle, `4/3 * tan(pi/8)`.
fn rounded(rect: Rect, radius: f32) -> Path {
    const KAPPA: f32 = 0.552_284_8;
    let radius = radius.min(rect.w / 2.0).min(rect.h / 2.0).max(0.0);
    if radius <= 0.0 {
        return PathBuilder::from_rect(
            tiny_skia::Rect::from_xywh(rect.x, rect.y, rect.w, rect.h)
                .expect("layout rects are non-empty"),
        );
    }
    let (left, top) = (rect.x, rect.y);
    let (right, bottom) = (rect.right(), rect.bottom());
    let (r, k) = (radius, radius * KAPPA);

    let mut builder = PathBuilder::new();
    builder.move_to(left + r, top);
    builder.line_to(right - r, top);
    builder.cubic_to(right - r + k, top, right, top + r - k, right, top + r);
    builder.line_to(right, bottom - r);
    builder.cubic_to(right, bottom - r + k, right - r + k, bottom, right - r, bottom);
    builder.line_to(left + r, bottom);
    builder.cubic_to(left + r - k, bottom, left, bottom - r + k, left, bottom - r);
    builder.line_to(left, top + r);
    builder.cubic_to(left, top + r - k, left + r - k, top, left + r, top);
    builder.close();

    builder.finish().expect("rounded rect has at least two segments")
}

fn paint(color: Color) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    paint
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receipt() -> Receipt {
        Receipt {
            world_name: "Sample World".into(),
            subtitle: "1920×1080  ·  23:47".into(),
            status: "Added".into(),
            in_library: true,
            path: "C:/Pictures/VRChat/shot.png".into(),
        }
    }

    fn photo() -> Pixmap {
        let mut pixmap = Pixmap::new(1920, 1080).unwrap();
        // A recognisable non-panel colour so "picture present" is testable.
        pixmap.fill(Color::from_rgba8(200, 60, 40, 255));
        pixmap
    }

    #[test]
    fn renders_opaque_pixels_inside_the_panel() {
        let pixmap = render(&receipt(), None);
        assert_eq!(pixmap.width(), WIDTH);
        assert_eq!(pixmap.height(), HEIGHT);
        let centre = pixmap.pixel(WIDTH / 2, HEIGHT / 2).unwrap();
        assert_eq!(centre.alpha(), 255);
    }

    #[test]
    fn corners_are_transparent_for_rounded_edges() {
        let pixmap = render(&receipt(), Some(&photo()));
        for (x, y) in [(0, 0), (WIDTH - 1, 0), (0, HEIGHT - 1), (WIDTH - 1, HEIGHT - 1)] {
            assert_eq!(pixmap.pixel(x, y).unwrap().alpha(), 0, "corner {x},{y}");
        }
    }

    #[test]
    fn the_picture_reaches_the_panel_edges() {
        let pixmap = render(&receipt(), Some(&photo()));
        // Just inside the top edge, away from the rounded corners and the
        // close button, should be the picture itself.
        let pixel = pixmap.pixel(WIDTH / 2, 6).unwrap();
        assert_eq!(pixel.alpha(), 255);
        // The source is red-dominant; the scrim only covers the bottom.
        assert!(pixel.red() > pixel.blue(), "expected picture, got {pixel:?}");
    }

    #[test]
    fn the_caption_does_not_dim_the_picture() {
        let pixmap = render(&receipt(), Some(&photo()));
        // With no scrim, the picture keeps its colour all the way down the
        // panel. Only the glyphs and controls darken anything.
        let top = pixmap.pixel(WIDTH / 2, 40).unwrap();
        let bottom = pixmap.pixel(WIDTH / 2, HEIGHT - 8).unwrap();
        assert_eq!(
            (top.red(), top.green(), top.blue()),
            (bottom.red(), bottom.green(), bottom.blue()),
            "the picture should not be darkened anywhere"
        );
    }

    #[test]
    fn missing_photo_still_produces_a_panel() {
        let pixmap = render(&receipt(), None);
        let centre = pixmap.pixel(WIDTH / 2, HEIGHT / 3).unwrap();
        assert_eq!(centre.alpha(), 255);
    }

    #[test]
    fn empty_world_name_falls_back_to_a_title() {
        let mut value = receipt();
        value.world_name = "   ".into();
        assert_eq!(value.title(), "Screenshot");
    }

    #[test]
    fn rounded_path_stays_within_its_rect() {
        let path = rounded(Rect::new(10.0, 20.0, 100.0, 60.0), 12.0);
        let bounds = path.bounds();
        assert!(bounds.left() >= 9.9 && bounds.right() <= 110.1);
        assert!(bounds.top() >= 19.9 && bounds.bottom() <= 80.1);
    }

    #[test]
    fn oversized_radius_is_clamped() {
        let path = rounded(Rect::new(0.0, 0.0, 40.0, 20.0), 500.0);
        assert!(!path.is_empty());
    }
}
