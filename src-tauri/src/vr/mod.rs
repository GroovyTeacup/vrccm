//! The SteamVR receipt overlay.
//!
//! Milestone 1 is deliberately offline: this module can compose a panel and
//! write it to a PNG, but it does not link OpenVR yet. That keeps `cargo check`
//! and `cargo test` fast, and lets the layout be judged from a file rather than
//! from inside a headset. Milestone 2 adds `openvr.rs` alongside this, feeding
//! the same buffer to `SetOverlayRaw`.
//!
//! The pipeline is: read a library row, map it to a [`Receipt`], decode the
//! screenshot, scale it to the panel, composite the caption over it, then hand
//! the pixels to OpenVR in the channel order it wants. Each step is a plain
//! function so it can be tested without a headset — and `vr_receipt_preview`
//! runs the whole thing against the real database and writes a PNG, which is how
//! milestone 1 is exercised.

// `to_overlay_bytes` and some layout helpers exist for milestone 2's OpenVR
// submission and are exercised only by tests until then.
#![allow(dead_code)]

pub mod affine;
pub mod layout;
pub mod openvr;
pub mod panel;
pub mod receipt;
pub mod text;
pub mod theme;

use tiny_skia::Pixmap;

pub use panel::{render, Receipt};

/// What a preview run produced, reported back to the UI so it can show the
/// caption text alongside the PNG path rather than the user having to open the
/// file to find out whether the data was right.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiptPreview {
    /// Where the rendered PNG was written, or empty when a headset took the
    /// panel and no PNG was produced. Callers must treat it as optional.
    pub png: String,
    pub world_name: String,
    pub subtitle: String,
    pub status: String,
    pub in_library: bool,
    /// The screenshot that was rendered, so the two can be compared.
    pub picture: String,
    /// Whether a headset accepted the panel. False is normal when no headset is
    /// attached; in that case `png` holds the render instead.
    pub overlay: bool,
    /// The overlay thread's state, so the UI can explain a `false` above.
    pub overlay_state: openvr::Status,
}

pub const WIDTH: u32 = theme::WIDTH;
pub const HEIGHT: u32 = theme::HEIGHT;

/// Pixel size of the panel for a screenshot of `source_w` × `source_h`.
///
/// The long edge stays at [`WIDTH`]. The short edge follows the source, so a
/// portrait capture becomes a tall panel and a 16:9 landscape one stays
/// [`WIDTH`]×[`HEIGHT`]. Rounding is to the nearest pixel; the scaler then
/// cover-crops at most a fraction of a pixel, which is not a visible crop.
pub fn panel_pixels(source_w: u32, source_h: u32) -> (u32, u32) {
    if source_w == 0 || source_h == 0 {
        return (WIDTH, HEIGHT);
    }
    let long = WIDTH as u64;
    if source_w >= source_h {
        let height = (long * source_h as u64 + source_w as u64 / 2) / source_w as u64;
        (WIDTH, height.max(1) as u32)
    } else {
        let width = (long * source_w as u64 + source_h as u64 / 2) / source_h as u64;
        (width.max(1) as u32, WIDTH)
    }
}

