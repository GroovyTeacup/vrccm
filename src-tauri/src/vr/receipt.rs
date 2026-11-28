//! Turns library data into a [`Receipt`].
//!
//! Kept separate from `panel.rs` so the renderer stays a pure pixel function and
//! this module owns the only thing that knows what the panel *means*: which
//! column is the world name, how a timestamp is written, and when a shot counts
//! as saved. Both halves are testable without a headset, and the OpenVR thread
//! in milestone 2 will only ever hand this module a path.

use crate::pictures::PictureDetail;

use super::Receipt;

/// The caption's headline.
///
/// VRChat only started writing world metadata into screenshots recently, and a
/// shot from a world this app has never seen has an empty `world_name`. Falling
/// back to the file name keeps the panel honest about what it does not know
/// rather than inventing a title — and the file name is the one thing a
/// screenshot always has.
pub fn title(detail: &PictureDetail) -> String {
    let name = detail.world_name.trim();
    if !name.is_empty() {
        return name.to_string();
    }
    // Drop the extension: the rest is already long enough to be ellipsised by
    // the renderer, and ".png" tells the viewer nothing.
    detail
        .file_name
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(&detail.file_name)
        .to_string()
}

/// Resolution and time of day, e.g. `1920×1080 · 23:47`.
///
/// The date is deliberately omitted: this panel appears moments after the shot
/// was taken, so the date is the current date. The time is what tells two
/// captures apart.
pub fn subtitle(detail: &PictureDetail) -> String {
    let mut parts: Vec<String> = Vec::new();

    if let (Some(width), Some(height)) = (detail.width, detail.height) {
        parts.push(format!("{width}×{height}"));
    }

    if let Some(time) = detail.taken_at.as_deref().and_then(clock) {
        parts.push(time);
    }

    parts.join("  ·  ")
}

/// `2026-11-26T23:47:50.746` -> `23:47`.
///
/// Returns `None` for anything that is not a timestamp this app wrote, so a
/// malformed value degrades to omitting the time rather than printing junk.
fn clock(taken_at: &str) -> Option<String> {
    let (_, time) = taken_at.split_once('T')?;
    let (hour, rest) = time.split_once(':')?;
    let (minute, _) = rest.split_once(':')?;
    if hour.len() != 2 || minute.len() != 2 {
        return None;
    }
    if !hour.bytes().all(|byte| byte.is_ascii_digit()) || !minute.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(format!("{hour}:{minute}"))
}

/// The status wording. Short because it sits next to a dot in a small chip.
pub fn status(in_library: bool) -> &'static str {
    if in_library {
        "In library"
    } else {
        "Not saved"
    }
}

/// Assemble the receipt. `in_library` is passed in rather than looked up so this
/// stays a pure function; the caller owns the database.
pub fn from_detail(detail: &PictureDetail, in_library: bool) -> Receipt {
    Receipt {
        world_name: title(detail),
        subtitle: subtitle(detail),
        status: status(in_library).to_string(),
        in_library,
        path: detail.path.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detail() -> PictureDetail {
        PictureDetail {
            path: "C:/Pictures/VRChat/2026-11/VRChat_2026-11-26_23-47-50.746_1920x1080.png".into(),
            file_name: "VRChat_2026-11-26_23-47-50.746_1920x1080.png".into(),
            file_size: 2_707_575,
            taken_at: Some("2026-11-26T23:47:50.746".into()),
            width: Some(1920),
            height: Some(1080),
            world_id: "wrld_00000000-0000-4000-8000-000000000002".into(),
            world_name: "Sample World".into(),
            author_id: "usr_1".into(),
            author_name: "Teacup".into(),
            instance_id: "12345~region(us)".into(),
            note: String::new(),
            players: Vec::new(),
        }
    }

    #[test]
    fn the_world_name_is_the_title() {
        assert_eq!(title(&detail()), "Sample World");
    }

    #[test]
    fn a_missing_world_name_falls_back_to_the_file_stem() {
        let mut value = detail();
        value.world_name = String::new();
        assert_eq!(
            title(&value),
            "VRChat_2026-11-26_23-47-50.746_1920x1080"
        );
    }

    #[test]
    fn a_whitespace_world_name_is_treated_as_missing() {
        let mut value = detail();
        value.world_name = "   ".into();
        assert!(title(&value).starts_with("VRChat_"));
    }

    #[test]
    fn the_subtitle_is_resolution_then_clock() {
        assert_eq!(subtitle(&detail()), "1920×1080  ·  23:47");
    }

    #[test]
    fn a_missing_resolution_leaves_only_the_clock() {
        let mut value = detail();
        value.width = None;
        value.height = None;
        assert_eq!(subtitle(&value), "23:47");
    }

    #[test]
    fn a_missing_time_leaves_only_the_resolution() {
        let mut value = detail();
        value.taken_at = None;
        assert_eq!(subtitle(&value), "1920×1080");
    }

    #[test]
    fn a_malformed_time_is_omitted_rather_than_printed() {
        for bad in ["", "2026-11-26", "2026-11-26T", "garbage", "2026-11-26Txx:yy:zz"] {
            let mut value = detail();
            value.taken_at = Some(bad.to_string());
            assert_eq!(subtitle(&value), "1920×1080", "for {bad:?}");
        }
    }

    #[test]
    fn an_empty_detail_produces_an_empty_subtitle() {
        let mut value = detail();
        value.width = None;
        value.height = None;
        value.taken_at = None;
        assert!(subtitle(&value).is_empty());
    }

    #[test]
    fn status_reflects_the_library() {
        assert_eq!(status(true), "In library");
        assert_eq!(status(false), "Not saved");
    }

    #[test]
    fn the_receipt_carries_the_path_and_state() {
        let receipt = from_detail(&detail(), true);
        assert_eq!(receipt.path, detail().path);
        assert!(receipt.in_library);
        assert_eq!(receipt.status, "In library");
        assert_eq!(receipt.world_name, "Sample World");
    }
}
