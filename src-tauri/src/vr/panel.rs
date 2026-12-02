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
    /// The world this shot was taken in, used by the "add" action.
    pub world_id: String,
    /// The action pill's label, e.g. "Open in App", "Add world" or "Adding…".
    ///
    /// Passed in rather than derived from `in_library` so a transient state such
    /// as a request in flight can be shown without the renderer knowing about it.
    pub action: String,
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

/// Whether the panel is being pointed at or held, which decides the border.
///
/// The panel has no other way to tell the user their hand is in range: it is
/// drawn over the hand, so depth cannot be judged by eye. A border change is
/// the cheapest honest cue, and it costs nothing until it changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Feedback {
    /// Nothing is near the panel: the usual hairline frame.
    #[default]
    None,
    /// A hand is inside the grab area, so a grip would take it.
    InRange,
    /// The panel is being held and is following a hand.
    Grabbed,
    /// The panel is fixed in the play space, not held by anything.
    Pinned,
}

impl Feedback {
    /// The border tint and opacity, or `None` when the border is hidden.
    ///
    /// Returned as linear 0..1 components because that is what
    /// `SetOverlayColor` takes; the border texture itself is white, so this is
    /// the whole colour.
    ///
    /// All three are deliberately faint. The picture is the subject and the
    /// border exists only to say what a grip or a trigger will do, so it is
    /// tuned to be noticed when looked at and ignored otherwise. The states stay
    /// distinguishable by hue first and opacity second, because a difference of
    /// a few hundredths of alpha is not one you can read at a glance in a
    /// headset.
    pub fn color(self) -> Option<(f32, f32, f32, f32)> {
        match self {
            // A cool, quiet hint that a grip will take hold.
            Feedback::None => None,
            Feedback::InRange => Some((0.24, 0.78, 1.0, 0.28)),
            // Green while it is in your hand, so "held" is unmistakable without
            // being loud.
            Feedback::Grabbed => Some((0.45, 0.95, 0.55, 0.40)),
            // Amber once it is fixed in the room. The most solid of the three,
            // because it is the only state that outlives the hand that made it
            // and the border is the only thing saying so.
            Feedback::Pinned => Some((1.0, 0.82, 0.40, 0.52)),
        }
    }
}

/// Render a receipt, using `photo` (already scaled to the panel's aspect) when
/// one is available. A missing photo is drawn as a placeholder rather than
/// failing, because the picture is often still being written when the panel
/// first appears.
///
/// This is the composited panel as it looks at full opacity: the picture with
/// the chrome over it. The overlay does not use it directly — it uploads
/// [`picture_layer`] and [`chrome_layer`] separately so the chrome's opacity can
/// be driven per frame — but previews and tests want the whole thing in one
/// image, and that is what this gives them.
pub fn render(receipt: &Receipt, photo: Option<&Pixmap>) -> Pixmap {
    let picture = picture_layer(photo);
    let chrome = chrome_layer(receipt, picture.width(), picture.height());
    composite(&picture, &chrome)
}

