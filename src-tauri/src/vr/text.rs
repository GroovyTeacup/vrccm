//! Glyph rasterisation into the panel's RGBA buffer.
//!
//! `tiny-skia` draws shapes but not text, so glyphs come from `fontdue` and are
//! composited here. Text is rendered with its own coverage blend rather than as
//! a mask because a mask would need one allocation per string and the panel
//! redraws only a handful of times per lifetime.

use std::sync::OnceLock;

use fontdue::{Font, FontSettings};
use tiny_skia::{Color, Pixmap};

/// The regular and bold faces used for the panel. Windows ships Segoe UI,
/// which is the same family the desktop UI asks for, so the overlay does not
/// look like a different application.
pub struct Fonts {
    pub regular: Font,
    pub bold: Font,
}

static FONTS: OnceLock<Option<Fonts>> = OnceLock::new();

fn load(path: &str) -> Option<Font> {
    let data = std::fs::read(path).ok()?;
    Font::from_bytes(data, FontSettings::default()).ok()
}

/// Load the fonts once. Returns `None` when no usable face is installed, in
/// which case the panel still draws its shapes and simply omits text rather
/// than failing: a wordless panel is a degraded overlay, a crashed app is not.
pub fn fonts() -> Option<&'static Fonts> {
    FONTS
        .get_or_init(|| {
            let windows = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_string());
            let regular_path = format!("{windows}\\Fonts\\segoeui.ttf");
            let bold_path = format!("{windows}\\Fonts\\segoeuib.ttf");

            let regular = load(&regular_path)?;
            // A missing bold face falls back to the regular one rather than
            // failing: the panel loses emphasis, not legibility.
            let bold = load(&bold_path).unwrap_or_else(|| regular.clone());
            Some(Fonts { regular, bold })
        })
        .as_ref()
}

/// Width of `text` in pixels at `px`, including kerning.
pub fn measure(font: &Font, text: &str, px: f32) -> f32 {
    let mut pen = 0.0;
    let mut previous: Option<char> = None;
    for ch in text.chars() {
        if let Some(left) = previous {
            pen += font.horizontal_kern(left, ch, px).unwrap_or(0.0);
        }
        pen += font.metrics(ch, px).advance_width;
        previous = Some(ch);
    }
    pen
}

/// Break `text` into lines no wider than `max_width`, on word boundaries.
///
/// Words longer than the limit are left intact and simply overflow, which is
/// the least surprising behaviour for a world name that happens to be one long
/// token. `max_lines` bounds the result so a pathological name cannot push the
/// buttons off the panel; the final line is ellipsised when it is cut.
pub fn wrap(font: &Font, text: &str, px: f32, max_width: f32, max_lines: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();

    for word in text.split_whitespace() {
        let candidate = if current.is_empty() {
            word.to_string()
        } else {
            format!("{current} {word}")
        };
        if measure(font, &candidate, px) <= max_width || current.is_empty() {
            current = candidate;
        } else {
            lines.push(std::mem::take(&mut current));
            current = word.to_string();
            if lines.len() == max_lines {
                break;
            }
        }
    }
    if !current.is_empty() && lines.len() < max_lines {
        lines.push(current);
    }

    if lines.len() == max_lines {
        // Only ellipsise when there is genuinely more text than was placed.
        let placed: usize = lines.iter().map(|line| line.chars().count()).sum();
        let words: usize = text.split_whitespace().map(|word| word.chars().count()).sum();
        if placed < words {
            if let Some(last) = lines.last_mut() {
                while !last.is_empty() && measure(font, &format!("{last}…"), px) > max_width {
                    last.pop();
                }
                last.push('…');
            }
        }
    }
    lines
}

/// Draw `text` with its baseline at `baseline`, returning the pen position
/// after the last glyph so callers can chain text horizontally.
pub fn draw(
    pixmap: &mut Pixmap,
    font: &Font,
    text: &str,
    x: f32,
    baseline: f32,
    px: f32,
    color: Color,
) -> f32 {
    let mut pen = x;
    let mut previous: Option<char> = None;
    for ch in text.chars() {
        if let Some(left) = previous {
            pen += font.horizontal_kern(left, ch, px).unwrap_or(0.0);
        }
        let (metrics, coverage) = font.rasterize(ch, px);
        if metrics.width > 0 && metrics.height > 0 {
            // `ymin` is the offset from the baseline to the bottom of the
            // glyph box, so the box's top is baseline - (ymin + height).
            let origin_x = pen.round() as i32 + metrics.xmin;
            let origin_y = baseline.round() as i32 - (metrics.ymin + metrics.height as i32);
            blend_coverage(pixmap, &coverage, metrics.width, metrics.height, origin_x, origin_y, color);
        }
        pen += metrics.advance_width;
        previous = Some(ch);
    }
    pen
}

/// Draw `text` centred horizontally within `width` starting at `x`.
pub fn draw_centered(
    pixmap: &mut Pixmap,
    font: &Font,
    text: &str,
    x: f32,
    width: f32,
    baseline: f32,
    px: f32,
    color: Color,
) {
    let width_of = measure(font, text, px);
    let start = x + (width - width_of) / 2.0;
    draw(pixmap, font, text, start, baseline, px, color);
}

/// Shorten `text` with an ellipsis so it fits `max_width` on a single line.
///
/// The caption is drawn over a photograph and must not run into the pills, so
/// it is clipped rather than wrapped: a two-line world name would change the
/// panel's height, and the panel's height is fixed by the picture.
pub fn fit(font: &Font, text: &str, px: f32, max_width: f32) -> String {
    if measure(font, text, px) <= max_width {
        return text.to_string();
    }
    let mut clipped: String = text.to_string();
    while !clipped.is_empty() && measure(font, &format!("{clipped}…"), px) > max_width {
        clipped.pop();
    }
    clipped.push('…');
    clipped
}

