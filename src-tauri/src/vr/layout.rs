//! Geometry for the VR receipt panel, kept free of any rendering or OpenVR
//! dependency so it can be tested without a headset or a graphics context.
//!
//! Coordinates are pixels in the panel texture. OpenVR reports pointer
//! positions as UV in `0..1`, which `Rect::contains_uv` converts. When the
//! session carousel lands it will add its own `Layout`, and the hit-testing
//! pattern here carries over unchanged.

/// A pixel rectangle with its top-left corner at `(x, y)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    /// Test an OpenVR pointer position, which arrives as UV in `0..1` with the
    /// origin at the texture's top-left.
    pub fn contains_uv(&self, u: f32, v: f32, width: f32, height: f32) -> bool {
        self.contains(u * width, v * height)
    }
}

/// What clicking a region does. Actions are deliberately few: the panel's job
/// is to show the picture, so most of it is inert and only two small targets do
/// anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// The one action pill. What it *means* depends on the receipt: "Open in
    /// App" when the world is in the library, "Add world" when it is not. The
    /// geometry is the same either way, so the hit test stays state-free and
    /// the caller decides from `Receipt::in_library`.
    Primary,
    /// Close the panel.
    Dismiss,
}

/// Where each part of the receipt sits.
///
/// The image occupies the whole panel; the rest is a caption layered over its
/// lower band, held legible by a text halo rather than a scrim so the picture
/// is never dimmed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    /// Full-bleed picture area. Deliberately not a hit target: a stray laser
    /// click while you are looking at the shot should not launch a desktop app.
    pub image: Rect,
    pub title: Rect,
    pub sub: Rect,
    pub status: Rect,
    pub open: Rect,
    pub close: Rect,
    /// Texture size these rects were laid out in. Hit testing converts UV with
    /// these rather than a fixed 16:9, so a portrait panel still hits its
    /// own close button.
    pub width: f32,
    pub height: f32,
}

impl Layout {
    /// Resolve a pointer position to an action, or `None` for dead space.
    ///
    /// The close target is checked first because it sits above the image and a
    /// near miss must not fall through to anything else.
    pub fn hit(&self, u: f32, v: f32) -> Option<Action> {
        if self.close.contains_uv(u, v, self.width, self.height) {
            return Some(Action::Dismiss);
        }
        if self.open.contains_uv(u, v, self.width, self.height) {
            return Some(Action::Primary);
        }
        None
    }
}

/// The screenshot receipt: the picture, filling the panel, with a caption.
///
/// The picture is full-bleed and the caption is a single tight block in the
/// bottom-left corner, with the two controls bottom-right. Nothing else is on
/// screen: the panel exists to show the shot, and the caption is there only to
/// answer "which world, and is it saved".
pub fn receipt() -> Layout {
    receipt_sized(super::WIDTH, super::HEIGHT)
}