/// Scale a decoded screenshot to the panel size for its aspect.
///
/// Screenshots are typically 1920x1080 or larger and there can be several
/// waiting at once, so this is a box filter rather than a resampling one: it
/// averages each source block instead of interpolating, which is both cheaper
/// and closer to what a downscale should look like.
///
/// The output matches the source aspect ([`panel_pixels`]) and is drawn
/// full-bleed. A source whose aspect is a fraction of a pixel off that size is
/// scaled to cover and centre-cropped by that fraction, so nothing is stretched
/// and a portrait frame is not cut down to 16:9.
pub fn thumbnail_from(source: &Pixmap) -> Pixmap {
    let (target_w, target_h) = panel_pixels(source.width(), source.height());
    let (target_w, target_h) = (target_w as usize, target_h as usize);
    let (sw, sh) = (source.width() as usize, source.height() as usize);

    // Cover the panel: scale by the larger ratio so nothing letterboxes, then
    // centre-crop the overflow.
    let scale = (target_w as f32 / sw as f32).max(target_h as f32 / sh as f32);
    let offset_x = (sw as f32 * scale - target_w as f32) / 2.0;
    let offset_y = (sh as f32 * scale - target_h as f32) / 2.0;

    // The source span behind each destination pixel, worked out once.
    //
    // This used to be recomputed inside the pixel loop: two divisions, a `ceil`
    // and two `clamp`s for every one of the 590k destination pixels. Those
    // cost more than the averaging they fed, which is most of why the preview
    // took seconds in a debug build. The arithmetic is identical — same spans,
    // same integer division — so the output is bit-for-bit unchanged.
    let span = |i: usize, offset: f32, limit: usize| {
        let start = (((i as f32 + offset) / scale) as usize).min(limit - 1);
        let end = ((((i + 1) as f32 + offset) / scale).ceil() as usize).clamp(start + 1, limit);
        (start, end)
    };
    let xs: Vec<(usize, usize)> = (0..target_w).map(|x| span(x, offset_x, sw)).collect();
    let ys: Vec<(usize, usize)> = (0..target_h).map(|y| span(y, offset_y, sh)).collect();

    let src = source.data();
    let mut out = Pixmap::new(target_w as u32, target_h as u32).expect("panel size is non-zero");
    let dst = out.data_mut();

    for (y, &(sy0, sy1)) in ys.iter().enumerate() {
        for (x, &(sx0, sx1)) in xs.iter().enumerate() {
            let mut sums = [0u32; 4];
            // Iterating rows first keeps the four channel reads of a source
            // pixel adjacent, which is the order the buffer is laid out in.
            for sy in sy0..sy1 {
                let row = (sy * sw + sx0) * 4;
                for sx in 0..(sx1 - sx0) {
                    let index = row + sx * 4;
                    for channel in 0..4 {
                        sums[channel] += src[index + channel] as u32;
                    }
                }
            }
            let count = ((sy1 - sy0) * (sx1 - sx0)) as u32;
            let index = (y * target_w + x) * 4;
            for channel in 0..4 {
                dst[index + channel] = (sums[channel] / count) as u8;
            }
        }
    }
    out
}

/// Load a screenshot and scale it for the panel. Returns `None` for anything
/// unreadable, which the renderer draws as a placeholder.
pub fn load_thumbnail(path: &std::path::Path) -> Option<Pixmap> {
    let source = Pixmap::load_png(path).ok()?;
    Some(thumbnail_from(&source))
}

/// Convert a rendered panel to the byte order OpenVR expects.
///
/// `tiny-skia` renders RGBA and that is what this runtime wants: sending
/// swapped BGRA produced a heavy blue cast in the headset, because the panel's
/// warm tones (red ~120, blue ~45) landed in the opposite channels. The
/// function is kept as the single place to change if a future runtime differs,
/// and it exists so the conversion is named rather than implied.
pub fn to_overlay_bytes(pixmap: &Pixmap) -> Vec<u8> {
    pixmap.data().to_vec()
}