/// Draw `chrome` over `picture` and return the result.
///
/// The overlay keeps the two apart so it can dim the caption; anything that
/// wants the panel as a single image (a preview PNG, a test) composites them
/// here. Kept separate from [`render`] so a caller that has already produced both
/// layers does not have to render them a second time.
pub fn composite(picture: &Pixmap, chrome: &Pixmap) -> Pixmap {
    let mut pixmap = picture.clone();
    pixmap.draw_pixmap(
        0,
        0,
        chrome.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
    pixmap
}

/// The picture alone, clipped to the panel's rounded frame, with the hairline.
///
/// Separated from the chrome so the overlay can dim the caption without
/// re-uploading this. That matters: this texture is 2.3 MB, and re-uploading it
/// to change a caption's opacity is what used to make the picture flash.
pub fn picture_layer(photo: Option<&Pixmap>) -> Pixmap {
    let (width, height) = photo
        .map(|image| (image.width(), image.height()))
        .unwrap_or((WIDTH, HEIGHT));
    let layout = super::layout::receipt_sized(width, height);
    let mut pixmap = Pixmap::new(width, height).expect("panel size is non-zero");
    pixmap.fill(Color::TRANSPARENT);

    draw_picture(&mut pixmap, &layout, photo);

    // The picture is drawn to the panel's edges, so the rounded corners have to
    // be cut last, after everything else has been composited on top.
    let mut mask = tiny_skia::Mask::new(width, height).expect("panel size is non-zero");
    mask.fill_path(
        &frame_path(width, height),
        FillRule::Winding,
        true,
        Transform::identity(),
    );
    pixmap.apply_mask(&mask);

    // A hairline border reads as a frame rather than a floating cut-out. Kept
    // to one pixel and very low contrast so it does not eat into the picture.
    pixmap.stroke_path(
        &rounded(
            Rect::new(0.5, 0.5, width as f32 - 1.0, height as f32 - 1.0),
            theme::RADIUS,
        ),
        &paint(Color::from_rgba8(255, 255, 255, 18)),
        &tiny_skia::Stroke {
            width: 1.0,
            ..Default::default()
        },
        Transform::identity(),
        None,
    );

    pixmap
}

/// The caption and its controls on transparency, for overlaying on the picture.
///
/// Drawn as its own layer so its opacity can be changed with a single
/// `SetOverlayAlpha` instead of a texture upload. The overlay shows it at less
/// than full opacity while the panel is ignored and brings it up when the
/// pointer arrives, so the chrome stops competing with the photograph.
pub fn chrome_layer(receipt: &Receipt, width: u32, height: u32) -> Pixmap {
    let layout = super::layout::receipt_sized(width, height);
    let mut pixmap = Pixmap::new(width, height).expect("panel size is non-zero");
    pixmap.fill(Color::TRANSPARENT);

    draw_close(&mut pixmap, &layout);
    if let Some(fonts) = text::fonts() {
        draw_caption(&mut pixmap, &layout, receipt, fonts);
        draw_pills(&mut pixmap, &layout, receipt, fonts);
    }

    // The same rounded frame as the picture, so no control can ever spill past
    // the panel's corners even if one is moved outwards later.
    let mut mask = tiny_skia::Mask::new(width, height).expect("panel size is non-zero");
    mask.fill_path(
        &frame_path(width, height),
        FillRule::Winding,
        true,
        Transform::identity(),
    );
    pixmap.apply_mask(&mask);

    pixmap
}

/// The panel's outline: a full-size rectangle with rounded corners.
fn frame_path(width: u32, height: u32) -> Path {
    rounded(
        Rect::new(0.0, 0.0, width as f32, height as f32),
        theme::RADIUS,
    )
}

/// Return the border layer as a white rounded outline on transparency.
///
/// The colour is applied at runtime with `SetOverlayColor`, which multiplies
/// the texture. Drawing it white means one texture serves every feedback state,
/// so switching between "in range" and "grabbed" never re-uploads anything.
pub fn border_layer(width: u32, height: u32) -> Pixmap {
    let mut pixmap = Pixmap::new(width, height).expect("panel size is non-zero");
    pixmap.fill(Color::TRANSPARENT);

    let stroke = BORDER_WIDTH;
    let inset = stroke / 2.0;
    pixmap.stroke_path(
        &rounded(
            Rect::new(inset, inset, width as f32 - stroke, height as f32 - stroke),
            theme::RADIUS,
        ),
        &paint(Color::WHITE),
        &tiny_skia::Stroke {
            width: stroke,
            ..Default::default()
        },
        Transform::identity(),
        None,
    );

    pixmap
}

/// Thickness of the feedback border, in panel pixels. Thin on purpose: at 4 px
/// it read as a bezel competing with the photograph's own edges. 2 px is still
/// visible at a metre without claiming any of the picture.
pub const BORDER_WIDTH: f32 = 2.0;

/// The dot that marks where the laser is pointing.
///
/// SteamVR draws its own pointer only while the dashboard is open, so the panel
/// draws one too: it has to stay usable in normal play. A dark rim keeps the dot
/// legible over a bright sky, and it survives the runtime tint because the tint
/// multiplies, and black stays black.
pub fn cursor_layer() -> Pixmap {
    const SIZE: u32 = 64;
    const RADIUS: f32 = 15.0;

    let mut pixmap = Pixmap::new(SIZE, SIZE).expect("cursor size is non-zero");
    pixmap.fill(Color::TRANSPARENT);
    let centre = SIZE as f32 / 2.0;

    pixmap.fill_path(
        &circle(centre, centre, RADIUS + 3.0),
        &paint(Color::from_rgba8(0, 0, 0, 120)),
        FillRule::Winding,
        Transform::identity(),
        None,
    );
    pixmap.fill_path(
        &circle(centre, centre, RADIUS),
        &paint(Color::WHITE),
        FillRule::Winding,
        Transform::identity(),
        None,
    );

    pixmap
}

/// The ring drawn around the close button while the pointer is over it.
///
/// The button is a 36 px disc, so this is a circle. White, and tinted at runtime
/// like the border, so hovering costs one `SetOverlayColor` and no upload.
pub fn focus_layer() -> Pixmap {
    const SIZE: u32 = 64;
    const RADIUS: f32 = 26.0;
    const STROKE: f32 = 5.0;

    let mut pixmap = Pixmap::new(SIZE, SIZE).expect("focus size is non-zero");
    pixmap.fill(Color::TRANSPARENT);
    let centre = SIZE as f32 / 2.0;

    pixmap.stroke_path(
        &circle(centre, centre, RADIUS),
        &paint(Color::WHITE),
        &tiny_skia::Stroke {
            width: STROKE,
            ..Default::default()
        },
        Transform::identity(),
        None,
    );

    pixmap
}

/// A circle, drawn as a square rounded to its own inradius.
fn circle(centre_x: f32, centre_y: f32, radius: f32) -> Path {
    rounded(
        Rect::new(
            centre_x - radius,
            centre_y - radius,
            radius * 2.0,
            radius * 2.0,
        ),
        radius,
    )
}

fn draw_picture(pixmap: &mut Pixmap, layout: &Layout, photo: Option<&Pixmap>) {
    match photo {
        Some(image) => {
            // Cover the panel: scale by the larger ratio so there are never
            // letterbox bars, then centre. A 16:9 source lands exactly.
            let scale =
                (layout.image.w / image.width() as f32).max(layout.image.h / image.height() as f32);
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
    let title = text::fit(
        &fonts.bold,
        receipt.title(),
        theme::TITLE_PX,
        layout.title.w,
    );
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
        &text::fit(
            &fonts.regular,
            &receipt.action,
            theme::PILL_PX,
            rect.w - 24.0,
        ),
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
    builder.cubic_to(
        right,
        bottom - r + k,
        right - r + k,
        bottom,
        right - r,
        bottom,
    );
    builder.line_to(left + r, bottom);
    builder.cubic_to(left + r - k, bottom, left, bottom - r + k, left, bottom - r);
    builder.line_to(left, top + r);
    builder.cubic_to(left, top + r - k, left + r - k, top, left + r, top);
    builder.close();

    builder
        .finish()
        .expect("rounded rect has at least two segments")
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
            world_id: "wrld_00000000-0000-4000-8000-000000000002".into(),
            action: "Open in App".into(),
        }
    }

    fn photo() -> Pixmap {
        let mut pixmap = Pixmap::new(WIDTH, HEIGHT).unwrap();
        // A recognisable non-panel colour so "picture present" is testable.
        // Already at panel size: the overlay scales before it draws, and the
        // layer uses the pixmap's own dimensions.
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
        for (x, y) in [
            (0, 0),
            (WIDTH - 1, 0),
            (0, HEIGHT - 1),
            (WIDTH - 1, HEIGHT - 1),
        ] {
            assert_eq!(pixmap.pixel(x, y).unwrap().alpha(), 0, "corner {x},{y}");
        }
    }

    #[test]
    fn a_portrait_photo_fills_a_tall_panel() {
        let mut pixmap = Pixmap::new(576, 1024).unwrap();
        pixmap.fill(Color::from_rgba8(200, 60, 40, 255));
        let rendered = render(&receipt(), Some(&pixmap));
        assert_eq!(rendered.width(), 576);
        assert_eq!(rendered.height(), 1024);
        let top = rendered.pixel(288, 8).unwrap();
        let bottom = rendered.pixel(288, 700).unwrap();
        assert_eq!(top.red(), 200, "the top of a portrait shot was cropped");
        assert_eq!(bottom.red(), 200, "the middle of a portrait shot was cropped");
    }

    #[test]
    fn the_picture_reaches_the_panel_edges() {
        let pixmap = render(&receipt(), Some(&photo()));
        // Just inside the top edge, away from the rounded corners and the
        // close button, should be the picture itself.
        let pixel = pixmap.pixel(WIDTH / 2, 6).unwrap();
        assert_eq!(pixel.alpha(), 255);
        // The source is red-dominant; the scrim only covers the bottom.
        assert!(
            pixel.red() > pixel.blue(),
            "expected picture, got {pixel:?}"
        );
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

    /// The chrome layer must carry the caption and controls and nothing else, so
    /// dimming it never dims the picture underneath.
    #[test]
    fn the_chrome_layer_holds_the_caption_and_leaves_the_picture_clear() {
        let chrome = chrome_layer(&receipt(), WIDTH, HEIGHT);
        let layout = crate::vr::layout::receipt();

        // The middle of the picture is untouched by the chrome.
        let centre = chrome.pixel(WIDTH / 2, HEIGHT / 3).unwrap();
        assert_eq!(centre.alpha(), 0, "the chrome must not cover the picture");

        // The caption band does have ink in it.
        let mut ink = 0;
        for y in layout.title.y as u32..layout.open.bottom() as u32 {
            for x in layout.title.x as u32..layout.open.right() as u32 {
                if chrome.pixel(x, y).map(|pixel| pixel.alpha()).unwrap_or(0) > 0 {
                    ink += 1;
                }
            }
        }
        assert!(
            ink > 500,
            "expected caption and controls, found {ink} pixels"
        );
    }

    /// Compositing the two layers must give exactly the same panel as rendering
    /// the whole thing, or a preview would not match the headset.
    #[test]
    fn the_composite_matches_the_rendered_panel() {
        let receipt = receipt();
        let photo = photo();
        let combined = render(&receipt, Some(&photo));
        let layered = composite(
            &picture_layer(Some(&photo)),
            &chrome_layer(&receipt, WIDTH, HEIGHT),
        );
        assert_eq!(combined.data(), layered.data());
    }

    /// Dimming the chrome must leave the picture byte-for-byte untouched, which
    /// is the whole reason it is a separate texture.
    #[test]
    fn dimming_the_chrome_does_not_touch_the_picture() {
        let photo = photo();
        let picture = picture_layer(Some(&photo));
        let before = picture.data().to_vec();
        // Rendering the chrome is independent of the picture entirely.
        let _ = chrome_layer(&receipt(), WIDTH, HEIGHT);
        assert_eq!(picture.data(), before.as_slice());
    }

    /// The in-range border must actually be visible along the panel's edge, or
    /// the cue it exists to provide does nothing. It is thin and faint now, so
    /// the test looks for the edge's own alpha rather than a bright line.
    #[test]
    fn the_border_layer_tints_the_edge() {
        let layer = border_layer(WIDTH, HEIGHT);
        // Sample down the left edge, inside the rounded corner.
        let mut visible = 0;
        for y in 60..HEIGHT - 60 {
            if layer.pixel(1, y).map(|pixel| pixel.alpha()).unwrap_or(0) > 100 {
                visible += 1;
            }
        }
        assert!(
            visible > 100,
            "expected an edge border, {visible} pixels found"
        );
    }

    /// A 2 px border must not creep inwards: the picture's edge is the point.
    #[test]
    fn the_border_stays_within_two_pixels_of_the_edge() {
        let layer = border_layer(WIDTH, HEIGHT);
        let y = HEIGHT / 2;
        assert!(
            layer.pixel(1, y).unwrap().alpha() > 100,
            "the border should be drawn on the edge"
        );
        assert_eq!(
            layer.pixel(4, y).unwrap().alpha(),
            0,
            "the border must not reach into the picture"
        );
    }

    #[test]
    fn the_border_layer_leaves_the_centre_clear() {
        let layer = border_layer(WIDTH, HEIGHT);
        let centre = layer.pixel(WIDTH / 2, HEIGHT / 2).unwrap();
        assert_eq!(centre.alpha(), 0, "the border must not cover the picture");
    }

    /// The three states must differ by hue, not just by alpha: at these
    /// opacities a difference of a few hundredths is invisible in a headset, so
    /// a change of hue is what actually carries the meaning.
    #[test]
    fn feedback_states_are_distinguishable_and_none_is_hidden() {
        assert!(Feedback::None.color().is_none());
        let in_range = Feedback::InRange.color().expect("in-range has a colour");
        let grabbed = Feedback::Grabbed.color().expect("grabbed has a colour");
        let pinned = Feedback::Pinned.color().expect("pinned has a colour");

        // In range is cool, grabbed is green, pinned is amber. Compare the
        // channel that distinguishes each pair rather than the whole tuple, so
        // a future tweak to alpha cannot quietly make two states look alike.
        assert!(in_range.2 > in_range.0, "in-range should be cool");
        assert!(grabbed.1 > grabbed.0, "grabbed should be green");
        assert!(pinned.0 > pinned.2, "pinned should be warm");
        assert_ne!(grabbed.1, pinned.1, "grabbed and pinned must not match");
    }

    /// The chrome must recede behind the picture: every state is faint enough to
    /// ignore, and none of them is more than half opaque.
    #[test]
    fn the_border_never_competes_with_the_picture() {
        for state in [Feedback::InRange, Feedback::Grabbed, Feedback::Pinned] {
            let (_, _, _, alpha) = state.color().expect("state has a colour");
            assert!(
                alpha <= 0.55,
                "{state:?} is too strong at {alpha}, it would pull the eye off the picture"
            );
        }
    }

    /// The pointer dot has to be opaque in the middle and clear at the rim, or
    /// it either cannot be seen or covers the button it is pointing at.
    #[test]
    fn the_cursor_layer_is_a_solid_dot() {
        let layer = cursor_layer();
        let centre = layer.pixel(32, 32).unwrap();
        assert!(
            centre.alpha() > 200,
            "cursor centre should be solid, got {centre:?}"
        );
        // A corner is outside the circle, so the overlay is not a square.
        assert_eq!(layer.pixel(0, 0).unwrap().alpha(), 0);
    }

    /// The hover ring must be an outline, not a disc: it sits on the close
    /// button and would hide the "×" if it filled in.
    #[test]
    fn the_focus_layer_is_a_ring() {
        let layer = focus_layer();
        // The ring passes near the edge, and the middle is clear.
        let mut ring_pixels = 0;
        for x in 0..64 {
            if layer.pixel(x, 32).map(|p| p.alpha()).unwrap_or(0) > 100 {
                ring_pixels += 1;
            }
        }
        assert!(
            ring_pixels >= 4,
            "expected a ring, found {ring_pixels} pixels"
        );
        assert_eq!(
            layer.pixel(32, 32).unwrap().alpha(),
            0,
            "the ring must not cover the glyph"
        );
    }

    /// The hover ring is drawn white so a runtime tint can colour it without a
    /// second texture. `tiny-skia` stores premultiplied pixels, so only the
    /// fully opaque ones read as pure white; the antialiased edges are dimmer by
    /// design and are excluded.
    #[test]
    fn the_focus_layer_is_white_for_tinting() {
        let layer = focus_layer();
        let opaque: Vec<_> = layer
            .pixels()
            .iter()
            .filter(|pixel| pixel.alpha() == 255)
            .collect();
        assert!(!opaque.is_empty(), "the ring should have solid pixels");
        assert!(
            opaque
                .iter()
                .all(|pixel| pixel.red() == 255 && pixel.green() == 255 && pixel.blue() == 255),
            "the ring must be white for the tint to work"
        );
    }

    #[test]
    fn the_cursor_disc_is_white_with_a_dark_rim() {
        let layer = cursor_layer();
        let disc = layer.pixel(32, 32).unwrap();
        assert_eq!(
            (disc.red(), disc.green(), disc.blue()),
            (255, 255, 255),
            "the dot itself must be white"
        );
        // A rim pixel is dark, which keeps the dot legible against the picture.
        let rim = layer.pixel(32, 32 - 17).unwrap();
        assert!(rim.alpha() > 0, "the rim should be drawn");
        assert!(rim.red() < 60, "the rim should be dark, got {rim:?}");
    }
}
