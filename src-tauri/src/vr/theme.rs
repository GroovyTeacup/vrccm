//! Colours and metrics for the VR panel.
//!
//! Values mirror the `:root` tokens in `src/styles.css` so a panel in the
//! headset reads as the same product as the desktop window. Sizes are a little
//! larger than their desktop counterparts because the panel is read at ~1 m,
//! but only a little: the picture is the subject, and the caption is a footnote
//! to it.
//!
//! [`WIDTH`] is the panel's long edge. A 16:9 screenshot is [`WIDTH`]×[`HEIGHT`];
//! any other aspect, including a portrait capture, keeps this long edge and
//! takes its short edge from the photo so the frame is shown whole.

use tiny_skia::Color;

pub const WIDTH: u32 = 1024;
pub const HEIGHT: u32 = 576;

/// Panel corner radius in pixels. Kept tight so the frame does not eat into the
/// picture's corners.
pub const RADIUS: f32 = 10.0;

/// Caption inset from the panel edges.
pub const PAD: f32 = 18.0;

/// Caption type. Deliberately small: the user is standing in the world whose
/// name is printed here, so the text is a footnote to the picture, not a
/// heading. The whole caption occupies the bottom ~10% of the panel.
pub const TITLE_PX: f32 = 20.0;
pub const SUB_PX: f32 = 14.0;
pub const PILL_PX: f32 = 14.0;
pub const PILL_H: f32 = 28.0;

/// Close affordance, top-right. Small, but still above the ~15 px a laser needs.
pub const CLOSE_SIZE: f32 = 36.0;
pub const CLOSE_INSET: f32 = 12.0;

/// `--text`
pub fn text() -> Color {
    Color::from_rgba8(0xe7, 0xed, 0xf4, 0xff)
}

/// `--muted`
pub fn muted() -> Color {
    Color::from_rgba8(0x93, 0xa1, 0xb3, 0xff)
}

/// `--accent`. Used for the library-status dot and nothing else: the panel has
/// no filled buttons, so the accent never competes with the picture.
pub fn accent() -> Color {
    Color::from_rgba8(0x3e, 0xc6, 0xff, 0xff)
}

/// Placeholder behind a picture that has not been decoded yet.
pub fn placeholder() -> Color {
    Color::from_rgba8(0x14, 0x1a, 0x22, 0xff)
}