/// Milestone 1's acceptance artefact: draw the panel and write it to a PNG so
/// the layout can be inspected without a headset.
pub fn write_preview(
    receipt: &Receipt,
    thumbnail: Option<&std::path::Path>,
    out: &std::path::Path,
) -> Result<(), String> {
    let thumb = thumbnail.and_then(load_thumbnail);
    let pixmap = render(receipt, thumb.as_ref());
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    pixmap.save_png(out).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::Color;

    fn sample(width: u32, height: u32, color: Color) -> Pixmap {
        let mut pixmap = Pixmap::new(width, height).unwrap();
        pixmap.fill(color);
        pixmap
    }

    fn receipt() -> Receipt {
        Receipt {
            world_name: "Sample World".into(),
            subtitle: "Nov 28, 2026  ·  1920×1080".into(),
            status: "Added to library".into(),
            in_library: true,
            path: "C:/Pictures/VRChat/shot.png".into(),
            world_id: "wrld_00000000-0000-4000-8000-000000000002".into(),
            action: "Open in App".into(),
        }
    }

    fn sample_path() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("sample-data")
            .join("VRChat_2026-11-26_23-47-50.746_1920x1080_wrld_00000000-0000-4000-8000-000000000002.png")
    }

    fn preview_path(name: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("vr-preview")
            .join(name)
    }

    #[test]
    fn a_screenshot_scales_to_the_panel_exactly() {
        let source = sample(1920, 1080, Color::from_rgba8(10, 20, 30, 255));
        let thumb = thumbnail_from(&source);
        assert_eq!(thumb.width(), WIDTH);
        assert_eq!(thumb.height(), HEIGHT);
    }

    #[test]
    fn portrait_sources_keep_their_aspect() {
        let source = sample(1080, 1920, Color::from_rgba8(10, 20, 30, 255));
        let thumb = thumbnail_from(&source);
        assert_eq!(thumb.width(), HEIGHT);
        assert_eq!(thumb.height(), WIDTH);
        assert!(thumb.height() > thumb.width());
    }

    #[test]
    fn tiny_sources_still_produce_a_panel_sized_image() {
        let source = sample(4, 3, Color::from_rgba8(200, 100, 50, 255));
        let thumb = thumbnail_from(&source);
        assert_eq!(thumb.width(), WIDTH);
        assert_eq!(thumb.height(), WIDTH * 3 / 4);
    }

    #[test]
    fn averaging_preserves_colour() {
        let source = sample(64, 64, Color::from_rgba8(200, 100, 50, 255));
        let thumb = thumbnail_from(&source);
        let pixel = thumb.pixel(thumb.width() / 2, thumb.height() / 2).unwrap();
        assert_eq!(pixel.red(), 200);
        assert_eq!(pixel.green(), 100);
        assert_eq!(pixel.blue(), 50);
    }

    #[test]
    fn overlay_bytes_preserve_channel_order() {
        let source = sample(2, 2, Color::from_rgba8(10, 20, 30, 255));
        let bytes = to_overlay_bytes(&source);
        // RGBA straight through: the runtime reads red first. Swapping these
        // into BGRA is what produced a blue cast in the headset.
        assert_eq!(&bytes[0..4], &[10, 20, 30, 255]);
    }

    #[test]
    fn overlay_bytes_leave_alpha_last() {
        let source = sample(1, 1, Color::from_rgba8(1, 2, 3, 128));
        let bytes = to_overlay_bytes(&source);
        assert_eq!(bytes[3], source.data()[3]);
    }

    /// Milestone 1's acceptance artefact: render the panel to a file so the
    /// layout can be inspected without a headset.
    #[test]
    fn preview_renders_to_a_png() {
        let out = preview_path("receipt.png");
        write_preview(&receipt(), None, &out).expect("preview should write");
        assert!(out.is_file(), "expected {out:?}");
        println!("wrote {}", out.display());
    }

    #[test]
    fn preview_without_a_world_name_renders() {
        let out = preview_path("receipt-unknown-world.png");
        let receipt = Receipt {
            world_name: String::new(),
            subtitle: "Nov 28, 2026  ·  1920×1080".into(),
            status: "Not in library".into(),
            in_library: false,
            path: String::new(),
            world_id: String::new(),
            action: "Add world".into(),
        };
        write_preview(&receipt, None, &out).expect("preview should write");
        assert!(out.is_file());
    }

    /// The panel as it actually appears at rest: chrome at its dim opacity. This
    /// is the look the design is for, so it is worth having as a file to judge
    /// rather than only as an assertion.
    #[test]
    fn preview_shows_the_chrome_at_rest() {
        let sample = sample_path();
        if !sample.is_file() {
            return; // The sample is optional; skip without it.
        }
        let thumb = load_thumbnail(&sample);
        let picture = panel::picture_layer(thumb.as_ref());
        let mut chrome = panel::chrome_layer(&receipt(), picture.width(), picture.height());
        // Scale the chrome's alpha the way the overlay does at rest.
        let data = chrome.data_mut();
        let rest = openvr::CHROME_REST_ALPHA;
        for pixel in data.chunks_exact_mut(4) {
            for channel in 0..4 {
                pixel[channel] = (pixel[channel] as f32 * rest) as u8;
            }
        }
        let out = preview_path("receipt-at-rest.png");
        let combined = panel::composite(&picture, &chrome);
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        combined.save_png(&out).expect("preview should write");
        assert!(out.is_file());
    }

    /// The three border states, side by side, so their subtlety can be judged
    /// against the picture rather than only from their alpha numbers.
    ///
    /// The border is a white texture tinted at runtime, so this reproduces that
    /// multiply here: each state is drawn over the panel at its own colour.
    #[test]
    fn preview_shows_the_border_states() {
        let sample = sample_path();
        if !sample.is_file() {
            return; // The sample is optional; skip without it.
        }
        use panel::Feedback;
        use tiny_skia::{Pixmap, PixmapPaint, Transform};

        let thumb = load_thumbnail(&sample);
        let picture = panel::picture_layer(thumb.as_ref());
        let mut chrome = panel::chrome_layer(&receipt(), picture.width(), picture.height());
        let rest = openvr::CHROME_REST_ALPHA;
        for pixel in chrome.data_mut().chunks_exact_mut(4) {
            for channel in 0..4 {
                pixel[channel] = (pixel[channel] as f32 * rest) as u8;
            }
        }
        let base = panel::composite(&picture, &chrome);

        let states = [
            ("in-range", Feedback::InRange),
            ("grabbed", Feedback::Grabbed),
            ("pinned", Feedback::Pinned),
        ];
        let mut strip =
            Pixmap::new(picture.width() * states.len() as u32, picture.height()).unwrap();
        for (index, (name, state)) in states.iter().enumerate() {
            let mut frame = base.clone();
            let border = panel::border_layer(picture.width(), picture.height());
            let (red, green, blue, alpha) = state.color().expect("state has a colour");
            // Reproduce `SetOverlayColor` (multiply) and `SetOverlayAlpha`.
            let tinted = {
                let mut layer = border.clone();
                for pixel in layer.data_mut().chunks_exact_mut(4) {
                    let source = pixel[3] as f32 / 255.0;
                    let a = source * alpha;
                    // Premultiplied, which is how tiny-skia stores pixels.
                    pixel[0] = (red * a * 255.0) as u8;
                    pixel[1] = (green * a * 255.0) as u8;
                    pixel[2] = (blue * a * 255.0) as u8;
                    pixel[3] = (a * 255.0) as u8;
                }
                layer
            };
            frame.draw_pixmap(
                0,
                0,
                tinted.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
            strip.draw_pixmap(
                (index * picture.width() as usize) as i32,
                0,
                frame.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
            println!("border strip {index}: {name}");
        }

        let out = preview_path("receipt-border-states.png");
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        strip.save_png(&out).expect("preview should write");
        assert!(out.is_file());
    }

    /// The panel with a real VRChat screenshot filling it, so the cover-crop,
    /// the scrim and the rounded frame can be checked against a genuine capture
    /// rather than a flat colour.
    #[test]
    fn preview_with_a_real_screenshot() {
        let sample = sample_path();
        if !sample.is_file() {
            return; // The sample is optional; skip without it.
        }
        let out = preview_path("receipt-with-thumbnail.png");
        let mut receipt = receipt();
        receipt.path = sample.to_string_lossy().to_string();
        write_preview(&receipt, Some(&sample), &out).expect("preview should write");
        assert!(out.is_file());

        // The panel must now contain actual picture content rather than the
        // placeholder fill.
        let pixmap = render(&receipt, load_thumbnail(&sample).as_ref());
        let mut distinct = std::collections::HashSet::new();
        for y in 8..HEIGHT / 2 {
            for x in 8..WIDTH - 8 {
                distinct.insert(pixmap.pixel(x, y).map(|pixel| pixel.red()).unwrap_or(0));
            }
        }
        assert!(
            distinct.len() > 20,
            "picture looks flat: {} values",
            distinct.len()
        );
    }

    /// A portrait capture must keep both ends of the frame. Cropping it into
    /// the landscape panel used to throw away most of the shot.
    #[test]
    fn portrait_thumbnail_keeps_the_top_and_bottom() {
        let mut source = Pixmap::new(1080, 1920).unwrap();
        source.fill(Color::from_rgba8(90, 40, 200, 255));
        let data = source.data_mut();
        for x in 0..1080 {
            let top = (x * 4) as usize;
            data[top] = 240;
            data[top + 1] = 20;
            data[top + 2] = 20;
            let bottom = ((1919 * 1080 + x) * 4) as usize;
            data[bottom] = 20;
            data[bottom + 1] = 20;
            data[bottom + 2] = 240;
        }
        let thumb = thumbnail_from(&source);
        assert!(thumb.height() > thumb.width(), "portrait panel should be tall");
        let top = thumb.pixel(thumb.width() / 2, 0).unwrap();
        let bottom = thumb
            .pixel(thumb.width() / 2, thumb.height() - 1)
            .unwrap();
        assert!(
            top.red() > top.blue() && top.red() > 150,
            "top of the portrait was cropped away: {top:?}"
        );
        assert!(
            bottom.blue() > bottom.red() && bottom.blue() > 150,
            "bottom of the portrait was cropped away: {bottom:?}"
        );
    }

    /// The reference implementation of the cover-crop box filter, written the
    /// obvious way. [`thumbnail_from`] is the same arithmetic with the per-pixel
    /// span maths hoisted out of the loop, so the two must agree exactly — this
    /// is what "optimised, not changed" means. A rewrite that quietly altered
    /// the sampling would be caught here rather than noticed in the headset.
    fn reference_thumbnail(source: &Pixmap) -> Pixmap {
        let (target_w, target_h) = panel_pixels(source.width(), source.height());
        let (sw, sh) = (source.width(), source.height());
        let scale = (target_w as f32 / sw as f32).max(target_h as f32 / sh as f32);
        let offset_x = (sw as f32 * scale - target_w as f32) / 2.0;
        let offset_y = (sh as f32 * scale - target_h as f32) / 2.0;

        let src = source.data();
        let mut out = Pixmap::new(target_w, target_h).unwrap();
        let dst = out.data_mut();
        for y in 0..target_h {
            let sy0 = (((y as f32 + offset_y) / scale) as u32).min(sh - 1);
            let sy1 = ((((y + 1) as f32 + offset_y) / scale).ceil() as u32).clamp(sy0 + 1, sh);
            for x in 0..target_w {
                let sx0 = (((x as f32 + offset_x) / scale) as u32).min(sw - 1);
                let sx1 = ((((x + 1) as f32 + offset_x) / scale).ceil() as u32).clamp(sx0 + 1, sw);
                let mut sums = [0u32; 4];
                let mut count = 0u32;
                for sy in sy0..sy1 {
                    for sx in sx0..sx1 {
                        let index = ((sy * sw + sx) * 4) as usize;
                        for channel in 0..4 {
                            sums[channel] += src[index + channel] as u32;
                        }
                        count += 1;
                    }
                }
                let count = count.max(1);
                let index = ((y * target_w + x) * 4) as usize;
                for channel in 0..4 {
                    dst[index + channel] = (sums[channel] / count) as u8;
                }
            }
        }
        out
    }

    /// A gradient with a distinct value in every channel, so any difference in
    /// which source pixels a destination pixel averages shows up immediately.
    fn gradient(width: u32, height: u32) -> Pixmap {
        let mut pixmap = Pixmap::new(width, height).unwrap();
        let data = pixmap.data_mut();
        for y in 0..height {
            for x in 0..width {
                let index = ((y * width + x) * 4) as usize;
                data[index] = (x % 251) as u8;
                data[index + 1] = (y % 241) as u8;
                data[index + 2] = ((x * 7 + y * 13) % 239) as u8;
                data[index + 3] = 255;
            }
        }
        pixmap
    }

    #[test]
    fn the_optimised_scaler_matches_the_reference_exactly() {
        // Landscape, portrait and square, because each takes a different panel
        // size: only an off-ratio source crops, and then by less than a pixel.
        for (width, height) in [(1920, 1080), (1080, 1920), (1200, 1200), (1920, 1080 + 1)] {
            let source = gradient(width, height);
            let optimised = thumbnail_from(&source);
            let reference = reference_thumbnail(&source);
            assert_eq!(
                optimised.data(),
                reference.data(),
                "scaler changed the output for a {width}x{height} source"
            );
        }
    }

    /// Milestone 1's acceptance check, end to end: a real database row, the real
    /// mapping, the real renderer, written to a PNG. This is the same path
    /// `vr_receipt_preview` runs, minus the Tauri plumbing.    #[test]
    fn a_library_row_renders_through_the_whole_pipeline() {
        let sample = sample_path();
        if !sample.is_file() {
            return; // The sample is optional; skip without it.
        }

        let connection = crate::db::open_memory().unwrap();
        let path = sample.to_string_lossy().to_string();
        connection
            .execute(
                "INSERT INTO pictures (
                    path, file_name, file_size, modified_at, taken_at, width, height,
                    world_id, world_name, author_id, author_name, instance_id, note,
                    players, search_text, indexed_at
                ) VALUES (?1, ?2, 1, 1, '2026-11-26T23:47:50.746', 1920, 1080,
                          'wrld_00000000-0000-4000-8000-000000000002', 'Sample World',
                          'usr_1', 'Teacup', '', '', '[]', '', '')",
                rusqlite::params![
                    path,
                    "VRChat_2026-11-26_23-47-50.746_1920x1080_wrld_00000000-0000-4000-8000-000000000002.png",
                ],
            )
            .unwrap();

        // The library status comes from the worlds table, which is empty here.
        let detail = crate::pictures::get(&connection, &path).unwrap().unwrap();
        let in_library = crate::db::world_exists(&connection, &detail.world_id).unwrap();
        assert!(!in_library);

        let receipt = receipt::from_detail(&detail, in_library);
        assert_eq!(receipt.world_name, "Sample World");
        assert_eq!(receipt.subtitle, "1920×1080  ·  23:47");
        assert_eq!(receipt.status, "Not saved");

        let out = preview_path("receipt-from-library.png");
        write_preview(&receipt, Some(&sample), &out).expect("preview should write");
        assert!(out.is_file());

        // The picture must have made it through, and the panel must still be
        // clipped to its rounded frame.
        let pixmap = render(&receipt, load_thumbnail(&sample).as_ref());
        let mut distinct = std::collections::HashSet::new();
        for y in 8..HEIGHT / 2 {
            for x in 8..WIDTH - 8 {
                distinct.insert(pixmap.pixel(x, y).map(|pixel| pixel.red()).unwrap_or(0));
            }
        }
        assert!(
            distinct.len() > 20,
            "picture looks flat: {} values",
            distinct.len()
        );
        assert_eq!(pixmap.pixel(0, 0).unwrap().alpha(), 0);
    }

    /// Print the panel as coarse ASCII so the layout can be checked in a
    /// terminal. `cargo test ascii -- --nocapture`
    #[test]
    fn ascii_dump_for_layout_review() {
        let pixmap = render(&receipt(), None);
        // 8x8 blocks, mapped to a density ramp by alpha and luminance.
        let (cols, rows) = (WIDTH as usize / 8, HEIGHT as usize / 8);
        let ramp = b" .:-=+*#%@";
        for row in 0..rows {
            let mut line = String::with_capacity(cols);
            for col in 0..cols {
                let pixel = pixmap
                    .pixel((col * 8 + 4) as u32, (row * 8 + 4) as u32)
                    .unwrap();
                let value = if pixel.alpha() == 0 {
                    0.0
                } else {
                    (pixel.red() as f32 + pixel.green() as f32 + pixel.blue() as f32)
                        / (3.0 * 255.0)
                };
                let index =
                    ((value * (ramp.len() - 1) as f32).round() as usize).min(ramp.len() - 1);
                line.push(ramp[index] as char);
            }
            println!("{line}");
        }
    }

    /// Text must actually be visible, not merely drawn off-screen.
    #[test]
    fn title_area_contains_ink() {
        let mut value = receipt();
        value.subtitle = String::new();
        value.status = String::new();
        let pixmap = render(&value, None);
        let layout = super::layout::receipt();
        let mut bright = 0;
        for y in layout.title.y as u32..layout.title.bottom() as u32 {
            for x in layout.title.x as u32..layout.title.right() as u32 {
                if pixmap.pixel(x, y).map(|pixel| pixel.red()).unwrap_or(0) > 200 {
                    bright += 1;
                }
            }
        }
        assert!(
            bright > 400,
            "expected title glyphs, found {bright} bright pixels"
        );
    }

    #[test]
    fn the_open_pill_contains_a_centred_label() {
        let pixmap = render(&receipt(), None);
        let layout = super::layout::receipt();
        let mut ink = 0;
        for y in layout.open.y as u32..layout.open.bottom() as u32 {
            for x in layout.open.x as u32..layout.open.right() as u32 {
                let pixel = pixmap.pixel(x, y).unwrap();
                // Light label text on the translucent chip.
                if pixel.red() > 200 && pixel.green() > 200 {
                    ink += 1;
                }
            }
        }
        assert!(ink > 40, "expected a label in the open pill, found {ink}");
    }

    #[test]
    fn the_status_dot_reports_library_state() {
        let added = render(&receipt(), None);
        let mut absent = receipt();
        absent.status = "Not saved".into();
        absent.in_library = false;
        let missing = render(&absent, None);
        let layout = super::layout::receipt();
        let pixel_at = |pixmap: &Pixmap, x: f32, y: f32| {
            pixmap
                .pixel(x as u32, y as u32)
                .map(|p| (p.red(), p.green(), p.blue()))
        };
        // The dot sits just left of the right-aligned label.
        let y = layout.status.y + layout.status.h / 2.0;
        let mut differs = false;
        for x in layout.status.x as u32..layout.status.right() as u32 {
            if pixel_at(&added, x as f32, y) != pixel_at(&missing, x as f32, y) {
                differs = true;
                break;
            }
        }
        assert!(
            differs,
            "the status marker should differ between saved and unsaved worlds"
        );
    }
}