/// The same receipt laid out for a panel of `width` × `height` pixels.
///
/// Portrait and square shots use a panel that matches the photo, so the caption
/// and the close button have to be placed against that size rather than a
/// fixed 16:9 texture.
pub fn receipt_sized(width: u32, height: u32) -> Layout {
    use super::theme::{CLOSE_INSET, CLOSE_SIZE, PAD, PILL_H};

    let width = width.max(1) as f32;
    let height = height.max(1) as f32;

    let image = Rect::new(0.0, 0.0, width, height);

    // The caption block is bottom-aligned with the control row so the whole
    // thing reads as one strip along the panel's foot.
    let row_y = height - PAD - PILL_H;
    let row_bottom = row_y + PILL_H;
    let open_w = 132.0;
    let status_w = 136.0;

    let open = Rect::new(width - PAD - open_w, row_y, open_w, PILL_H);
    let status = Rect::new(open.x - 14.0 - status_w, row_y, status_w, PILL_H);

    // Name above the detail line, both ending before the status marker.
    let caption_w = (status.x - 18.0 - PAD).max(0.0);
    let sub = Rect::new(PAD, row_bottom - 18.0, caption_w, 18.0);
    let title = Rect::new(PAD, sub.y - 23.0, caption_w, 23.0);

    let close = Rect::new(
        width - CLOSE_INSET - CLOSE_SIZE,
        CLOSE_INSET,
        CLOSE_SIZE,
        CLOSE_SIZE,
    );

    Layout {
        image,
        title,
        sub,
        status,
        open,
        close,
        width,
        height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uv(rect: Rect, width: f32, height: f32) -> (f32, f32) {
        (
            (rect.x + rect.w / 2.0) / width,
            (rect.y + rect.h / 2.0) / height,
        )
    }

    #[test]
    fn every_control_is_inside_the_panel() {
        let layout = receipt();
        let (width, height) = (super::super::WIDTH as f32, super::super::HEIGHT as f32);
        for rect in [
            layout.image,
            layout.title,
            layout.sub,
            layout.status,
            layout.open,
            layout.close,
        ] {
            assert!(rect.x >= 0.0 && rect.y >= 0.0, "{rect:?} starts off-panel");
            assert!(rect.right() <= width, "{rect:?} overflows width");
            assert!(rect.bottom() <= height, "{rect:?} overflows height");
        }
    }

    #[test]
    fn a_portrait_panel_is_tall_and_still_clickable() {
        let layout = receipt_sized(576, 1024);
        assert_eq!(layout.image.w, 576.0);
        assert_eq!(layout.image.h, 1024.0);
        assert!(layout.title.y > layout.height * 0.8);
        let (u, v) = uv(layout.close, layout.width, layout.height);
        assert_eq!(layout.hit(u, v), Some(Action::Dismiss));
        let (u, v) = uv(layout.open, layout.width, layout.height);
        assert_eq!(layout.hit(u, v), Some(Action::Primary));
    }

    #[test]
    fn the_image_fills_the_whole_panel() {
        let layout = receipt();
        assert_eq!(layout.image.x, 0.0);
        assert_eq!(layout.image.y, 0.0);
        assert_eq!(layout.image.w, super::super::WIDTH as f32);
        assert_eq!(layout.image.h, super::super::HEIGHT as f32);
    }

    #[test]
    fn the_caption_stays_in_the_bottom_band() {
        let layout = receipt();
        let height = super::super::HEIGHT as f32;
        // The caption must not climb into the picture: everything sits in the
        // lowest fifth of the panel.
        let limit = height * 0.80;
        for rect in [layout.title, layout.sub, layout.status, layout.open] {
            assert!(
                rect.y >= limit,
                "{rect:?} reaches above {limit}, into the picture"
            );
        }
    }

    #[test]
    fn controls_do_not_overlap() {
        let layout = receipt();
        let controls = [
            layout.title,
            layout.sub,
            layout.status,
            layout.open,
            layout.close,
        ];
        for (index, first) in controls.iter().enumerate() {
            for second in &controls[index + 1..] {
                let overlaps = first.x < second.right()
                    && second.x < first.right()
                    && first.y < second.bottom()
                    && second.y < first.bottom();
                assert!(!overlaps, "{first:?} overlaps {second:?}");
            }
        }
    }

    #[test]
    fn clicks_resolve_to_actions() {
        let layout = receipt();
        let (width, height) = (super::super::WIDTH as f32, super::super::HEIGHT as f32);

        let (u, v) = uv(layout.open, width, height);
        assert_eq!(layout.hit(u, v), Some(Action::Primary));

        let (u, v) = uv(layout.close, width, height);
        assert_eq!(layout.hit(u, v), Some(Action::Dismiss));
    }

    #[test]
    fn the_picture_itself_is_inert() {
        let layout = receipt();
        let (width, height) = (super::super::WIDTH as f32, super::super::HEIGHT as f32);
        // Middle of the image, well away from the caption and the close button.
        assert_eq!(layout.hit(0.5, 0.35), None);
        let _ = (width, height);
    }

    #[test]
    fn dead_space_does_nothing() {
        let layout = receipt();
        assert_eq!(layout.hit(-0.1, 0.5), None);
        assert_eq!(layout.hit(0.5, 1.5), None);
    }

    #[test]
    fn close_wins_where_it_overlaps_the_image() {
        let layout = receipt();
        let (width, height) = (super::super::WIDTH as f32, super::super::HEIGHT as f32);
        // The close button's own corner is inside the image rect by definition.
        assert!(layout
            .image
            .contains(layout.close.x + 1.0, layout.close.y + 1.0));
        let (u, v) = uv(layout.close, width, height);
        assert_eq!(layout.hit(u, v), Some(Action::Dismiss));
    }

    #[test]
    fn uv_edges_are_half_open() {
        let rect = Rect::new(10.0, 20.0, 100.0, 50.0);
        assert!(rect.contains(10.0, 20.0));
        assert!(rect.contains(109.9, 69.9));
        assert!(!rect.contains(110.0, 45.0));
        assert!(!rect.contains(50.0, 70.0));
    }
}