/// The baseline that vertically centres a line of `px` type inside `rect`.
///
/// `fontdue` reports `ymin` and `height` relative to the baseline, so the
/// visual centre of a line sits a little above the baseline; `0.35 * px` is the
/// usual approximation for the descent's share.
pub fn baseline_in(rect: super::layout::Rect, px: f32) -> f32 {
    rect.y + rect.h / 2.0 + px * 0.35
}

/// Draw `text` with a dark halo behind it.
///
/// The caption sits directly on a photograph with no scrim, so legibility has
/// to come from the type itself. `tiny-skia` has no text shadow or blur, so the
/// halo is approximated by drawing the glyphs twice on a small ring of offsets:
/// a tight ring for edge definition, a wider faint one for separation from busy
/// detail. Only the glyphs' own coverage boxes are touched, so this is cheap.
pub fn draw_shadowed(
    pixmap: &mut Pixmap,
    font: &Font,
    text: &str,
    x: f32,
    baseline: f32,
    px: f32,
    color: Color,
) {
    for (radius, alpha) in [(1.5_f32, 160_u8), (3.0, 80)] {
        let tint = Color::from_rgba8(0, 0, 0, alpha);
        for (dx, dy) in [
            (-radius, 0.0),
            (radius, 0.0),
            (0.0, -radius),
            (0.0, radius),
            (radius * 0.7, radius * 0.7),
            (-radius * 0.7, radius * 0.7),
            (radius * 0.7, -radius * 0.7),
            (-radius * 0.7, -radius * 0.7),
        ] {
            draw(pixmap, font, text, x + dx, baseline + dy, px, tint);
        }
    }
    draw(pixmap, font, text, x, baseline, px, color);
}

/// Composite a fontdue coverage bitmap onto a premultiplied RGBA buffer.
///
/// `tiny-skia` stores premultiplied pixels, so the source is multiplied by its
/// own alpha before being added, and the destination by `1 - alpha`.
fn blend_coverage(
    pixmap: &mut Pixmap,
    coverage: &[u8],
    width: usize,
    height: usize,
    origin_x: i32,
    origin_y: i32,
    color: Color,
) {
    let (panel_w, panel_h) = (pixmap.width() as i32, pixmap.height() as i32);
    let (red, green, blue, alpha) = (
        color.red() * 255.0,
        color.green() * 255.0,
        color.blue() * 255.0,
        color.alpha(),
    );
    let data = pixmap.data_mut();

    for row in 0..height {
        let y = origin_y + row as i32;
        if y < 0 || y >= panel_h {
            continue;
        }
        for col in 0..width {
            let x = origin_x + col as i32;
            if x < 0 || x >= panel_w {
                continue;
            }
            let a = coverage[row * width + col] as f32 / 255.0 * alpha;
            if a <= 0.0 {
                continue;
            }
            let inverse = 1.0 - a;
            let index = ((y * panel_w + x) * 4) as usize;
            let mut channel = |offset: usize, source: f32| {
                let value = source * a + data[index + offset] as f32 * inverse;
                data[index + offset] = value.clamp(0.0, 255.0).round() as u8;
            };
            channel(0, red);
            channel(1, green);
            channel(2, blue);
            let out_alpha = a + (data[index + 3] as f32 / 255.0) * inverse;
            data[index + 3] = (out_alpha * 255.0).clamp(0.0, 255.0).round() as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapping_respects_the_width() {
        let Some(fonts) = fonts() else {
            return; // No Segoe UI on this machine; nothing to assert.
        };
        let font = &fonts.regular;
        let text = "Sample World is a very long world name that must wrap";
        let lines = wrap(font, text, 32.0, 400.0, 2);
        assert!(lines.len() <= 2);
        for line in &lines {
            assert!(measure(font, line, 32.0) <= 400.0 || line.split_whitespace().count() == 1);
        }
    }

    #[test]
    fn short_text_is_not_ellipsised() {
        let Some(fonts) = fonts() else {
            return;
        };
        let lines = wrap(&fonts.regular, "VRChat Home", 32.0, 400.0, 2);
        assert_eq!(lines, vec!["VRChat Home".to_string()]);
    }

    #[test]
    fn overflow_is_ellipsised_within_the_limit() {
        let Some(fonts) = fonts() else {
            return;
        };
        let text = "a b c d e f g h i j k l m n o p q r s t u v w x y z";
        let lines = wrap(&fonts.regular, text, 40.0, 200.0, 2);
        assert_eq!(lines.len(), 2);
        assert!(lines.last().unwrap().ends_with('…'));
    }

    #[test]
    fn empty_text_produces_no_lines() {
        let Some(fonts) = fonts() else {
            return;
        };
        assert!(wrap(&fonts.regular, "   ", 32.0, 400.0, 2).is_empty());
    }

    #[test]
    fn drawing_marks_pixels_and_leaves_the_rest_transparent() {
        let Some(fonts) = fonts() else {
            return;
        };
        let mut pixmap = Pixmap::new(200, 60).unwrap();
        draw(
            &mut pixmap,
            &fonts.bold,
            "VRCCM",
            8.0,
            44.0,
            40.0,
            Color::from_rgba8(0xff, 0xff, 0xff, 0xff),
        );
        assert!(pixmap.data().chunks_exact(4).any(|pixel| pixel[3] > 0));
        // A pixel far from the text stays untouched.
        let corner = pixmap.pixel(199, 0).unwrap();
        assert_eq!(corner.alpha(), 0);
    }
}
