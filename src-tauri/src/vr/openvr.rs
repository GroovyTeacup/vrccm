//! Talks to SteamVR's OpenVR runtime.
//!
//! ## Why this loads a DLL instead of linking
//!
//! `openvr_api.dll` is loaded at runtime with `libloading`, and every interface
//! method is called through a function pointer taken from the runtime's own
//! `FnTable`. Two reasons:
//!
//! 1. No CMake or C++ toolchain in the build. `openvr_sys_bindings` compiles
//!    OpenVR from source, which would make `cargo build` depend on
//!    a Visual Studio install; this does not.
//! 2. A machine without SteamVR gets a clean "unavailable" instead of a link
//!    error. The runtime is loaded at run time, so whether SteamVR happens to be
//!    running — and whether a headset is attached when it starts — is a runtime
//!    question rather than a build one.
//!
//! ## The FnTable trap
//!
//! `VR_GetGenericInterface("FnTable:IVROverlay_027")` returns a pointer to
//! `VR_IVROverlay_FnTable`, which is a **plain struct of function pointers** —
//! not a C++ object. Two consequences, both of which bit during development:
//!
//! 1. There is no destructor slot and no virtual-base preamble, so index 0 is
//!    `FindOverlay`. Every constant below was extracted mechanically from
//!    `openvr_capi.h`; regenerate them from the header rather than reasoning
//!    about vtable layout.
//! 2. The entries are **free functions, not methods**. The table pointer is
//!    *not* a `this` argument. Passing it as one shifts every parameter by a
//!    register: `CreateOverlay` reports success while writing nothing, and
//!    `SetOverlayRaw` dereferences a null pixel buffer. Call each slot with only
//!    the method's declared parameters.
//!
//! The interface version must match the header the indices came from. The
//! indices below are `IVROverlay_027`; asking for `_028` returns a table with
//! methods inserted mid-struct, which silently shifts every later index.
//!
//! ## Threading
//!
//! OpenVR wants `VR_InitInternal` and `VR_ShutdownInternal` on the same thread,
//! and overlay calls must not race with shutdown. One dedicated thread owns the
//! session for its whole life and receives work over a channel. It never touches
//! SQLite or the filesystem: callers render the panel and send finished pixels,
//! so a slow disk cannot stall the overlay.

use std::ffi::{c_char, c_void};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tiny_skia::Pixmap;

use super::affine::{
    aim_direction, distance, intersect_panel, inverse, multiply, origin_of, translation, Matrix34,
    PanelBounds, RayHit, IDENTITY,
};
use super::layout::{self, Action, Layout};
use super::panel::Feedback;
use super::{load_thumbnail, to_overlay_bytes, Receipt};

/// `HmdMatrix34_t`: 3x4 row-major affine transform, rotation then translation.
/// The grab maths lives in [`super::affine`], which tests it without a headset.
type HmdMatrix34 = Matrix34;

/// `EVRApplicationType::VRApplication_Background`.
///
/// Deliberately *not* `VRApplication_Overlay` (2). The application type decides
/// whether `VR_InitInternal` is allowed to boot SteamVR: with `Overlay` the
/// runtime happily launches `vrserver.exe` for us, which means merely starting
/// VRCCM would pull SteamVR up. `Background` is the type that means "attach if a
/// session already exists, never start one" — it reports
/// [`VR_INIT_ERROR_NO_SERVER_FOR_BACKGROUND_APP`] instead. Overlay creation works
/// the same either way; the type only describes what the process wants from the
/// runtime.
const VR_APPLICATION_BACKGROUND: i32 = 3;

/// `VRInitError_None`
const VR_INIT_ERROR_NONE: i32 = 0;
/// `VRInitError_Init_HmdNotFound`
const VR_INIT_ERROR_HMD_NOT_FOUND: i32 = 108;
/// `VRInitError_Init_NoServerForBackgroundApp`: SteamVR is not running.
///
/// Only a background application gets this instead of the runtime being started
/// underneath it, which is the whole reason this module initialises as one.
/// Verified against `openvr.h`: `SettingsInitFailed` is 118, this is 121.
const VR_INIT_ERROR_NO_SERVER_FOR_BACKGROUND_APP: i32 = 121;

/// `VR_IVROverlay_FnTable` indices, from `openvr_capi.h`.
mod overlay_index {
    pub const CREATE_OVERLAY: usize = 1;
    pub const DESTROY_OVERLAY: usize = 2;
    pub const SET_OVERLAY_COLOR: usize = 13;
    pub const SET_OVERLAY_ALPHA: usize = 15;
    pub const SET_OVERLAY_SORT_ORDER: usize = 19;
    pub const SET_OVERLAY_WIDTH_IN_METERS: usize = 21;
    /// `SetOverlayTransformAbsolute(handle, ETrackingUniverseOrigin, HmdMatrix34_t*)`.
    ///
    /// Verified against `openvr_capi.h` alongside every other index here: the
    /// members of `VR_IVROverlay_FnTable` are enumerated in header order, and
    /// this is the 32nd entry.
    pub const SET_OVERLAY_TRANSFORM_ABSOLUTE: usize = 32;
    pub const SET_OVERLAY_TRANSFORM_TRACKED_DEVICE_RELATIVE: usize = 34;
    pub const SHOW_OVERLAY: usize = 41;
    pub const HIDE_OVERLAY: usize = 42;
    pub const SET_OVERLAY_RAW: usize = 60;
}

/// `VR_IVRSystem_FnTable` indices, from `openvr_capi.h` (`IVRSystem_022`).
mod system_index {
    pub const GET_TRACKED_DEVICE_INDEX_FOR_CONTROLLER_ROLE: usize = 17;
    pub const GET_DEVICE_TO_ABSOLUTE_TRACKING_POSE: usize = 11;
    pub const GET_CONTROLLER_STATE: usize = 33;
}

/// `ETrackingUniverseOrigin::TrackingUniverseStanding`
const TRACKING_ORIGIN_STANDING: i32 = 1;
/// `k_unMaxTrackedDeviceCount`
const MAX_TRACKED_DEVICES: usize = 64;
/// `EVRButtonId::k_EButton_Grip` as a bit mask.
///
/// The enum value is the bit index, so the mask is `1 << 2`. This is the
/// button people expect to squeeze to hold something, and it is present on
/// every controller generation.
const GRIP_BUTTON_MASK: u64 = 1 << 2;
/// `EVRButtonId::k_EButton_SteamVR_Trigger` as a bit mask.
///
/// Clicking is on the trigger and carrying is on the grip, so the two gestures
/// stay distinct: squeezing to hold the panel can never also press a button.
/// The enum value is the bit index (33), not the mask.
const TRIGGER_BUTTON_MASK: u64 = 1 << 33;
/// How wide the panel's long edge is, in metres. A landscape panel is this
/// wide; a portrait one is this tall, and the other edge follows the photo.
/// The grab bounds are derived from both.
const PANEL_WIDTH_METERS: f32 = 0.5;

/// Width in metres for a texture of `width` × `height`, keeping the long edge
/// at [`PANEL_WIDTH_METERS`]. OpenVR takes a width and derives the height from
/// the texture, so a portrait texture has to be given a narrower width or the
/// panel becomes nearly a metre tall.
fn panel_width_meters(width: u32, height: u32) -> f32 {
    let width = width.max(1) as f32;
    let height = height.max(1) as f32;
    if width >= height {
        PANEL_WIDTH_METERS
    } else {
        PANEL_WIDTH_METERS * width / height
    }
}

/// How wide the pointer decorations are drawn, in metres.
///
/// Their textures are 64 px and the panel is 1024 px across at 0.5 m, so
/// matching that scale keeps the dot and the ring in proportion with the
/// controls they sit on.
const CURSOR_WIDTH_METERS: f32 = PANEL_WIDTH_METERS * 64.0 / super::WIDTH as f32;
const FOCUS_WIDTH_METERS: f32 = PANEL_WIDTH_METERS * 64.0 / super::WIDTH as f32;

/// How far in front of the panel's face the pointer layers sit, in metres.
///
/// The visible face is `+Z`, so these are positive. A few millimetres keeps the
/// layers from z-fighting with the picture without visibly detaching them.
const CURSOR_OFFSET_Z: f32 = 0.005;
const FOCUS_OFFSET_Z: f32 = 0.004;

/// The decoration layers' full opacity, before any fade scaling.
///
/// Kept as constants because the fade multiplies them rather than replacing
/// them: `SetOverlayAlpha` is absolute, so a fade that forgot these would make
/// the cursor permanently dimmer than designed.
const CURSOR_ALPHA: f32 = 0.95;
const FOCUS_ALPHA: f32 = 0.9;

/// Chrome opacity while the panel is being ignored.
///
/// The caption and controls are a footnote to the photograph, so at rest they sit
/// back and let it read. Low enough to recede, high enough that you can still
/// read the world name without hunting for it.
pub const CHROME_REST_ALPHA: f32 = 0.45;
/// Chrome opacity while the pointer is on the panel. Only the chrome brightens:
/// the picture never changes, which is the whole point of it being a separate
/// layer.
const CHROME_FOCUS_ALPHA: f32 = 1.0;

/// How long the chrome takes to move between those two opacities.
///
/// Without a ramp the caption snaps the instant the ray crosses the panel's
/// edge, which is a visible flick as you sweep past. This is short enough to feel
/// immediate and long enough to hide the step.
const CHROME_FADE_SECONDS: f32 = 0.12;

/// How long an auto-shown panel stays before it fades away, in seconds.
///
/// The receipt is meant to be glanced at and gone. Ten seconds is long enough to
/// read the world name and decide, short enough that it does not become part of
/// the scenery. Manually previewed panels are exempt: you asked for those.
const AUTO_HIDE_SECONDS: f32 = 10.0;

/// How long a fade takes, in seconds.
///
/// A hard cut on a panel this large reads as a glitch rather than an appearance.
/// 350 ms is slow enough to see and fast enough not to delay a glance.
const FADE_SECONDS: f32 = 0.35;

/// The auto-hide interval as a `Duration`.
fn auto_hide_span() -> std::time::Duration {
    std::time::Duration::from_secs_f32(AUTO_HIDE_SECONDS)
}

/// How far the pointer ray is rotated from the controller's raw `-Z`, in
/// radians.
///
/// SteamVR does not aim its own laser down the pose's `-Z`: it uses a render
/// model "tip" component, and the gap is worst on non-native controllers (a
/// Quest through Virtual Desktop). Aiming straight down `-Z` therefore puts the
/// dot noticeably above the hand. This value is tuned in the headset and is
/// still overridable at runtime with `VRCCM_AIM_TRIM_DEGREES`.
///
/// `-0.469` rad is about **-26.9°**: the first correction that felt close, plus
/// a further 20° of downward pitch dialled in from the headset.
const AIM_TRIM_RADIANS: f32 = -0.469;

/// The aim correction for this session, in radians.
///
/// Positive lifts the ray. Read once per session rather than per frame: the
/// variable is for tuning, not for changing behaviour mid-session.
fn aim_trim() -> f32 {
    match std::env::var("VRCCM_AIM_TRIM_DEGREES") {
        Ok(text) => match text.trim().parse::<f32>() {
            Ok(degrees) if degrees.is_finite() => {
                let radians = degrees.to_radians();
                log::info!("pointer aim trimmed by {degrees}° from the controller's -Z");
                radians
            }
            _ => {
                log::warn!("VRCCM_AIM_TRIM_DEGREES={text:?} is not a number; using the default");
                AIM_TRIM_RADIANS
            }
        },
        Err(_) => AIM_TRIM_RADIANS,
    }
}

/// Landscape panel height in metres. Portrait panels compute their own.
const PANEL_HEIGHT_METERS: f32 = PANEL_WIDTH_METERS * super::HEIGHT as f32 / super::WIDTH as f32;

/// `TrackedDevicePose_t`, as far as the grab needs it.
///
/// `#[repr(C)]` because OpenVR writes directly into this memory; the field
/// order and the padding before `eTrackingResult` must match the header or the
/// pose values are read from the wrong offsets.
#[repr(C)]
#[derive(Clone, Copy)]
struct Pose {
    matrix: Matrix34,
    velocity: [f32; 3],
    angular_velocity: [f32; 3],
    tracking_result: i32,
    valid: bool,
    connected: bool,
}

impl Default for Pose {
    fn default() -> Self {
        Self {
            matrix: IDENTITY,
            velocity: [0.0; 3],
            angular_velocity: [0.0; 3],
            tracking_result: 0,
            valid: false,
            connected: false,
        }
    }
}

/// `VRControllerState_t`: 64 bytes, matching the header.
///
/// The layout is `u32` then `u64`, so the compiler inserts four bytes of
/// padding after the packet number — the same padding C does. No explicit
/// padding field is needed, and adding one makes the struct too large, which
/// OpenVR will happily write into.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ControllerState {
    packet_num: u32,
    buttons_pressed: u64,
    buttons_touched: u64,
    axes: [[f32; 2]; 5],
}

// These sizes are what OpenVR assumes when it writes through a pointer. A
// mismatch means memory corruption rather than a wrong value, so check it at
// compile time instead of discovering it in the headset.
const _: () = assert!(std::mem::size_of::<Pose>() == 80);
const _: () = assert!(std::mem::size_of::<ControllerState>() == 64);

/// `ETrackedControllerRole::LeftHand`
const CONTROLLER_ROLE_LEFT: i32 = 1;
/// `ETrackedControllerRole::RightHand`
const CONTROLLER_ROLE_RIGHT: i32 = 2;
/// The HMD is always tracked device 0.
const HMD_DEVICE_INDEX: u32 = 0;
/// `k_unTrackedDeviceIndexInvalid`
const TRACKED_DEVICE_INDEX_INVALID: u32 = u32::MAX;
/// `IVRSystem_022`, matching the header the indices came from.
const SYSTEM_INTERFACE: &str = "FnTable:IVRSystem_022";

/// How the overlay is doing. Reported to the UI so "the overlay isn't showing"
/// has a visible reason instead of being a mystery.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Status {
    /// No SteamVR runtime found on this machine.
    Unavailable { detail: String },
    /// No SteamVR session to attach to. VRCCM never starts one — the overlay
    /// waits here until SteamVR is running, whether that is at app start or
    /// later, so opening the app cannot launch SteamVR as a side effect.
    WaitingForSteamVR,
    /// The runtime is up but no headset is attached. Seen when SteamVR runs
    /// without an HMD, and when SteamVR restarts underneath a running app: an
    /// error that needs SteamVR restarted resets this back to "no session".
    WaitingForHeadset,
    /// The overlay exists and is being fed.
    Ready,
    /// Something went wrong after init.
    Failed { detail: String },
}

static STATUS: OnceLock<Mutex<Status>> = OnceLock::new();

fn status_slot() -> &'static Mutex<Status> {
    STATUS.get_or_init(|| Mutex::new(Status::WaitingForSteamVR))
}

pub fn status() -> Status {
    status_slot()
        .lock()
        .map(|status| status.clone())
        .unwrap_or(Status::WaitingForSteamVR)
}

fn set_status(next: Status) {
    // The status is also the log's record of the overlay's life: "waiting for
    // SteamVR" every couple of seconds would be noise, so only changes are
    // reported, and a headset appearing is an `info` rather than a `warn`.
    let changed = status_slot()
        .lock()
        .map(|slot| *slot != next)
        .unwrap_or(false);
    if !changed {
        return;
    }
    match &next {
        Status::Ready => log::info!("SteamVR overlay connected"),
        Status::WaitingForSteamVR => {
            log::debug!("no SteamVR session; waiting without starting one")
        }
        Status::WaitingForHeadset => log::debug!("no headset attached yet"),
        Status::Unavailable { detail } => log::warn!("overlay unavailable: {detail}"),
        Status::Failed { detail } => log::error!("overlay failed: {detail}"),
    }
    if let Ok(mut slot) = status_slot().lock() {
        *slot = next;
    }
}

/// What is currently on the overlay, and everything needed to redraw it.
///
/// The receipt and the unscaled pixmap are kept so the grab-state border can be
/// composited again in place. Re-rendering the whole panel from scratch would
/// mean re-decoding the screenshot, which is the expensive part.
#[derive(Clone)]
struct Shown {
    width: u32,
    height: u32,
    bytes: Vec<u8>,
    /// The chrome — caption, close button, controls — as its own texture.
    ///
    /// Kept apart from `bytes` so its opacity can be changed with one
    /// `SetOverlayAlpha` as the pointer comes and goes. Empty when there is no
    /// chrome to draw, which is also what tells the session to skip the layer.
    chrome: Vec<u8>,
    /// Whether this panel times out. Only auto-shown receipts do; a panel the
    /// user asked for from the desktop stays until it is closed.
    transient: bool,
}

/// Work for the VR thread.
enum Command {
    Show(Shown),
    /// Replace the panel's pixels without touching its size or placement.
    ///
    /// Used when the receipt's own content changes — the action pill flipping
    /// from "Add world" to "Open in App" — while it is already on screen.
    /// Routing that through `Show` would re-anchor it to the hand and make the
    /// panel jump, which is the same bug the feedback border used to cause.
    Update(Shown),
    Hide,
    Shutdown,
}

static COMMANDS: OnceLock<Mutex<Option<Sender<Command>>>> = OnceLock::new();

fn command_slot() -> &'static Mutex<Option<Sender<Command>>> {
    COMMANDS.get_or_init(|| Mutex::new(None))
}

/// The panel that is on screen right now, with what it takes to redraw it.
///
/// The app needs this to answer a click on the action pill: which world, which
/// picture, and whether the world is in the library. It is also what a republish
/// starts from, so the pixels can be re-rendered without another database read
/// or another PNG decode.
#[derive(Clone)]
pub struct Current {
    pub receipt: Receipt,
    /// The screenshot to composite, already a path rather than pixels.
    pub photo: Option<std::path::PathBuf>,
}
static CURRENT: OnceLock<Mutex<Option<Current>>> = OnceLock::new();

fn current_slot() -> &'static Mutex<Option<Current>> {
    CURRENT.get_or_init(|| Mutex::new(None))
}

/// What the panel is currently showing, if anything.
pub fn current() -> Option<Current> {
    current_slot()
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().map(Current::clone))
}

/// Record what was just published, so a click can be resolved later.
fn remember(receipt: &Receipt, photo: Option<&Path>) {
    if let Ok(mut slot) = current_slot().lock() {
        *slot = Some(Current {
            receipt: receipt.clone(),
            photo: photo.map(Path::to_path_buf),
        });
    }
}

/// Forget the panel, so a click arriving after it closed resolves to nothing.
pub fn forget() {
    if let Ok(mut slot) = current_slot().lock() {
        *slot = None;
    }
}

/// Start the VR thread. Idempotent: a second call is a no-op.
///
/// The thread starts immediately and waits for SteamVR, so the overlay is ready
/// the moment a session appears. It never starts SteamVR itself: it initialises
/// as a background application, which reports "no server" instead of launching
/// one. It costs nothing while idle — one retry tick every couple of seconds, no
/// polling loop, no webview.
pub fn spawn() {
    let mut slot = match command_slot().lock() {
        Ok(slot) => slot,
        Err(_) => return,
    };
    if slot.is_some() {
        return;
    }
    let (sender, receiver) = mpsc::channel();
    *slot = Some(sender);
    drop(slot);

    log::info!("starting the SteamVR overlay thread");
    let spawned = std::thread::Builder::new()
        .name("vrccm-overlay".into())
        .spawn(move || run(receiver));
    if let Err(error) = spawned {
        log::error!("could not start the overlay thread: {error}");
        set_status(Status::Unavailable {
            detail: "Could not start the overlay thread.".into(),
        });
    }
}

/// Ask the overlay to show a rendered panel.
///
/// `bytes` must be RGBA, which is what [`super::to_overlay_bytes`] produces.
/// `panel` is the pixmap they came from, kept so the thread can redraw the
/// grab-state border without a round trip. Returns `false` when the VR thread is
/// not running, which is not an error: the caller is a best-effort UI action.
pub fn show(width: u32, height: u32, bytes: Vec<u8>, chrome: Vec<u8>, transient: bool) -> bool {
    send(Command::Show(Shown {
        width,
        height,
        bytes,
        chrome,
        transient,
    }))
}

pub fn hide() -> bool {
    forget();
    send(Command::Hide)
}

/// Replace the pixels of a panel that is already showing.
///
/// Distinct from [`show`] because it must not re-anchor: the panel keeps its
/// size, its parent and its offset, so the user's view does not jump. Returns
/// `false` when the VR thread is not running.
pub fn update(width: u32, height: u32, bytes: Vec<u8>, chrome: Vec<u8>) -> bool {
    send(Command::Update(Shown {
        width,
        height,
        bytes,
        chrome,
        // Ignored by the `Update` arm: the panel's transient state is a property
        // of the panel, not of the pixels replacing it.
        transient: false,
    }))
}

/// Stop the VR thread and shut OpenVR down.
pub fn shutdown() {
    let _ = send(Command::Shutdown);
}

fn send(command: Command) -> bool {
    let Ok(slot) = command_slot().lock() else {
        return false;
    };
    match slot.as_ref() {
        Some(sender) => sender.send(command).is_ok(),
        None => false,
    }
}

/// Whether SteamVR's runtime was found on this machine.
///
/// Cheap enough to call per-request: it stats a couple of known paths. Used to
/// tell "the feature is compiled in but there is no SteamVR" apart from "the
/// feature is not compiled in".
pub fn runtime_available() -> bool {
    runtime_path().is_some()
}

/// Whether a panel would actually reach a headset right now.
///
/// The command channel accepting a panel only means the VR thread is alive, not
/// that anything is on screen: with no SteamVR session the panel is queued and
/// silently waits. Callers use this to tell "showing in your headset" from
/// "rendered, but nowhere to put it".
pub fn has_session() -> bool {
    status() == Status::Ready
}

/// Render a receipt and submit it to the overlay.
///
/// Rendering happens on the calling thread, not the VR thread, so a slow PNG
/// decode cannot delay a headset connection. The picture and the chrome are
/// rendered as two textures so the overlay can dim the caption on its own; see
/// [`super::panel::chrome_layer`]. Returns the rendered panel, or `None` when
/// there is no session to show it in.
///
/// The session check is deliberate rather than cosmetic: since the overlay never
/// starts SteamVR, "no session" is the normal state for a desktop-only user, and
/// reporting a panel as shown when it is only queued would hide the PNG that is
/// the only way to see it.
pub fn publish(receipt: &Receipt, photo: Option<&Path>, transient: bool) -> Option<Pixmap> {
    if !has_session() {
        log::debug!("no SteamVR session, so the receipt was not submitted");
        return None;
    }
    let thumb = photo.and_then(load_thumbnail);
    let picture = super::panel::picture_layer(thumb.as_ref());
    let chrome = super::panel::chrome_layer(receipt, picture.width(), picture.height());
    let (width, height) = (picture.width(), picture.height());
    let submitted = show(
        width,
        height,
        to_overlay_bytes(&picture),
        to_overlay_bytes(&chrome),
        transient,
    );
    if submitted {
        remember(receipt, photo);
        Some(super::panel::composite(&picture, &chrome))
    } else {
        None
    }
}

/// Re-render a receipt and replace the panel in place.
///
/// Same pipeline as [`publish`] — the render happens on the calling thread, not
/// the VR thread — but the result replaces the visible pixels rather than
/// re-anchoring the panel. Used when the receipt changes after the fact, such as
/// the action pill flipping once a world has been added.
pub fn republish(receipt: &Receipt, photo: Option<&Path>) -> Option<Pixmap> {
    let thumb = photo.and_then(load_thumbnail);
    let picture = super::panel::picture_layer(thumb.as_ref());
    let chrome = super::panel::chrome_layer(receipt, picture.width(), picture.height());
    let (width, height) = (picture.width(), picture.height());
    let submitted = update(
        width,
        height,
        to_overlay_bytes(&picture),
        to_overlay_bytes(&chrome),
    );
    if submitted {
        remember(receipt, photo);
        Some(super::panel::composite(&picture, &chrome))
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Runtime loading
// ---------------------------------------------------------------------------

type VrInitInternal = unsafe extern "C" fn(*mut i32, i32) -> *mut c_void;
type VrShutdownInternal = unsafe extern "C" fn();
type VrGetGenericInterface = unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void;

/// The loaded runtime. Kept alive for as long as its function pointers are used,
/// which is the whole session.
struct Runtime {
    /// Declared first so it outlives the function pointers taken from it: struct
    /// fields drop in declaration order.
    _library: libloading::Library,
    init: VrInitInternal,
    shutdown: VrShutdownInternal,
    generic: VrGetGenericInterface,
}

fn initialize_background(init: VrInitInternal, server_available: bool) -> Result<(), Status> {
    if !server_available {
        return Err(Status::WaitingForSteamVR);
    }
    let mut error = 0;
    // SAFETY: the loaded runtime owns this export for the duration of the call.
    let context = unsafe { init(&mut error, VR_APPLICATION_BACKGROUND) };
    if context.is_null() || error != VR_INIT_ERROR_NONE {
        return Err(match error {
            VR_INIT_ERROR_NO_SERVER_FOR_BACKGROUND_APP => Status::WaitingForSteamVR,
            VR_INIT_ERROR_HMD_NOT_FOUND => Status::WaitingForHeadset,
            _ => Status::Failed {
                detail: format!("VR_InitInternal failed with error {error}."),
            },
        });
    }
    Ok(())
}

#[cfg(windows)]
fn named_pipe_available(name: &[u16]) -> bool {
    extern "system" {
        fn WaitNamedPipeW(name: *const u16, timeout: u32) -> i32;
    }
    // SAFETY: callers supply a NUL-terminated UTF-16 pipe name. One millisecond
    // avoids the potentially long server-default wait when every instance is busy.
    if unsafe { WaitNamedPipeW(name.as_ptr(), 1) } != 0 {
        return true;
    }
    // Only a missing pipe proves absence. Busy/access errors must still allow init.
    std::io::Error::last_os_error().raw_os_error() != Some(2)
}

fn server_available() -> bool {
    #[cfg(windows)]
    {
        let name: Vec<u16> = r"\\.\pipe\SteamVR_Namespace"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        named_pipe_available(&name)
    }
    #[cfg(not(windows))]
    {
        true
    }
}

impl Runtime {
    fn load() -> Result<Self, Status> {
        let path = runtime_path().ok_or_else(|| Status::Unavailable {
            detail: "SteamVR is not installed, or openvr_api.dll could not be found.".into(),
        })?;

        // SAFETY: loading a library runs its initialisers. This is the official
        // SteamVR runtime, located from SteamVR's own registry file.
        let library =
            unsafe { libloading::Library::new(&path) }.map_err(|error| Status::Unavailable {
                detail: format!("Could not load {}: {error}", path.display()),
            })?;

        // SAFETY: these are the documented exports of openvr_api.dll. They are
        // copied into owned function pointers, and `_library` is kept alive in
        // this struct for as long as they can be called.
        unsafe {
            let init = *library
                .get::<VrInitInternal>(b"VR_InitInternal\0")
                .map_err(|error| Status::Unavailable {
                    detail: format!("openvr_api.dll is missing VR_InitInternal: {error}"),
                })?;
            let shutdown = *library
                .get::<VrShutdownInternal>(b"VR_ShutdownInternal\0")
                .map_err(|error| Status::Unavailable {
                    detail: format!("openvr_api.dll is missing VR_ShutdownInternal: {error}"),
                })?;
            let generic = *library
                .get::<VrGetGenericInterface>(b"VR_GetGenericInterface\0")
                .map_err(|error| Status::Unavailable {
                    detail: format!("openvr_api.dll is missing VR_GetGenericInterface: {error}"),
                })?;
            Ok(Self {
                _library: library,
                init,
                shutdown,
                generic,
            })
        }
    }

    /// Try to initialise OpenVR and create the overlay.
    ///
    /// Initialises as a background application, so the runtime attaches to an
    /// existing SteamVR session and never starts one. Returns
    /// `Status::WaitingForSteamVR` when nothing is running, and
    /// `Status::WaitingForHeadset` when SteamVR is up but was launched without a
    /// headset attached. Both are states a retry can clear. `&self` rather than
    /// `self` so a failed attempt does not unload the DLL: retries happen every
    /// couple of seconds, and reloading a library that is not going to change is
    /// wasted work.
    fn open(self: &Arc<Self>) -> Result<Session, Status> {
        initialize_background(self.init, server_available())?;

        let mut overlay_error: i32 = 0;
        // SAFETY: the interface name must match the header the indices were
        // derived from. Asking for a newer version risks a table with methods
        // inserted mid-struct, which silently shifts every later index.
        let overlay = unsafe {
            let name = cstr("FnTable:IVROverlay_027");
            (self.generic)(name.as_ptr() as *const c_char, &mut overlay_error)
        };
        if overlay.is_null() {
            // SAFETY: init succeeded, so shutdown must be called before returning.
            unsafe { (self.shutdown)() };
            return Err(Status::Failed {
                detail: format!("IVROverlay was unavailable (error {overlay_error})."),
            });
        }

        // The system table is only used to find a tracked controller. A failure
        // here is not fatal: the panel still shows, just anchored to the HMD.
        let mut system_error: i32 = 0;
        // SAFETY: `SYSTEM_INTERFACE` names the table the indices came from.
        let system = unsafe {
            let name = cstr(SYSTEM_INTERFACE);
            (self.generic)(name.as_ptr() as *const c_char, &mut system_error)
        };
        if system.is_null() {
            log::warn!("IVRSystem was unavailable (error {system_error}); anchoring to the HMD");
        }

        let key = cstr("vrccm.receipt");
        let label = cstr("VRCCM Receipt");
        let mut handle: u64 = 0;
        // SAFETY: `overlay` is a valid IVROverlay FnTable and slot 1 is
        // CreateOverlay(char*, char*, VROverlayHandle_t*).
        let created = unsafe {
            let create: unsafe extern "C" fn(*const c_char, *const c_char, *mut u64) -> i32 =
                slot(overlay, overlay_index::CREATE_OVERLAY);
            create(
                key.as_ptr() as *const c_char,
                label.as_ptr() as *const c_char,
                &mut handle,
            )
        };
        if created != 0 {
            // SAFETY: init succeeded and we own no overlay yet.
            unsafe { (self.shutdown)() };
            return Err(Status::Failed {
                detail: format!("CreateOverlay failed with error {created}."),
            });
        }
        // A zero handle with a zero error code means the arguments landed in the
        // wrong registers, which is how the old table-pointer bug showed itself.
        if handle == 0 {
            // SAFETY: init succeeded and we own no overlay yet.
            unsafe { (self.shutdown)() };
            return Err(Status::Failed {
                detail: "CreateOverlay returned no handle.".into(),
            });
        }

        // A second overlay carries the grab-state border. It exists so the
        // feedback can change without re-uploading the photo: replacing the
        // panel's texture made the whole picture flash on every state change.
        // Both overlays share the same transform, and the border sorts above.
        let border = create_overlay(overlay, "vrccm.receipt.border", "VRCCM Receipt Border")
            .unwrap_or_else(|| {
                log::warn!("could not create the feedback overlay; grabs will be silent");
                0
            });
        // The pointer dot and its hover ring. Neither is essential, so a
        // failure degrades to "clicking still works, you just cannot see where".
        let cursor = create_overlay(overlay, "vrccm.receipt.cursor", "VRCCM Receipt Cursor")
            .unwrap_or_else(|| {
                log::warn!("could not create the pointer overlay");
                0
            });
        let focus = create_overlay(overlay, "vrccm.receipt.focus", "VRCCM Receipt Focus")
            .unwrap_or_else(|| {
                log::warn!("could not create the hover overlay");
                0
            });
        // The caption and controls, so they can be dimmed while the panel is
        // ignored without touching the picture texture.
        let chrome = create_overlay(overlay, "vrccm.receipt.chrome", "VRCCM Receipt Chrome")
            .unwrap_or_else(|| {
                log::warn!("could not create the chrome overlay; the caption will stay bright");
                0
            });

        Ok(Session {
            runtime: Arc::clone(self),
            overlay,
            system,
            handle,
            border,
            cursor,
            focus,
            chrome,
            chrome_alpha: Ramp::new(CHROME_REST_ALPHA),
            cursor_shown: false,
            focus_shown: false,
            chrome_shown: false,
            pointer: None,
            aim_trim: aim_trim(),
            trigger_down: None,
            layout: layout::receipt(),
            tex_width: super::WIDTH,
            tex_height: super::HEIGHT,
            width_meters: PANEL_WIDTH_METERS,
            parent: None,
            offset: IDENTITY,
            home: None,
            home_offset: IDENTITY,
            grabbed_by: None,
            pinned: None,
            holder_trigger: TriggerEdge::default(),
            pin_held: None,
            lifecycle: Lifecycle::default(),
            feedback_alpha: 0.0,
            last_feedback: Feedback::None,
            lost: false,
        })
    }
}

/// Create an overlay from a key and a human-readable label.
///
/// Returns `None` when OpenVR refuses, or when it reports success but yields a
/// zero handle — the signature of the arguments landing in the wrong registers,
/// which is exactly how the old FnTable bug presented itself.
fn create_overlay(overlay: *mut c_void, key: &str, label: &str) -> Option<u64> {
    let key_bytes = cstr(key);
    let label_bytes = cstr(label);
    let mut handle: u64 = 0;
    // SAFETY: `overlay` is a live IVROverlay FnTable and slot 1 is
    // CreateOverlay(char*, char*, VROverlayHandle_t*).
    let created = unsafe {
        let create: unsafe extern "C" fn(*const c_char, *const c_char, *mut u64) -> i32 =
            slot(overlay, overlay_index::CREATE_OVERLAY);
        create(
            key_bytes.as_ptr() as *const c_char,
            label_bytes.as_ptr() as *const c_char,
            &mut handle,
        )
    };
    if created != 0 {
        log::warn!("CreateOverlay({key}) failed with error {created}");
        return None;
    }
    (handle != 0).then_some(handle)
}

/// Read function pointer `index` from the FnTable at `table`.
///
/// # Safety
///
/// `table` must be a valid `FnTable` pointer returned by `VR_GetGenericInterface`,
/// and `index` must be the documented slot for the signature being transmuted to.
///
/// The FnTable is a struct of *free* C functions: the table pointer is not a
/// `this` argument and must not be passed as one. Every signature below starts
/// with the method's real first parameter, never the table.
unsafe fn slot<F>(table: *mut c_void, index: usize) -> F {
    let fields = table as *const *const c_void;
    let address = *fields.add(index);
    std::mem::transmute_copy(&address)
}

fn cstr(text: &str) -> Vec<u8> {
    let mut bytes = Vec::from(text.as_bytes());
    bytes.push(0);
    bytes
}

/// Where SteamVR puts its runtime.
///
/// Read from `openvrpaths.vrpath` when possible so a non-default Steam library
/// still works, then fall back to the two default install roots.
fn runtime_path() -> Option<std::path::PathBuf> {
    // An explicit override wins, which is also how the probe crate points at a
    // specific runtime.
    if let Ok(explicit) = std::env::var("VRCCM_OPENVR_DLL") {
        let path = std::path::PathBuf::from(explicit);
        if path.is_file() {
            return Some(path);
        }
    }

    if let Ok(appdata) = std::env::var("LOCALAPPDATA") {
        let vrpath = std::path::PathBuf::from(appdata)
            .join("openvr")
            .join("openvrpaths.vrpath");
        if let Ok(text) = std::fs::read_to_string(&vrpath) {
            if let Some(runtime) = parse_runtime_from_vrpath(&text) {
                let dll = runtime.join("bin").join("win64").join("openvr_api.dll");
                if dll.is_file() {
                    return Some(dll);
                }
            }
        }
    }

    for base in [
        r"C:\Program Files (x86)\Steam\steamapps\common\SteamVR",
        r"C:\Program Files\Steam\steamapps\common\SteamVR",
    ] {
        let dll = Path::new(base)
            .join("bin")
            .join("win64")
            .join("openvr_api.dll");
        if dll.is_file() {
            return Some(dll);
        }
    }
    None
}

/// Pull the first `runtime` entry out of `openvrpaths.vrpath`.
///
/// Deliberately a hand-rolled scan rather than a JSON dependency: the file is
/// tiny, its shape is fixed, and this module should not drag in a parser for one
/// string. Backslash escaping is handled because the file stores Windows paths
/// as `"C:\\Program Files ..."`.
fn parse_runtime_from_vrpath(text: &str) -> Option<std::path::PathBuf> {
    let start = text.find("\"runtime\"")?;
    let rest = &text[start..];
    let open = rest.find('[')?;
    let quote_start = rest[open..].find('"')? + open + 1;
    let quote_end = rest[quote_start..].find('"')? + quote_start;
    let raw = &rest[quote_start..quote_end];
    Some(std::path::PathBuf::from(raw.replace("\\\\", "\\")))
}

// ---------------------------------------------------------------------------
// Session
// ---------------------------------------------------------------------------

/// Whether a controller is allowed to drive the pointer.
///
/// The hand the panel is anchored to is excluded, and so is the hand currently
/// dragging it. That hand's own forward ray runs straight through the card it
/// is holding — the panel sits barely 10 cm above and 5 cm in front of it — so
/// leaving it in put the cursor on the panel the instant it appeared and made
/// aiming with the other hand impossible. The HMD is excluded too: it has no
/// pointing direction worth casting.
fn can_point(device: u32, parent: Option<u32>, grabbed_by: Option<u32>) -> bool {
    device != HMD_DEVICE_INDEX && Some(device) != parent && Some(device) != grabbed_by
}

/// A rising edge on one hand's trigger.
///
/// Pinning has to fire once per press, not once per frame, and it must not fire
/// on a trigger that was already down when the panel was grabbed — otherwise a
/// hand that grabs with its trigger held would pin the panel instantly. Keeping
/// the previous state here means that rule lives in one testable place rather
/// than in a boolean the grab code has to remember to set correctly.
#[derive(Debug, Clone, Copy, Default)]
struct TriggerEdge {
    down: bool,
}

impl TriggerEdge {
    /// Feed this frame's state. Returns `true` on the frame it goes down.
    fn update(&mut self, pressed: bool) -> bool {
        let edge = pressed && !self.down;
        self.down = pressed;
        edge
    }

    /// Adopt a state without reporting an edge.
    ///
    /// Used when a hand starts carrying the panel: whatever its trigger is
    /// doing right now is not a press for pinning purposes.
    fn sync(&mut self, pressed: bool) {
        self.down = pressed;
    }
}

/// What a pinned panel's hands are doing this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PinPick {
    /// A hand is inside the grab rectangle but is not gripping yet.
    InRange,
    /// This hand is gripping inside the rectangle and takes the panel.
    Grab(u32),
}

/// A value that eases towards a target at a fixed rate.
///
/// Used for the chrome's opacity. Kept as its own type, free of OpenVR, so the
/// easing can be tested without a headset: a ramp that overshoots or never quite
/// arrives is the kind of bug that only shows up as a caption that flickers.
#[derive(Debug, Clone, Copy)]
struct Ramp {
    value: f32,
    target: f32,
}

impl Ramp {
    fn new(value: f32) -> Self {
        Self {
            value,
            target: value,
        }
    }

    /// Aim at a new target. Restarting from the current value is what makes a
    /// half-finished ramp reverse smoothly rather than jump.
    fn aim(&mut self, target: f32) {
        self.target = target;
    }

    /// Advance by `elapsed` seconds and return the current value.
    ///
    /// `seconds` is the time taken to traverse a *full* alpha range, so the rate
    /// is `1 / seconds` per second regardless of how far this particular ramp has
    /// to travel. Constant-rate rather than exponential: an exponential approach
    /// never actually reaches its target, so the caption would sit a hair under
    /// full opacity for ever and the last frame would always be a visible step.
    fn advance(&mut self, elapsed: f32, seconds: f32) -> f32 {
        if seconds <= 0.0 {
            self.value = self.target;
            return self.value;
        }
        let step = elapsed / seconds;
        if self.value < self.target {
            self.value = (self.value + step).min(self.target);
        } else if self.value > self.target {
            self.value = (self.value - step).max(self.target);
        }
        self.value
    }
}

/// Decide whether a hand picks up a panel that is fixed in the play space.
///
/// Unlike a hand-held panel there is no anchor device to exclude, so both hands
/// are candidates. The nearest gripping hand wins when both reach for it, and a
/// hand that is only in range reports the hover hint without taking the panel.
///
/// `blocked` is the hand that pinned the panel, while it is still gripping. It
/// is ignored until it lets go, because pinning is a trigger press on a hand
/// that is already holding on: without this the next frame would see a gripping
/// hand inside the rectangle and pick the panel straight back up, undoing the
/// pin instantly.
///
/// `hands` yields `(device, world_matrix, grip_pressed)` for each tracked
/// controller. Pure so the precedence is testable without a headset.
fn pick_from_pinned(
    bounds: &PanelBounds,
    world: &Matrix34,
    blocked: Option<u32>,
    hands: impl Iterator<Item = (u32, Matrix34, bool)>,
) -> Option<PinPick> {
    let mut grab: Option<(u32, f32)> = None;
    let mut hovering = false;
    for (device, matrix, gripping) in hands {
        let hand = origin_of(&matrix);
        if !bounds.contains(world, hand) {
            continue;
        }
        if !gripping {
            hovering = true;
            continue;
        }
        if Some(device) == blocked {
            continue;
        }
        let reach = distance(hand, origin_of(world));
        if grab.map(|(_, best)| reach < best).unwrap_or(true) {
            grab = Some((device, reach));
        }
    }
    match grab {
        Some((device, _)) => Some(PinPick::Grab(device)),
        None if hovering => Some(PinPick::InRange),
        None => None,
    }
}

/// Where the pointer is, and what it is over.
///
/// Held in UV, the same space [`Layout::hit`] tests, so the hover ring and the
/// click can never disagree about which control is under the dot. Pixels are
/// derived only where a texture position is needed.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Pointer {
    /// The controller doing the pointing, so its trigger can be read.
    device: u32,
    u: f32,
    v: f32,
}

impl Pointer {
    /// The hit in panel pixels, for placing the cursor layer.
    fn pixels(&self, width: f32, height: f32) -> (f32, f32) {
        (self.u * width, self.v * height)
    }
}

/// A decoration overlay, so the show/hide bookkeeping can be shared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layer {
    Cursor,
    Focus,
}

/// The overlays drawn over the picture, which must all share the panel's
/// transform.
///
/// The chrome is easy to overlook because it is uploaded and sized like a
/// texture, but it is a separate overlay: left unplaced it sits at the world
/// origin, invisible, while its buttons keep responding because the hit test is
/// pure geometry rather than a check against a rendered surface.
fn panel_layers(border: u64, cursor: u64, focus: u64, chrome: u64) -> [u64; 4] {
    [border, cursor, focus, chrome]
}

/// What the VR thread should do after a frame beyond redrawing the border.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Frame {
    #[default]
    Idle,
    /// The panel should go away: the close button was clicked, or it faded out
    /// on its own. Either way the run loop hides it and stops polling.
    Dismiss,
    /// The action pill was clicked. What it means is decided by the caller, from
    /// the receipt's library state, so the VR thread does not have to know.
    Primary,
}

/// Where the panel is in its appearance cycle.
///
/// The panel is a large surface, so appearing or vanishing as a hard cut reads as
/// a glitch. A short alpha ramp makes it feel like it arrived rather than
/// flickered into existence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fade {
    /// Appearing: alpha climbs towards 1.
    In,
    /// Fully visible and holding.
    Shown,
    /// Leaving: alpha falls towards 0, after which the panel hides.
    Out,
}

/// The panel's appearance lifecycle: fade progress, and when it should expire.
///
/// Deliberately free of any OpenVR state. Every decision here — how opaque the
/// panel is this frame, whether a fade has finished, whether the timeout has
/// expired — is pure arithmetic over a clock and a few flags, so it is all
/// testable without a headset. [`Session`] owns one of these and asks it.
#[derive(Debug, Clone, Copy)]
struct Lifecycle {
    fade: Fade,
    /// When the current fade began, or `None` when nothing is fading.
    fade_started: Option<std::time::Instant>,
    fade_from: f32,
    fade_to: f32,
    /// Whether this panel is an auto-shown receipt, which is the only kind that
    /// times out. A panel the user asked for from the desktop stays.
    transient: bool,
    /// Set once the panel has been clicked, which cancels the timeout for good:
    /// a panel you are interacting with should not vanish under your hand.
    engaged: bool,
    /// When a transient panel should start leaving. Pushed back while the user
    /// is pointing at it or holding it, so reading it does not race the timer.
    deadline: Option<std::time::Instant>,
}

impl Default for Lifecycle {
    fn default() -> Self {
        Self {
            fade: Fade::In,
            fade_started: None,
            fade_from: 0.0,
            fade_to: 1.0,
            transient: false,
            engaged: false,
            deadline: None,
        }
    }
}

impl Lifecycle {
    /// Begin appearing. Called once per new panel.
    fn begin_fade_in(&mut self) {
        self.fade = Fade::In;
        self.fade_started = Some(std::time::Instant::now());
        self.fade_from = 0.0;
        self.fade_to = 1.0;
    }

    /// Begin leaving, unless already on the way out.
    fn begin_fade_out(&mut self) {
        if self.fade == Fade::Out {
            return;
        }
        // Ramp from wherever it currently is, so a fade-out caught mid-fade-in
        // does not jump to full opacity first. The current alpha has to be read
        // *before* the clock is reset, or it evaluates against the new ramp.
        let current = self.alpha();
        self.fade = Fade::Out;
        self.fade_started = Some(std::time::Instant::now());
        self.fade_from = current;
        self.fade_to = 0.0;
    }

    /// The opacity the panel should have right now.
    fn alpha(&self) -> f32 {
        let Some(started) = self.fade_started else {
            return 1.0;
        };
        let progress = (started.elapsed().as_secs_f32() / FADE_SECONDS).clamp(0.0, 1.0);
        self.fade_from + (self.fade_to - self.fade_from) * progress
    }

    /// Advance the fade one frame. Returns `true` when a fade-out has finished
    /// and the panel should be hidden.
    fn tick_fade(&mut self) -> bool {
        if self.fade_started.is_none() {
            return false;
        }
        let finished = self
            .fade_started
            .is_some_and(|started| started.elapsed().as_secs_f32() >= FADE_SECONDS);
        if !finished {
            return false;
        }

        self.fade_started = None;
        match self.fade {
            Fade::In => {
                self.fade = Fade::Shown;
                // The timeout starts when the panel is fully visible, not when
                // the command arrived, so the visible time is the full ten
                // seconds rather than ten seconds minus the fade.
                if self.transient && !self.engaged {
                    self.deadline = Some(std::time::Instant::now() + auto_hide_span());
                }
                false
            }
            Fade::Out => true,
            Fade::Shown => false,
        }
    }

    /// One tick of the auto-hide timer. Returns `true` when the panel should
    /// begin leaving.
    ///
    /// Only auto-shown panels time out, and only until they have been clicked:
    /// once you have interacted with a panel it is yours to close.
    fn tick_timeout(&mut self, attended: bool) -> bool {
        if !self.transient || self.engaged || self.fade != Fade::Shown {
            return false;
        }
        // Reading the panel is not the same as ignoring it, so attention pushes
        // the deadline out rather than letting it expire under a hovering hand.
        if attended {
            self.deadline = Some(std::time::Instant::now() + auto_hide_span());
            return false;
        }
        match self.deadline {
            Some(deadline) if std::time::Instant::now() >= deadline => {
                self.deadline = None;
                true
            }
            _ => false,
        }
    }

    /// Any click means the panel is being used, so it stops being transient.
    fn engage(&mut self) {
        self.engaged = true;
        self.deadline = None;
    }

    /// Forget the previous panel, so the next one starts clean.
    fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Something the panel asked for that only the app can carry out.
///
/// The VR thread deliberately owns no database and no filesystem, so a click
/// that needs either is reported out and handled on the app side. `Dismiss` is
/// the exception: it needs nothing, so the thread handles it itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    /// The action pill was clicked: open the picture, or add the world.
    Primary,
}

/// Where the VR thread reports intents. Set once at startup.
static INTENTS: OnceLock<Mutex<Option<Sender<Intent>>>> = OnceLock::new();

fn intent_slot() -> &'static Mutex<Option<Sender<Intent>>> {
    INTENTS.get_or_init(|| Mutex::new(None))
}

/// Route panel clicks to `handler`.
///
/// Called from the app with a channel the app drains on its own runtime, so a
/// click that triggers a network fetch can never block the overlay thread. A
/// second call replaces the first, which keeps a rebuilt window from leaving a
/// stale receiver behind.
pub fn set_intent_sender(sender: Sender<Intent>) {
    if let Ok(mut slot) = intent_slot().lock() {
        *slot = Some(sender);
    }
}

fn report(intent: Intent) {
    let Ok(slot) = intent_slot().lock() else {
        return;
    };
    match slot.as_ref() {
        Some(sender) => {
            if sender.send(intent).is_err() {
                log::warn!("a panel click could not be delivered to the app");
            }
        }
        None => log::warn!("a panel click happened with no handler installed"),
    }
}

/// An initialised OpenVR session with a live overlay.
struct Session {
    /// Keeps the runtime (and therefore the DLL) alive for as long as any
    /// interface pointer below is dereferenced.
    runtime: Arc<Runtime>,
    overlay: *mut c_void,
    /// May be null if `IVRSystem` could not be fetched; callers must check.
    system: *mut c_void,
    handle: u64,
    /// Handle of the border overlay, or 0 when it could not be created.
    border: u64,
    /// Handle of the pointer dot, or 0 when it could not be created.
    cursor: u64,
    /// Handle of the hover ring, or 0 when it could not be created.
    focus: u64,
    /// Handle of the caption and controls, or 0 when it could not be created.
    /// Drawn as its own overlay so it can be dimmed without re-uploading the
    /// picture, which is what made the image flash whenever its chrome changed.
    chrome: u64,
    /// Current chrome opacity, eased towards rest or full as the pointer comes
    /// and goes. Only the chrome dims: the picture is never touched.
    chrome_alpha: Ramp,
    /// Whether each decoration is currently on screen, so `ShowOverlay` and
    /// `HideOverlay` are only called when the answer changes.
    cursor_shown: bool,
    focus_shown: bool,
    chrome_shown: bool,
    /// Where the pointer is on the panel, if a controller is aimed at it.
    pointer: Option<Pointer>,
    /// The elevation correction applied to the pointing ray, in radians.
    aim_trim: f32,
    /// Which controller had its trigger down on the last frame, so a click is
    /// the rising edge rather than one click per frame while it is held.
    ///
    /// Tracked per device rather than as a single bool: with one flag, aiming
    /// with the left hand while the right trigger is held would read as a
    /// fresh press the moment the pointer switched hands.
    trigger_down: Option<u32>,
    /// The panel's hit regions, for the texture currently showing.
    layout: Layout,
    /// Pixel size of the texture on screen, and the width it is drawn at.
    ///
    /// A portrait receipt is taller than it is wide. The long edge stays
    /// [`PANEL_WIDTH_METERS`]; `width_meters` is the OpenVR width that produces
    /// that, and the grab rectangle and the pointer both read these.
    tex_width: u32,
    tex_height: u32,
    width_meters: f32,
    /// The device the panel is currently parented to, and its offset from that
    /// device. Kept so a drag can update the offset without losing the anchor.
    parent: Option<u32>,
    offset: Matrix34,
    /// The device the panel belongs to when it is not being carried, and the
    /// offset that puts it back where it started. Release returns the panel
    /// here rather than leaving it glued to the grabbing hand.
    home: Option<u32>,
    home_offset: Matrix34,
    /// Where the panel is fixed in the play space, when it is pinned.
    ///
    /// While this is set the panel has no parent device: it is placed with an
    /// absolute transform, so it stays put regardless of where the wearer or
    /// their hands go. Grabbing it clears this and re-parents it to the hand.
    pinned: Option<Matrix34>,
    /// The trigger edge on the hand carrying the panel.
    ///
    /// The pointer's `trigger_down` tracks the *pointing* hand, which is
    /// deliberately the free one, so it cannot report a trigger on the hand
    /// that is carrying the panel. Pinning needs its own edge on its own hand.
    holder_trigger: TriggerEdge,
    /// A hand that must let go of its grip before it can take the panel again.
    ///
    /// The hand that pins is still gripping — pinning is a trigger press on a
    /// hand that is holding on — so without this the very next frame would see
    /// a gripping hand inside the rectangle and pick the panel straight back up,
    /// undoing the pin instantly. The grip has to be released once, which is
    /// also what makes "grab it again to pick it back up" deliberate.
    pin_held: Option<u32>,
    /// The device holding the panel, once grabbed.
    grabbed_by: Option<u32>,
    /// Fade progress and the auto-hide timer. Kept as its own value so the
    /// whole appearance state machine is testable without a headset.
    lifecycle: Lifecycle,
    /// The border's own opacity at rest, so a fade can scale it rather than
    /// overwrite the state-driven value.
    feedback_alpha: f32,
    /// The last feedback state reported, so a fade-out can keep showing it
    /// without recomputing it from input it is no longer reading.
    last_feedback: Feedback,
    /// Set when an OpenVR call fails in a way that says the runtime is gone.
    ///
    /// The session holds raw interface pointers, so once the compositor behind
    /// them has died there is nothing to salvage: every later call fails too.
    /// The run loop checks this and drops the session, which re-enters the retry
    /// path and rebuilds it when SteamVR comes back.
    lost: bool,
}

// The raw interface pointers are only ever touched on the VR thread that created
// them, so moving the Session to that thread's closure is sound.
unsafe impl Send for Session {}

impl Session {
    /// Record that the runtime behind this session is gone.
    ///
    /// Idempotent, and cheap enough to call from every failing FFI path. The
    /// session is not torn down here — it holds pointers that only the thread
    /// that created it may use — so this just flags it for the run loop, which
    /// drops it and falls back into the retry path.
    fn mark_lost(&mut self) {
        if !self.lost {
            log::warn!("the SteamVR session was lost; the overlay will reconnect when it returns");
            self.lost = true;
        }
    }
    /// Replace the panel's pixels, without touching size, placement or visibility.
    ///
    /// Kept deliberately separate from [`Self::prepare`]: re-uploading to change
    /// the feedback border must not move the panel, and re-anchoring here is
    /// exactly what made the picture jump every time the border changed.
    ///
    /// Showing is the caller's job. Doing it here meant a republish of a panel
    /// that had already faded out made it visible again at zero opacity — an
    /// invisible overlay that the run loop then polled at frame rate forever.
    fn upload(&mut self, width: u32, height: u32, bytes: &[u8]) -> Result<(), String> {
        log::debug!("overlay upload {width}x{height} ({} bytes)", bytes.len());
        // SAFETY: `overlay` is a live FnTable; slot 60 is
        // SetOverlayRaw(handle, void*, uint32, uint32, uint32). The buffer is
        // valid for `width * height * 4` bytes by the caller's contract.
        let result = unsafe {
            let set_raw: unsafe extern "C" fn(u64, *const c_void, u32, u32, u32) -> i32 =
                slot(self.overlay, overlay_index::SET_OVERLAY_RAW);
            set_raw(
                self.handle,
                bytes.as_ptr() as *const c_void,
                width,
                height,
                4,
            )
        };
        if result != 0 {
            self.mark_lost();
            return Err(format!("SetOverlayRaw failed with error {result}."));
        }
        Ok(())
    }

    /// Put the panel on screen, or take it off.
    ///
    /// Split from the upload so that replacing pixels cannot resurrect a panel
    /// that is not meant to be visible.
    fn show_panel(&mut self) -> Result<(), String> {
        // SAFETY: slot 41 is ShowOverlay(handle).
        let shown = unsafe {
            let show: unsafe extern "C" fn(u64) -> i32 =
                slot(self.overlay, overlay_index::SHOW_OVERLAY);
            show(self.handle)
        };
        if shown != 0 {
            self.mark_lost();
            return Err(format!("ShowOverlay failed with error {shown}."));
        }
        Ok(())
    }

    /// Upload a texture and show it, without touching size or placement.
    ///
    /// Used by the small decoration layers: they are created once and never
    /// resized, so this only replaces their pixels.
    fn upload_layer(&self, handle: u64, pixmap: &Pixmap) -> Result<(), String> {
        if handle == 0 {
            return Ok(());
        }
        let bytes = to_overlay_bytes(pixmap);
        // SAFETY: slot 60 is SetOverlayRaw(handle, void*, uint32, uint32, uint32).
        let uploaded = unsafe {
            let set_raw: unsafe extern "C" fn(u64, *const c_void, u32, u32, u32) -> i32 =
                slot(self.overlay, overlay_index::SET_OVERLAY_RAW);
            set_raw(
                handle,
                bytes.as_ptr() as *const c_void,
                pixmap.width(),
                pixmap.height(),
                4,
            )
        };
        if uploaded != 0 {
            return Err(format!("SetOverlayRaw failed with error {uploaded}."));
        }
        Ok(())
    }

    /// Give a decoration layer its physical size and stacking order.
    fn size_layer(&self, handle: u64, width_meters: f32, order: u32) {
        if handle == 0 {
            return;
        }
        // SAFETY: slots 21 and 19 are SetOverlayWidthInMeters and SortOrder.
        unsafe {
            let set_width: unsafe extern "C" fn(u64, f32) -> i32 =
                slot(self.overlay, overlay_index::SET_OVERLAY_WIDTH_IN_METERS);
            set_width(handle, width_meters);
            let set_order: unsafe extern "C" fn(u64, u32) -> i32 =
                slot(self.overlay, overlay_index::SET_OVERLAY_SORT_ORDER);
            set_order(handle, order);
        }
    }

    /// Upload the pointer decorations once, and size them.
    ///
    /// Both are plain white shapes tinted at runtime, so a moving pointer costs
    /// a transform change rather than a texture upload. That matters: the panel
    /// texture is 2.3 MB and re-uploading it is what made the picture flash
    /// when the border used to be drawn into the photo.
    fn prepare_pointer(&mut self) -> Result<(), String> {
        if self.cursor != 0 {
            self.upload_layer(self.cursor, &super::panel::cursor_layer())?;
            self.size_layer(self.cursor, CURSOR_WIDTH_METERS, 3);
            // SAFETY: slot 15 is SetOverlayAlpha(handle, float).
            unsafe {
                let set_alpha: unsafe extern "C" fn(u64, f32) -> i32 =
                    slot(self.overlay, overlay_index::SET_OVERLAY_ALPHA);
                set_alpha(self.cursor, CURSOR_ALPHA);
            }
            self.set_visible(self.cursor, false);
        }
        if self.focus != 0 {
            self.upload_layer(self.focus, &super::panel::focus_layer())?;
            self.size_layer(self.focus, FOCUS_WIDTH_METERS, 2);
            // A cool tint, matching the "a grip will take this" border, so the
            // two cues read as the same kind of thing.
            // SAFETY: slots 13 and 15 are SetOverlayColor and SetOverlayAlpha.
            unsafe {
                let set_color: unsafe extern "C" fn(u64, f32, f32, f32) -> i32 =
                    slot(self.overlay, overlay_index::SET_OVERLAY_COLOR);
                set_color(self.focus, 0.24, 0.78, 1.0);
                let set_alpha: unsafe extern "C" fn(u64, f32) -> i32 =
                    slot(self.overlay, overlay_index::SET_OVERLAY_ALPHA);
                set_alpha(self.focus, FOCUS_ALPHA);
            }
            self.set_visible(self.focus, false);
        }
        Ok(())
    }

    /// Put the pointer layers where the pointer currently is, or hide them.
    ///
    /// Called every frame while the panel is visible. Each decoration is
    /// parented to the same device as the panel, with its offset composed from
    /// the panel's own, so it follows a grab without any extra bookkeeping.
    fn refresh_pointer(&mut self) {
        let Some(pointer) = self.pointer else {
            self.set_layer_visible(Layer::Cursor, false);
            self.set_layer_visible(Layer::Focus, false);
            return;
        };

        let (x, y) = pointer.pixels(self.tex_width as f32, self.tex_height as f32);
        let local = self.panel_local(x, y, CURSOR_OFFSET_Z);
        self.place_local(self.cursor, &translation(local[0], local[1], local[2]));
        self.set_layer_visible(Layer::Cursor, true);

        // The ring sits on the button rather than on the pointer, so it stays
        // put while the hand moves within the target.
        let over = self.layout.hit(pointer.u, pointer.v) == Some(Action::Dismiss);
        self.set_layer_visible(Layer::Focus, over);
        if over {
            let rect = self.layout.close;
            let centre =
                self.panel_local(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0, FOCUS_OFFSET_Z);
            self.place_local(self.focus, &translation(centre[0], centre[1], centre[2]));
        }
    }

    /// Place a decoration relative to the panel, however the panel is anchored.
    ///
    /// Pinned panels are in absolute play-space coordinates and hand-held ones
    /// are relative to a device, so decorations need one of two different
    /// OpenVR calls. Funnelling it through here means the pointer and focus
    /// ring work in both states without duplicating the maths.
    fn place_local(&mut self, handle: u64, local: &Matrix34) {
        if handle == 0 {
            return;
        }
        if let Some(world) = self.pinned {
            let _ = self.place_absolute(handle, &multiply(&world, local));
        } else if let Some(parent) = self.parent {
            let _ = self.place(handle, parent, &multiply(&self.offset, local));
        }
    }

    /// A pixel position on the panel as an offset from its centre, in metres.
    fn panel_local(&self, x: f32, y: f32, z: f32) -> [f32; 3] {
        let mut local = super::affine::pixels_to_local(
            x,
            y,
            self.tex_width as f32,
            self.tex_height as f32,
            self.width_meters,
        );
        local[2] = z;
        local
    }

    /// Show or hide a decoration layer, skipping the call when it is already in
    /// that state.
    ///
    /// Re-showing a visible overlay every frame is wasted work at 90 Hz, and it
    /// is the kind of churn that makes the compositor redraw.
    fn set_layer_visible(&mut self, layer: Layer, visible: bool) {
        let (handle, shown) = match layer {
            Layer::Cursor => (self.cursor, &mut self.cursor_shown),
            Layer::Focus => (self.focus, &mut self.focus_shown),
        };
        if handle == 0 || *shown == visible {
            return;
        }
        *shown = visible;
        self.set_visible(handle, visible);
    }

    /// Work out where each controller is pointing, and what that means.
    ///
    /// The panel has no laser: SteamVR only draws its pointer while the
    /// dashboard is open, and this panel is for normal play. So the ray is cast
    /// here, from each controller's own pose, and the overlay draws the dot
    /// itself. That also means the pointer and the hit test are the same code,
    /// so the dot can never appear somewhere a click would not land.
    ///
    /// The nearest hit wins when both hands are aimed at the panel.
    fn tick_pointer(&mut self, poses: &[Pose; MAX_TRACKED_DEVICES]) -> Frame {
        if self.system.is_null() {
            return Frame::Idle;
        }
        if self.parent.is_none() && self.pinned.is_none() {
            return Frame::Idle;
        }
        // A pinned panel accepts pointing from both hands: nothing is holding
        // it, so no hand is excluded. `carrying` therefore stays `None`.
        let world = self.world_matrix(poses);
        let carrying = self.parent;
        self.tick_pointer_at(poses, world, carrying)
    }

    /// The pointing half of [`Self::tick_pointer`], with the panel's world pose
    /// already resolved.
    ///
    /// `carrying` is the device the panel hangs off, if any, so the hand that
    /// holds it can be excluded from pointing at it.
    fn tick_pointer_at(
        &mut self,
        poses: &[Pose; MAX_TRACKED_DEVICES],
        panel_world: Matrix34,
        carrying: Option<u32>,
    ) -> Frame {
        let bounds = self.bounds();

        let mut best: Option<(u32, RayHit)> = None;
        for role in [CONTROLLER_ROLE_LEFT, CONTROLLER_ROLE_RIGHT] {
            let Some(device) = self.controller_index_for(role) else {
                continue;
            };
            // The hand carrying the panel cannot also point at it.
            if !can_point(device, carrying, self.grabbed_by) {
                continue;
            }
            let Some(pose) = poses.get(device as usize).filter(|pose| pose.valid) else {
                continue;
            };
            let Some(hit) = intersect_panel(
                &panel_world,
                origin_of(&pose.matrix),
                aim_direction(&pose.matrix, self.aim_trim),
                bounds.half_width,
                bounds.half_height,
            ) else {
                continue;
            };
            if best
                .as_ref()
                .map(|(_, nearest)| hit.distance < nearest.distance)
                .unwrap_or(true)
            {
                best = Some((device, hit));
            }
        }

        let Some((device, hit)) = best else {
            self.pointer = None;
            self.trigger_down = None;
            self.refresh_pointer();
            return Frame::Idle;
        };

        let pointer = Pointer {
            device,
            u: hit.u,
            v: hit.v,
        };
        let action = self.layout.hit(pointer.u, pointer.v);
        self.pointer = Some(pointer);
        self.refresh_pointer();

        // A click is the trigger's rising edge on the hand that is pointing, so
        // holding it is one click and not a click per frame. A press that began
        // on the other hand is not this hand's click.
        let pressed = self.trigger_pressed(device);
        let clicked = pressed && self.trigger_down != Some(device);
        self.trigger_down = pressed.then_some(device);
        if !clicked {
            return Frame::Idle;
        }

        let (x, y) = pointer.pixels(self.tex_width as f32, self.tex_height as f32);
        log::debug!("panel click at ({x:.0}, {y:.0}) px resolved to {action:?}");

        // Any click means the user is engaging with this panel, so it stops
        // being transient. Clicking the picture itself is a no-op action, but it
        // is still attention: the panel should not vanish from under them.
        self.lifecycle.engage();

        match action {
            Some(Action::Dismiss) => Frame::Dismiss,
            Some(Action::Primary) => Frame::Primary,
            None => Frame::Idle,
        }
    }

    /// Whether `device` has its trigger down.
    fn trigger_pressed(&self, device: u32) -> bool {
        if self.system.is_null() {
            return false;
        }
        let mut state = ControllerState::default();
        // SAFETY: slot 33 is
        // GetControllerState(device, VRControllerState_t*, uint32 size). The
        // size argument is not optional: without it the runtime reads a garbage
        // length and writes past the struct.
        let ok = unsafe {
            let get_state: unsafe extern "C" fn(u32, *mut ControllerState, u32) -> bool =
                slot(self.system, system_index::GET_CONTROLLER_STATE);
            get_state(
                device,
                &mut state,
                std::mem::size_of::<ControllerState>() as u32,
            )
        };
        ok && state.buttons_pressed & TRIGGER_BUTTON_MASK != 0
    }

    /// Size the overlay and choose its starting anchor.
    ///
    /// Separate from [`Self::upload`] because a feedback redraw must not move
    /// the panel: calling this again would reset the anchor to the default hand
    /// position, which is what made the picture jump on every border change.
    fn prepare(&mut self, width: u32, height: u32) -> Result<(), String> {
        // Size first, then anchor. A portrait texture is narrower in metres so
        // its long edge stays the same postcard scale as a landscape one.
        self.adopt_size(width, height)?;

        // Hold the receipt in the left hand, falling back to the right, so it
        // reads like a printed photo. If neither controller is tracked the
        // panel is anchored to the HMD instead: leaving the transform unset
        // would drop it at the world origin, which is the bug that made the
        // first working upload appear to do nothing.
        //
        // The remembered home wins over that default. A panel that was moved by
        // hand, or that was left anchored to the HMD because no controller was
        // tracked at the time, keeps that placement: a new screenshot should
        // appear where the last one was, not snap back to the starting pose.
        // `hide` deliberately does not clear this, so the placement survives the
        // panel fading out and the next one fading in.
        let (parent, offset) = Self::next_home(
            self.home.map(|home| (home, self.home_offset)),
            self.controller_index(),
            self.hand_transform(),
            self.head_transform(),
        );
        // Remember where the panel belongs, so a release can put it back.
        self.home = Some(parent);
        self.home_offset = offset;

        // A pinned panel stays pinned for the next screenshot too, at the same
        // spot in the room. Re-pinning is cheaper than anchoring and then
        // immediately overriding it, and it keeps the panel from flickering
        // through the hand pose on its way to the wall.
        if let Some(world) = self.pinned {
            // Keep the pin, and keep any "release your grip first" requirement:
            // a new image arriving while a hand is still clamped on the old one
            // must not read that held grip as a fresh grab.
            let held = self.pin_held;
            return self.pin_at(world, held);
        }
        self.anchor(parent, offset)
    }

    /// Parent the panel to `device` at `offset` and push the transform.
    fn anchor(&mut self, device: u32, offset: Matrix34) -> Result<(), String> {
        self.parent = Some(device);
        self.offset = offset;
        let placed = self.place(self.handle, device, &offset);
        if placed != 0 {
            return Err(format!(
                "SetOverlayTransformTrackedDeviceRelative failed with error {placed}."
            ));
        }
        // The border must follow the panel exactly, so it gets the same anchor.
        // So must the chrome: it is a separate overlay drawn over the picture,
        // and an unplaced one sits at the world origin rather than on the panel.
        // The pointer layers are positioned per frame from the pointer's own
        // hit, so they are only moved off their old parent here.
        for layer in panel_layers(self.border, self.cursor, self.focus, self.chrome) {
            if layer != 0 {
                self.place(layer, device, &offset);
            }
        }
        Ok(())
    }

    /// Fix the panel at `world`, in the play space rather than to any device.
    ///
    /// The panel stops following a controller entirely: it is placed with an
    /// absolute transform, so walking away and coming back finds it where it was
    /// left. `parent` is cleared because there no longer is one; the pointer and
    /// grab code both branch on [`Self::pinned`] first.
    ///
    /// `pinned_by` is the hand that did it, which is still gripping and so must
    /// release before it can pick the panel up again.
    fn pin_at(&mut self, world: Matrix34, pinned_by: Option<u32>) -> Result<(), String> {
        // Place first, commit second. Committing the state before the call means
        // a runtime that refuses the transform leaves the logic believing the
        // panel is pinned while the compositor still has it on the hand, which is
        // worse than a failed pin: the panel would freeze wherever it last was.
        let placed = self.place_absolute(self.handle, &world);
        if placed != 0 {
            return Err(format!(
                "SetOverlayTransformAbsolute failed with error {placed}."
            ));
        }

        self.pinned = Some(world);
        self.parent = None;
        self.grabbed_by = None;
        self.pointer = None;
        self.pin_held = pinned_by;
        // Pinning means "keep this here", so it opts out of the auto-hide for
        // good: a panel that faded away ten seconds after being deliberately
        // placed would undo the pin.
        self.lifecycle.engage();

        for layer in panel_layers(self.border, self.cursor, self.focus, self.chrome) {
            if layer != 0 {
                self.place_absolute(layer, &world);
            }
        }
        // The decorations were placed per frame from the pointer's own hit; now
        // that nothing is pointed at, they must be hidden. Their cached state
        // has to agree or they would never come back.
        self.set_layer_visible(Layer::Cursor, false);
        self.set_layer_visible(Layer::Focus, false);
        // The hand that pinned is still holding its trigger, but the pointer
        // belongs to the free hand, so clearing it is enough: no stale click is
        // carried into the pinned state.
        self.trigger_down = None;
        Ok(())
    }

    /// Place one overlay at a fixed play-space transform.
    ///
    /// Returns OpenVR's error code, or 0 on success.
    fn place_absolute(&self, handle: u64, world: &Matrix34) -> i32 {
        // SAFETY: slot 32 is
        // SetOverlayTransformAbsolute(handle, ETrackingUniverseOrigin, HmdMatrix34_t*).
        unsafe {
            let set_transform: unsafe extern "C" fn(u64, i32, *const Matrix34) -> i32 =
                slot(self.overlay, overlay_index::SET_OVERLAY_TRANSFORM_ABSOLUTE);
            set_transform(handle, TRACKING_ORIGIN_STANDING, world)
        }
    }

    /// Decide where a new panel should be anchored.
    ///
    /// Three cases, in priority order:
    ///
    /// 1. **A remembered controller home wins.** If the user dragged the panel
    ///    somewhere, or it was released onto a hand, that placement is theirs and a
    ///    new screenshot must appear in the same spot rather than snapping back to
    ///    the default pose.
    /// 2. **A tracked controller beats a remembered HMD fallback.** An HMD anchor is
    ///    often not a choice: the first panel of a session can appear before SteamVR
    ///    reports a controller. Pinning the receipt to the wearer's face forever
    ///    because of that would be worse than the snap-back this fixes.
    /// 3. **Otherwise fall back**, preferring a controller and using the HMD only
    ///    when nothing else is available.
    ///
    /// Pure so the precedence can be tested without a headset: getting this wrong
    /// produces a panel that teleports on every screenshot, which is exactly the
    /// bug it exists to prevent.
    fn next_home(
        remembered: Option<(u32, Matrix34)>,
        controller: Option<u32>,
        hand: Matrix34,
        head: Matrix34,
    ) -> (u32, Matrix34) {
        match remembered {
            Some((home, offset)) if home != HMD_DEVICE_INDEX => (home, offset),
            Some((home, offset)) => match controller {
                Some(index) => (index, hand),
                None => (home, offset),
            },
            None => match controller {
                Some(index) => (index, hand),
                None => (HMD_DEVICE_INDEX, head),
            },
        }
    }

    /// Parent one overlay handle to a tracked device.
    ///
    /// Returns OpenVR's error code, or 0 on success.
    fn place(&self, handle: u64, device: u32, offset: &Matrix34) -> i32 {
        // SAFETY: slot 34 is
        // SetOverlayTransformTrackedDeviceRelative(handle, device, HmdMatrix34_t*).
        unsafe {
            let set_transform: unsafe extern "C" fn(u64, u32, *const Matrix34) -> i32 = slot(
                self.overlay,
                overlay_index::SET_OVERLAY_TRANSFORM_TRACKED_DEVICE_RELATIVE,
            );
            set_transform(handle, device, offset)
        }
    }

    /// Show or hide one overlay.
    fn set_visible(&self, handle: u64, visible: bool) {
        // SAFETY: slots 41 and 42 are ShowOverlay and HideOverlay.
        unsafe {
            let set: unsafe extern "C" fn(u64) -> i32 = slot(
                self.overlay,
                if visible {
                    overlay_index::SHOW_OVERLAY
                } else {
                    overlay_index::HIDE_OVERLAY
                },
            );
            set(handle);
        }
    }

    /// Apply one alpha to every overlay the panel is made of.
    ///
    /// The panel and its decorations share a single opacity so a fade moves them
    /// together. The pointer's own alphas are scaled rather than replaced, so a
    /// fully faded-in cursor is exactly as bright as it was designed to be.
    fn set_alpha(&self, alpha: f32) {
        let alpha = alpha.clamp(0.0, 1.0);
        // SAFETY: slot 15 is SetOverlayAlpha(handle, float).
        unsafe {
            let set: unsafe extern "C" fn(u64, f32) -> i32 =
                slot(self.overlay, overlay_index::SET_OVERLAY_ALPHA);
            set(self.handle, alpha);
            if self.border != 0 {
                // The border has its own state-driven opacity, so a fade scales
                // it rather than taking it over.
                set(self.border, alpha * self.feedback_alpha);
            }
            if self.cursor != 0 {
                set(self.cursor, alpha * CURSOR_ALPHA);
            }
            if self.focus != 0 {
                set(self.focus, alpha * FOCUS_ALPHA);
            }
            if self.chrome != 0 {
                // The chrome has its own rest/bright opacity, so the panel fade
                // scales it rather than taking it over.
                set(self.chrome, alpha * self.chrome_alpha.value);
            }
        }
    }

    /// Begin appearing. Called once per new panel.
    fn begin_fade_in(&mut self) {
        self.lifecycle.begin_fade_in();
        // A pinned panel never expires, and that has to be reasserted here
        // because the caller resets the lifecycle before every new panel. Without
        // this, a screenshot arriving while the panel is pinned would silently
        // re-arm the auto-hide and then fade out a panel the user had placed.
        if self.pinned.is_some() {
            self.lifecycle.engage();
        }
        self.set_alpha(0.0);
    }

    /// Begin leaving, unless already on the way out.
    fn begin_fade_out(&mut self) {
        self.lifecycle.begin_fade_out();
    }

    /// Advance the fade one frame. Returns `true` when a fade-out has finished
    /// and the panel should be hidden.
    fn tick_fade(&mut self) -> bool {
        let done = self.lifecycle.tick_fade();
        // On the final frame the lifecycle has already cleared its clock, so
        // `alpha()` reads 1.0; the panel is about to be hidden, and setting full
        // opacity first would show a bright flash.
        self.set_alpha(if done { 0.0 } else { self.lifecycle.alpha() });
        done
    }

    /// Whether the panel is being pointed at or held, which keeps it alive.
    fn attended(&self) -> bool {
        self.pointer.is_some() || self.grabbed_by.is_some()
    }

    /// One tick of the auto-hide timer. Returns `true` when the panel should
    /// begin leaving.
    fn tick_timeout(&mut self) -> bool {
        self.lifecycle.tick_timeout(self.attended())
    }

    /// Show, hide or recolour the feedback border.
    ///
    /// Only the border overlay is touched, so the picture's texture is never
    /// re-uploaded and cannot flash. The border texture is white and the colour
    /// is applied as a tint, so switching states is one cheap call.
    fn set_feedback(&mut self, feedback: Feedback) -> Result<(), String> {
        if self.border == 0 {
            return Ok(());
        }
        self.feedback_alpha = feedback
            .color()
            .map(|(_, _, _, alpha)| alpha)
            .unwrap_or(0.0);
        let Some((red, green, blue, alpha)) = feedback.color() else {
            // Nothing to show: hide the border overlay entirely.
            // SAFETY: slot 42 is HideOverlay(handle).
            unsafe {
                let hide: unsafe extern "C" fn(u64) -> i32 =
                    slot(self.overlay, overlay_index::HIDE_OVERLAY);
                hide(self.border);
            }
            return Ok(());
        };

        // SAFETY: slot 13 is SetOverlayColor(handle, r, g, b).
        let tinted = unsafe {
            let set_color: unsafe extern "C" fn(u64, f32, f32, f32) -> i32 =
                slot(self.overlay, overlay_index::SET_OVERLAY_COLOR);
            set_color(self.border, red, green, blue)
        };
        if tinted != 0 {
            return Err(format!("SetOverlayColor failed with error {tinted}."));
        }
        // SAFETY: slot 15 is SetOverlayAlpha(handle, float).
        unsafe {
            let set_alpha: unsafe extern "C" fn(u64, f32) -> i32 =
                slot(self.overlay, overlay_index::SET_OVERLAY_ALPHA);
            // Scaled by the fade, so a border that appears mid-fade does not pop
            // to full opacity while the rest of the panel is still ramping in.
            set_alpha(self.border, alpha * self.lifecycle.alpha());
        }
        // SAFETY: slot 41 is ShowOverlay(handle).
        let shown = unsafe {
            let show: unsafe extern "C" fn(u64) -> i32 =
                slot(self.overlay, overlay_index::SHOW_OVERLAY);
            show(self.border)
        };
        if shown != 0 {
            return Err(format!("ShowOverlay failed for the border with {shown}."));
        }
        Ok(())
    }

    /// Upload the border texture once, sized and sorted above the panel.
    fn prepare_border(&mut self) -> Result<(), String> {
        if self.border == 0 {
            return Ok(());
        }
        let layer = super::panel::border_layer(self.tex_width, self.tex_height);
        let bytes = to_overlay_bytes(&layer);
        // SAFETY: slot 60 is SetOverlayRaw on the border handle.
        let uploaded = unsafe {
            let set_raw: unsafe extern "C" fn(u64, *const c_void, u32, u32, u32) -> i32 =
                slot(self.overlay, overlay_index::SET_OVERLAY_RAW);
            set_raw(
                self.border,
                bytes.as_ptr() as *const c_void,
                layer.width(),
                layer.height(),
                4,
            )
        };
        if uploaded != 0 {
            return Err(format!(
                "SetOverlayRaw failed for the border with {uploaded}."
            ));
        }
        // Match the panel's size, and sort above it so the border is not hidden
        // behind the picture.
        // SAFETY: slots 21 and 19 are SetOverlayWidthInMeters and SortOrder.
        unsafe {
            let set_width: unsafe extern "C" fn(u64, f32) -> i32 =
                slot(self.overlay, overlay_index::SET_OVERLAY_WIDTH_IN_METERS);
            set_width(self.border, self.width_meters);
            let set_order: unsafe extern "C" fn(u64, u32) -> i32 =
                slot(self.overlay, overlay_index::SET_OVERLAY_SORT_ORDER);
            set_order(self.border, 2);
        }
        // Hidden until a hand comes near.
        // SAFETY: slot 42 is HideOverlay(handle).
        unsafe {
            let hide: unsafe extern "C" fn(u64) -> i32 =
                slot(self.overlay, overlay_index::HIDE_OVERLAY);
            hide(self.border);
        }
        Ok(())
    }

    /// Upload the chrome layer once, sized to the panel.
    ///
    /// Its pixels never change while the panel is up, only its opacity, so this
    /// runs once per panel like [`Self::prepare_border`]. The caller supplies the
    /// bytes because they were rendered off the VR thread.
    fn prepare_chrome(&mut self, width: u32, height: u32, bytes: &[u8]) -> Result<(), String> {
        if self.chrome == 0 || bytes.is_empty() {
            return Ok(());
        }
        // SAFETY: slot 60 is SetOverlayRaw on the chrome handle.
        let uploaded = unsafe {
            let set_raw: unsafe extern "C" fn(u64, *const c_void, u32, u32, u32) -> i32 =
                slot(self.overlay, overlay_index::SET_OVERLAY_RAW);
            set_raw(
                self.chrome,
                bytes.as_ptr() as *const c_void,
                width,
                height,
                4,
            )
        };
        if uploaded != 0 {
            return Err(format!(
                "SetOverlayRaw failed for the chrome with {uploaded}."
            ));
        }
        // Same size as the panel, sorted above it but below the pointer and the
        // border, so the dot and the state frame are never covered by text. It
        // has to be strictly above the panel: the panel's own order is 0, and a
        // tie would let the picture win the depth sort.
        self.size_layer(self.chrome, self.width_meters, 1);
        // A republish replaces the pixels of a panel that is already on screen,
        // so it must not snap the chrome back to rest while the user is pointing
        // at it. Only the initial upload resets the ramp; here the current value
        // is kept and re-applied.
        if !self.chrome_shown {
            self.chrome_alpha = Ramp::new(CHROME_REST_ALPHA);
        }
        self.apply_chrome_alpha();
        self.chrome_shown = true;
        self.set_visible(self.chrome, true);
        Ok(())
    }

    /// Push the current chrome opacity to the overlay.
    ///
    /// Multiplied by the panel's fade so a panel that is still ramping in dims
    /// its chrome with it rather than showing it at full strength over a
    /// half-visible picture.
    fn apply_chrome_alpha(&self) {
        if self.chrome == 0 {
            return;
        }
        // SAFETY: slot 15 is SetOverlayAlpha(handle, float).
        unsafe {
            let set_alpha: unsafe extern "C" fn(u64, f32) -> i32 =
                slot(self.overlay, overlay_index::SET_OVERLAY_ALPHA);
            set_alpha(
                self.chrome,
                self.chrome_alpha.value * self.lifecycle.alpha(),
            );
        }
    }

    /// Advance the chrome opacity towards rest or full, given whether the
    /// pointer is on the panel.
    ///
    /// Called once per frame. The alpha is only pushed when it actually changed,
    /// so a settled caption costs nothing at 90 Hz.
    fn tick_chrome(&mut self, attended: bool) {
        if self.chrome == 0 {
            return;
        }
        let target = if attended {
            CHROME_FOCUS_ALPHA
        } else {
            CHROME_REST_ALPHA
        };
        self.chrome_alpha.aim(target);
        let before = self.chrome_alpha.value;
        self.chrome_alpha
            .advance(FRAME_SECONDS, CHROME_FADE_SECONDS);
        if (self.chrome_alpha.value - before).abs() > f32::EPSILON {
            self.apply_chrome_alpha();
        }
    }

    /// Poses for every tracked device, in standing space.
    ///
    /// Called once per frame and shared by the grab and the pointer, so a single
    /// pose snapshot drives both and they cannot disagree about where a hand is.
    fn poses(&self) -> [Pose; MAX_TRACKED_DEVICES] {
        let mut poses = [Pose::default(); MAX_TRACKED_DEVICES];
        if self.system.is_null() {
            return poses;
        }
        // SAFETY: slot 11 is
        // GetDeviceToAbsoluteTrackingPose(origin, predictedSeconds, poses, count).
        unsafe {
            let get_poses: unsafe extern "C" fn(i32, f32, *mut Pose, u32) -> () = slot(
                self.system,
                system_index::GET_DEVICE_TO_ABSOLUTE_TRACKING_POSE,
            );
            get_poses(
                TRACKING_ORIGIN_STANDING,
                0.0,
                poses.as_mut_ptr(),
                MAX_TRACKED_DEVICES as u32,
            );
        }
        poses
    }

    /// One frame: grab handling, then the pointer.
    ///
    /// Returns the feedback border state and, when the close button was
    /// clicked, a request to dismiss the panel.
    fn tick(&mut self) -> (Feedback, Frame) {
        if self.system.is_null() {
            return (Feedback::None, Frame::Idle);
        }
        // The fade first, so a panel that is still ramping in is already at its
        // correct opacity for this frame's pointer work.
        let faded_out = self.tick_fade();
        if faded_out {
            return (Feedback::None, Frame::Dismiss);
        }

        // Once the panel is leaving it is going away whatever the hands do, so
        // input is ignored and the last feedback is repeated. Repeating it
        // rather than clearing it keeps the border from vanishing a third of a
        // second before the panel it belongs to.
        if self.lifecycle.fade == Fade::Out {
            return (self.last_feedback, Frame::Idle);
        }

        let poses = self.poses();
        let feedback = self.tick_grab(&poses);
        self.last_feedback = feedback;
        let frame = self.tick_pointer(&poses);

        // The chrome follows the pointer: dim while the panel is ignored, full
        // while it is being aimed at. Driven after the pointer so it reacts to
        // this frame's hit rather than the previous one.
        self.tick_chrome(self.pointer.is_some());

        // The close button starts the fade rather than cutting the panel away,
        // so dismissing is the same soft exit as the timeout.
        if frame == Frame::Dismiss {
            // An explicit dismissal also releases the pin: the user asked for
            // this panel to go away, so the next screenshot must not silently
            // reappear fixed to the same spot in the room.
            self.pinned = None;
            self.pin_held = None;
            self.begin_fade_out();
            return (feedback, Frame::Idle);
        }

        // The timeout is checked after input so that pointing at the panel this
        // frame counts as attention for this frame.
        if frame == Frame::Idle && self.tick_timeout() {
            self.begin_fade_out();
            return (feedback, Frame::Idle);
        }
        (feedback, frame)
    }

    /// One frame of grab handling. Returns the feedback state to display.
    ///
    /// Called while the panel is visible. The other hand grabs by pressing grip
    /// while inside the panel's rectangle; while held, the panel follows that
    /// hand by re-deriving its offset from the hand's current pose. Releasing
    /// returns it to the hand it belongs to, at the place it was let go.
    fn tick_grab(&mut self, poses: &[Pose; MAX_TRACKED_DEVICES]) -> Feedback {
        // A pinned panel has no parent device, so it is handled before the
        // parenting logic below, which assumes one exists.
        if self.pinned.is_some() {
            return self.tick_pinned(poses);
        }
        let Some(parent) = self.parent else {
            return Feedback::None;
        };

        // The hand that can grab is whichever tracked controller is not holding
        // the panel.
        let grabber = [CONTROLLER_ROLE_LEFT, CONTROLLER_ROLE_RIGHT]
            .into_iter()
            .filter_map(|role| self.controller_index_for(role))
            .find(|index| *index != parent && *index != HMD_DEVICE_INDEX);

        // Already holding: keep the panel with that hand.
        if let Some(held_by) = self.grabbed_by {
            // A trigger press on the carrying hand pins the panel where it is.
            // This is its own edge, tracked separately from the pointer's
            // trigger: the pointer deliberately belongs to the *free* hand, so
            // it can never report the carrying hand's trigger.
            let pressed = self.trigger_pressed(held_by);
            if self.holder_trigger.update(pressed) {
                let world = self.world_matrix(poses);
                if let Err(detail) = self.pin_at(world, Some(held_by)) {
                    log::warn!("could not pin the panel: {detail}");
                } else {
                    log::info!("panel pinned in place by device {held_by}");
                }
                return Feedback::Pinned;
            }

            if !self.grip_pressed(held_by) {
                // Released: the panel stops following the grabbing hand and
                // goes back to being rooted to the device it belongs to, at the
                // world position it was let go at. Without this it would stay
                // parented to the grabbing hand for good.
                self.grabbed_by = None;
                self.holder_trigger.sync(false);
                let world = self.world_matrix(poses);
                if let Some(home) = self.home {
                    if let Some(home_pose) = poses.get(home as usize).filter(|pose| pose.valid) {
                        let offset = multiply(&inverse(&home_pose.matrix), &world);
                        self.home_offset = offset;
                        let _ = self.anchor(home, offset);
                        log::debug!("panel released back onto device {home}");
                    }
                }
                return Feedback::None;
            }
            let Some(pose) = poses.get(held_by as usize).filter(|pose| pose.valid) else {
                return Feedback::Grabbed;
            };
            // Re-parent to the grabbing hand, preserving the panel's world pose
            // only at the moment of the grab; while dragging, the panel simply
            // keeps its hand-relative offset, so it tracks the hand.
            if parent != held_by {
                let world = multiply(&self.parent_matrix(poses, parent), &self.offset);
                let offset = multiply(&inverse(&pose.matrix), &world);
                self.offset = offset;
                let _ = self.anchor(held_by, offset);
            }
            return Feedback::Grabbed;
        }

        // Not holding: a grip press while the hand is inside the panel's
        // rectangle grabs it. The same test decides the "in range" hint, so the
        // border and the grab agree by construction.
        let Some(grabber) = grabber else {
            return Feedback::None;
        };
        let Some(hand_pose) = poses.get(grabber as usize).filter(|pose| pose.valid) else {
            return Feedback::None;
        };

        // Where is the panel's centre in the world right now?
        let panel_world = multiply(&self.parent_matrix(poses, parent), &self.offset);
        let hand_position = [
            hand_pose.matrix[0][3],
            hand_pose.matrix[1][3],
            hand_pose.matrix[2][3],
        ];
        if !self.bounds().contains(&panel_world, hand_position) {
            return Feedback::None;
        }
        if !self.grip_pressed(grabber) {
            return Feedback::InRange;
        }

        self.grabbed_by = Some(grabber);
        // The trigger may still be held from whatever the hand was doing
        // before, so adopt its current state: pinning is the *next* press, not
        // this one.
        self.holder_trigger.sync(self.trigger_pressed(grabber));
        let offset = multiply(&inverse(&hand_pose.matrix), &panel_world);
        let _ = self.anchor(grabber, offset);
        log::debug!("panel grabbed by device {grabber}");
        Feedback::Grabbed
    }

    /// One frame of grab handling for a panel that is fixed in the play space.
    ///
    /// A pinned panel is its own case because nothing is holding it: both hands
    /// can point at it and click it, and either hand can grab it. Grabbing
    /// re-parents it to that hand and clears the pin, so letting go puts it back
    /// on the hand it belongs to, exactly like a panel that was never pinned.
    fn tick_pinned(&mut self, poses: &[Pose; MAX_TRACKED_DEVICES]) -> Feedback {
        let Some(world) = self.pinned else {
            return Feedback::None;
        };

        // The hand that pinned is still gripping. Wait for it to let go before it
        // can take the panel again, or the pin would be undone on the very next
        // frame.
        let blocked = self.pin_held;
        if let Some(device) = blocked {
            if !self.grip_pressed(device) {
                self.pin_held = None;
            }
        }

        let hands = [CONTROLLER_ROLE_LEFT, CONTROLLER_ROLE_RIGHT]
            .into_iter()
            .filter_map(|role| self.controller_index_for(role))
            .filter_map(|device| {
                let pose = poses.get(device as usize).filter(|pose| pose.valid)?;
                Some((device, pose.matrix, self.grip_pressed(device)))
            });
        let pick = pick_from_pinned(&self.bounds(), &world, blocked, hands);

        let device = match pick {
            Some(PinPick::Grab(device)) => device,
            Some(PinPick::InRange) => return Feedback::InRange,
            None => return Feedback::Pinned,
        };

        let Some(pose) = poses.get(device as usize).filter(|pose| pose.valid) else {
            return Feedback::Pinned;
        };
        // Unpin and latch onto the hand, preserving where the panel currently
        // is: it should not jump into the hand, it should come with it.
        self.pinned = None;
        self.grabbed_by = Some(device);
        self.pin_held = None;
        // Grabbing with the trigger already held must not count as the pin
        // press, or the panel would be re-pinned on the same frame it was
        // picked up.
        self.holder_trigger.sync(self.trigger_pressed(device));
        let offset = multiply(&inverse(&pose.matrix), &world);
        let _ = self.anchor(device, offset);
        log::info!("pinned panel picked up by device {device}");
        Feedback::Grabbed
    }

    /// Remember the texture size and push the matching width to the overlay.
    ///
    /// Does not move the panel. A new screenshot calls this from [`Self::prepare`]
    /// before anchoring; a content update calls it alone so a portrait shot
    /// replacing a landscape one changes shape without snapping back to the hand.
    fn adopt_size(&mut self, width: u32, height: u32) -> Result<(), String> {
        self.tex_width = width.max(1);
        self.tex_height = height.max(1);
        self.width_meters = panel_width_meters(self.tex_width, self.tex_height);
        self.layout = layout::receipt_sized(self.tex_width, self.tex_height);
        self.set_overlay_width(self.handle, self.width_meters)
    }

    /// SAFETY: the caller holds a live overlay table. Slot 21 is
    /// SetOverlayWidthInMeters(handle, float).
    fn set_overlay_width(&self, handle: u64, meters: f32) -> Result<(), String> {
        if handle == 0 {
            return Ok(());
        }
        let sized = unsafe {
            let set_width: unsafe extern "C" fn(u64, f32) -> i32 =
                slot(self.overlay, overlay_index::SET_OVERLAY_WIDTH_IN_METERS);
            set_width(handle, meters)
        };
        if sized != 0 {
            return Err(format!(
                "SetOverlayWidthInMeters failed with error {sized}."
            ));
        }
        Ok(())
    }

    /// The rectangle a hand must be inside to grab the panel.
    ///
    /// Derived from the panel's real size rather than a radius: the long edge
    /// is 0.5 m and the other follows the photo, plus a margin so the edges are
    /// easy to catch. The depth tolerance is deliberately generous — the panel
    /// is drawn *over* the hand, so depth cannot be judged by eye, and a tight
    /// slab leaves the user probing back and forth to find the surface. Anything
    /// within a hand's span of the plane counts, and the visible border tells
    /// them when they are in range.
    fn bounds(&self) -> PanelBounds {
        let height_meters = self.width_meters * self.tex_height as f32 / self.tex_width as f32;
        PanelBounds {
            half_width: self.width_meters / 2.0,
            half_height: height_meters / 2.0,
            margin: 0.04,
            depth: 0.15,
        }
    }

    /// The world matrix of the device the panel is parented to.
    fn parent_matrix(&self, poses: &[Pose; MAX_TRACKED_DEVICES], device: u32) -> Matrix34 {
        poses
            .get(device as usize)
            .filter(|pose| pose.valid)
            .map(|pose| pose.matrix)
            .unwrap_or(IDENTITY)
    }

    /// Where the panel is in the world right now.
    fn world_matrix(&self, poses: &[Pose; MAX_TRACKED_DEVICES]) -> Matrix34 {
        if let Some(world) = self.pinned {
            return world;
        }
        match self.parent {
            Some(parent) => multiply(&self.parent_matrix(poses, parent), &self.offset),
            None => IDENTITY,
        }
    }

    /// Whether `device` currently has its grip button down.
    fn grip_pressed(&self, device: u32) -> bool {
        if self.system.is_null() {
            return false;
        }
        let mut state = ControllerState::default();
        // SAFETY: slot 33 is
        // GetControllerState(device, VRControllerState_t*, uint32 size). The
        // size argument is not optional: without it the runtime reads a garbage
        // length and writes past the struct.
        let ok = unsafe {
            let get_state: unsafe extern "C" fn(u32, *mut ControllerState, u32) -> bool =
                slot(self.system, system_index::GET_CONTROLLER_STATE);
            get_state(
                device,
                &mut state,
                std::mem::size_of::<ControllerState>() as u32,
            )
        };
        ok && state.buttons_pressed & GRIP_BUTTON_MASK != 0
    }

    /// The tracked index for `role`, or `None` when untracked.
    fn controller_index_for(&self, role: i32) -> Option<u32> {
        if self.system.is_null() {
            return None;
        }
        // SAFETY: slot 17 is GetTrackedDeviceIndexForControllerRole(role).
        let index = unsafe {
            let lookup: unsafe extern "C" fn(i32) -> u32 = slot(
                self.system,
                system_index::GET_TRACKED_DEVICE_INDEX_FOR_CONTROLLER_ROLE,
            );
            lookup(role)
        };
        (index != TRACKED_DEVICE_INDEX_INVALID).then_some(index)
    }

    /// The tracked index of a held controller, left first.
    fn controller_index(&self) -> Option<u32> {
        self.controller_index_for(CONTROLLER_ROLE_LEFT)
            .or_else(|| self.controller_index_for(CONTROLLER_ROLE_RIGHT))
    }

    /// Where the panel sits relative to a controller: above the hand, tipped up
    /// towards the eye like a card being read.
    ///
    /// The overlay's visible face is **+Z** in its own frame — confirmed in the
    /// headset, where an HMD-relative panel with identity rotation read
    /// correctly. A controller's +Z points back at the wearer, so identity is
    /// the right starting point and the panel must *not* be turned around. Only
    /// a tilt about X is needed, to bring the face up towards the eye.
    fn hand_transform(&self) -> HmdMatrix34 {
        // A negative rotation about X lifts the panel's face towards the eye.
        // The third column of the rotation is the face normal, (0, -sin, cos),
        // so a positive angle would aim it at the floor.
        let (tilt_sin, tilt_cos) = (-0.35_f32).sin_cos();
        [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, tilt_cos, -tilt_sin, 0.10],
            [0.0, tilt_sin, tilt_cos, -0.05],
        ]
    }

    /// Where the panel sits relative to the eyes when no hand is tracked:
    /// a metre in front of the face.
    fn head_transform(&self) -> HmdMatrix34 {
        [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, -1.2],
        ]
    }

    fn hide(&mut self) {
        // SAFETY: slot 42 is HideOverlay(handle).
        unsafe {
            let hide: unsafe extern "C" fn(u64) -> i32 =
                slot(self.overlay, overlay_index::HIDE_OVERLAY);
            hide(self.handle);
            for layer in panel_layers(self.border, self.cursor, self.focus, self.chrome) {
                if layer != 0 {
                    hide(layer);
                }
            }
        }
        // Everything is now off screen, so the decorations' cached state has to
        // say so: otherwise the next panel would never show them again.
        //
        // `home`, `home_offset`, `parent`, `offset` and `pinned` are
        // deliberately left alone: where the panel was placed is the user's
        // decision, and it has to survive the fade-out so the next screenshot
        // appears in the same spot rather than snapping back to the default
        // hand pose. A pinned panel stays pinned across screenshots.
        self.cursor_shown = false;
        self.focus_shown = false;
        self.chrome_shown = false;
        self.pointer = None;
        self.trigger_down = None;
        self.holder_trigger = TriggerEdge::default();
        // A grab is over when the panel goes away. Leaving it set made the next
        // panel arrive believing a hand still held it, so it snapped to that
        // hand for a frame before the release path put it back.
        self.grabbed_by = None;
        self.pin_held = None;
        self.last_feedback = Feedback::None;
        self.lifecycle.reset();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.hide();
        // SAFETY: slot 2 is DestroyOverlay(handle).
        unsafe {
            let destroy: unsafe extern "C" fn(u64) -> i32 =
                slot(self.overlay, overlay_index::DESTROY_OVERLAY);
            destroy(self.handle);
            for layer in panel_layers(self.border, self.cursor, self.focus, self.chrome) {
                if layer != 0 {
                    destroy(layer);
                }
            }
        }
        // SAFETY: init succeeded for this session, and this is the same thread
        // that called it. `runtime` outlives this call because it is only
        // dropped after the Session.
        unsafe { (self.runtime.shutdown)() };
    }
}

// ---------------------------------------------------------------------------
// The VR thread
// ---------------------------------------------------------------------------

/// How long to wait before retrying init.
///
/// Covers the app starting before SteamVR, and SteamVR restarting underneath it.
/// `HmdNotFound` only comes back when SteamVR was launched without a headset, and
/// a runtime error there requires SteamVR itself to restart, which tears this
/// session down — so the retry is for picking the overlay back up afterwards, not
/// for polling while a headset is merely idle. A couple of seconds is fast enough
/// that the overlay appears shortly after SteamVR does, and slow enough that an
/// idle machine is not spinning.
const RETRY_INTERVAL: Duration = Duration::from_secs(2);

/// How many consecutive reconnect attempts may fail before the overlay gives up.
///
/// A lost session is retried immediately, which is right for SteamVR restarting.
/// A runtime that keeps dying, or a panel that will not upload, would otherwise
/// retry forever; this bounds it so the failure is reported instead.
const MAX_RECOVERIES: u8 = 3;

/// Decide what to do after a session reports itself lost.
///
/// Returns the new consecutive-failure count and whether the overlay should stop
/// rebuilding and report the failure instead. Pure, so the bound can be tested
/// without a headset: the risk here is either giving up on a recoverable loss or
/// retrying a broken runtime forever.
fn after_loss(recoveries: u8) -> (u8, bool) {
    (recoveries.saturating_add(1), recoveries >= MAX_RECOVERIES)
}

/// How often the overlay thread wakes while a panel is visible, so a grab is
/// picked up without a noticeable lag. Only used while something is showing:
/// with no panel the thread blocks on the channel and costs nothing.
const FRAME_INTERVAL: Duration = Duration::from_millis(11);

/// The same interval in seconds, for the per-frame ramps.
const FRAME_SECONDS: f32 = 0.011;

fn run(receiver: Receiver<Command>) {
    // Loaded once and reused across retries, so a headset that is not streaming
    // does not cost a DLL load every two seconds.
    let mut runtime: Option<Arc<Runtime>> = None;
    // The last panel, kept so a session that becomes available later can show
    // something immediately rather than waiting for the next screenshot. The
    // pixmap is retained so the grab-state border can be redrawn in place.
    let mut pending: Option<Shown> = None;
    let mut session: Option<Session> = None;
    // What the panel is currently drawn with, so the border is only re-uploaded
    // when the state actually changes rather than every frame.
    let mut feedback = Feedback::None;
    // Consecutive reconnect attempts that failed to put a panel back up. Reset
    // whenever one actually appears, so a transient loss recovers immediately
    // while a runtime that keeps dying settles instead of thrashing.
    let mut recoveries = 0u8;
    // Whether a panel is actually up on the overlay. Drives the polling
    // decision, so it must reflect reality rather than intent: `pending` holds
    // what we *want* on screen, and a panel that failed to appear leaves this
    // false so the loop blocks on the channel instead of spinning at frame rate.
    let mut showing = false;

    loop {
        // With a session and a visible panel, poll for grabs at frame rate.
        // Otherwise block on the channel, so an idle app costs nothing.
        let mut dismissed = false;
        let mut primary = false;
        let command = match (session.as_mut(), showing) {
            (Some(active), true) => {
                let (now, frame) = active.tick();
                if now != feedback {
                    feedback = now;
                    // Only the border overlay changes, so the picture's texture
                    // is never re-uploaded and cannot flash.
                    if let Err(detail) = active.set_feedback(now) {
                        log::warn!("feedback border update failed: {detail}");
                        active.mark_lost();
                    }
                }
                dismissed = frame == Frame::Dismiss;
                primary = frame == Frame::Primary;
                match receiver.recv_timeout(FRAME_INTERVAL) {
                    Ok(command) => Some(command),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            (Some(_), false) => match receiver.recv() {
                Ok(command) => Some(command),
                Err(_) => break,
            },
            (None, _) => {
                // Once the reconnect budget is spent, stop polling and wait for
                // an explicit command instead. Otherwise a runtime that is not
                // coming back would be re-initialised every two seconds forever,
                // and each attempt spams the log. A new screenshot still gets
                // one attempt of its own, which is why this waits rather than
                // shutting the thread down.
                if recoveries >= MAX_RECOVERIES {
                    match receiver.recv() {
                        Ok(command) => Some(command),
                        Err(_) => break,
                    }
                } else {
                    match receiver.recv_timeout(RETRY_INTERVAL) {
                        Ok(command) => Some(command),
                        Err(mpsc::RecvTimeoutError::Timeout) => None,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            }
        };

        // A click on the panel's close button is the same as the UI hiding it:
        // the panel goes away and the thread stops polling.
        if dismissed {
            if let Some(active) = session.as_mut() {
                active.hide();
            }
            pending = None;
            feedback = Feedback::None;
            showing = false;
            forget();
            log::debug!("panel dismissed from the headset");
        }

        // The action pill needs the database or the filesystem, neither of which
        // this thread may touch, so the click is handed to the app and the panel
        // stays up until the app says what to do with it.
        if primary {
            log::debug!("panel action pill clicked");
            report(Intent::Primary);
        }

        if session.is_none() {
            if runtime.is_none() {
                match Runtime::load() {
                    Ok(loaded) => runtime = Some(Arc::new(loaded)),
                    Err(status) => {
                        // No runtime on this machine: report it and keep waiting,
                        // in case SteamVR is installed while the app runs.
                        set_status(status);
                        if matches!(command, Some(Command::Shutdown)) {
                            break;
                        }
                        continue;
                    }
                }
            }

            // Cloning the Arc ends the borrow of `runtime`, so `session` can hold
            // the runtime for as long as it lives without blocking reassignment.
            if let Some(loaded) = runtime.clone() {
                match loaded.open() {
                    Ok(opened) => {
                        session = Some(opened);
                        set_status(Status::Ready);
                        // Anything requested before the headset appeared is
                        // still wanted.
                        if let Some(shown) = pending.clone() {
                            if let Some(active) = session.as_mut() {
                                // Same split as the `Show` arm: only the size
                                // and the upload decide whether a panel appears.
                                match active.prepare(shown.width, shown.height) {
                                    Ok(()) => {
                                        for (name, prepared) in [
                                            ("feedback border", active.prepare_border()),
                                            ("pointer decorations", active.prepare_pointer()),
                                            (
                                                "chrome layer",
                                                active.prepare_chrome(
                                                    shown.width,
                                                    shown.height,
                                                    &shown.chrome,
                                                ),
                                            ),
                                        ] {
                                            if let Err(detail) = prepared {
                                                log::warn!("{name} unavailable: {detail}");
                                            }
                                        }
                                        // Reconnecting mid-life shows the panel
                                        // again as if it had just arrived, from
                                        // zero alpha so it does not pop in.
                                        active.lifecycle.reset();
                                        active.lifecycle.transient = shown.transient;
                                        active.set_alpha(0.0);
                                        match active.upload(shown.width, shown.height, &shown.bytes)
                                        {
                                            Ok(()) => match active.show_panel() {
                                                Ok(()) => {
                                                    active.begin_fade_in();
                                                    showing = true;
                                                    recoveries = 0;
                                                }
                                                Err(detail) => {
                                                    set_status(Status::Failed { detail })
                                                }
                                            },
                                            Err(detail) => set_status(Status::Failed { detail }),
                                        }
                                    }
                                    Err(detail) => set_status(Status::Failed { detail }),
                                }
                            }
                        }
                    }
                    Err(status) => {
                        // `WaitingForSteamVR` and `WaitingForHeadset` both mean
                        // there is nothing to attach to yet, which is expected
                        // rather than a problem.
                        set_status(status);
                        if matches!(command, Some(Command::Shutdown)) {
                            break;
                        }
                        continue;
                    }
                }
            }
        }

        match command {
            Some(Command::Show(shown)) => {
                // Reset the border state: a new panel starts with no feedback,
                // so the first tick's comparison cannot be stale.
                feedback = Feedback::None;
                let (width, height) = (shown.width, shown.height);
                let (bytes, chrome) = (shown.bytes.clone(), shown.chrome.clone());
                let transient = shown.transient;
                if let Some(active) = session.as_mut() {
                    // Size and anchor once, here, and never again for this
                    // panel: a feedback redraw only replaces pixels.
                    //
                    // Only `prepare` and the upload are allowed to abort a
                    // panel: they are what actually puts pixels on screen. The
                    // decorations are best-effort, and folding them into this
                    // chain made a missing hover ring suppress the photograph
                    // while `pending` kept the loop polling at frame rate.
                    match active.prepare(width, height) {
                        Ok(()) => {
                            for (name, prepared) in [
                                ("feedback border", active.prepare_border()),
                                ("pointer decorations", active.prepare_pointer()),
                                (
                                    "chrome layer",
                                    active.prepare_chrome(width, height, &chrome),
                                ),
                            ] {
                                if let Err(detail) = prepared {
                                    log::warn!("{name} unavailable: {detail}");
                                }
                            }
                            // Start at zero opacity *before* the upload shows
                            // the panel, so it cannot flash at full alpha for
                            // one frame before the fade-in takes hold.
                            active.lifecycle.reset();
                            active.lifecycle.transient = transient;
                            active.set_alpha(0.0);
                            match active.upload(width, height, &bytes) {
                                Ok(()) => match active.show_panel() {
                                    Ok(()) => {
                                        // A new panel always arrives by fading
                                        // in, and only an auto-shown one carries
                                        // a timeout.
                                        active.begin_fade_in();
                                        // Only now is there something on screen
                                        // to poll for; assigning `pending`
                                        // earlier is what spun the loop on a
                                        // panel that never appeared.
                                        pending = Some(shown);
                                        showing = true;
                                        recoveries = 0;
                                    }
                                    Err(detail) => set_status(Status::Failed { detail }),
                                },
                                Err(detail) => set_status(Status::Failed { detail }),
                            }
                        }
                        Err(detail) => set_status(Status::Failed { detail }),
                    }
                } else {
                    // No session yet: keep it for whichever one connects.
                    pending = Some(shown);
                }
            }
            Some(Command::Hide) => {
                if let Some(active) = session.as_mut() {
                    active.hide();
                }
                // Clearing `pending` is what stops the frame-rate polling: with
                // nothing showing there is nothing to grab, and the thread goes
                // back to blocking on the channel.
                pending = None;
                showing = false;
            }
            Some(Command::Update(shown)) => {
                // Deliberately does not call `prepare`: size and anchor stay as
                // they are, so the panel does not jump when only its contents
                // changed. `pending` is replaced so a reconnect replays the new
                // pixels rather than the old ones.
                //
                // Only replace pixels for a panel that is actually up. A
                // republish can land after the panel faded out — the action pill
                // does a slow API fetch and then republishes — and uploading
                // used to show the overlay as a side effect, resurrecting an
                // invisible panel that the loop then polled forever.
                if showing {
                    let (width, height) = (shown.width, shown.height);
                    if let Some(active) = session.as_mut() {
                        if active.tex_width != width || active.tex_height != height {
                            // Same photo usually republishes at the same size.
                            // A different aspect still has to resize the quad
                            // and the border, without re-anchoring.
                            if let Err(detail) = active.adopt_size(width, height) {
                                set_status(Status::Failed { detail });
                            } else if let Err(detail) = active.prepare_border() {
                                log::warn!("feedback border unavailable: {detail}");
                            }
                        }
                        match active.upload(width, height, &shown.bytes) {
                            Ok(()) => {
                                if let Err(detail) =
                                    active.prepare_chrome(width, height, &shown.chrome)
                                {
                                    // The picture is already replaced, so this is
                                    // a degraded caption rather than a failed
                                    // update.
                                    log::warn!("chrome layer unavailable: {detail}");
                                }
                            }
                            Err(detail) => set_status(Status::Failed { detail }),
                        }
                    }
                    pending = Some(shown);
                } else {
                    log::debug!("ignoring a panel update: nothing is on screen");
                }
            }
            Some(Command::Shutdown) => break,
            // Only a timeout tick produces `None`, and that tick's job was to
            // retry the session — which just succeeded. Breaking here would
            // tear down a session the moment it connected, so keep going.
            None => continue,
        }

        // A failed OpenVR call means the runtime behind the session is gone, and
        // every later call on those handles would fail too. Drop it here, on the
        // thread that created it, so the next iteration takes the retry path and
        // rebuilds once SteamVR is back.
        //
        // The retry is bounded: a panel that keeps failing to appear after a
        // rebuild would otherwise re-enter this path every couple of seconds
        // forever. `recoveries` resets whenever a panel actually goes up, so a
        // genuine one-off loss recovers immediately.
        if session.as_ref().is_some_and(|active| active.lost) {
            session = None;
            showing = false;
            feedback = Feedback::None;
            let (next, give_up) = after_loss(recoveries);
            recoveries = next;
            if give_up {
                set_status(Status::Failed {
                    detail: "The SteamVR overlay kept disconnecting.".into(),
                });
            }
            continue;
        }
    }

    // Dropping the session hides and destroys the overlay, then shuts OpenVR
    // down on this same thread. The runtime is dropped afterwards, so no
    // function pointer outlives the library.
    drop(session);
    drop(runtime);
    set_status(Status::WaitingForSteamVR);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_runtime_path_is_read_from_openvrpaths() {
        let text = r#"{
	"config" : 
	[
		"C:\\Program Files (x86)\\Steam\\config"
	],
	"runtime" : 
	[
		"D:\\SteamLibrary\\steamapps\\common\\SteamVR"
	],
	"version" : 1
}"#;
        let parsed = parse_runtime_from_vrpath(text).expect("runtime entry");
        assert_eq!(
            parsed,
            std::path::PathBuf::from(r"D:\SteamLibrary\steamapps\common\SteamVR")
        );
    }

    #[test]
    fn a_vrpath_without_a_runtime_yields_none() {
        assert!(parse_runtime_from_vrpath("{\"version\": 1}").is_none());
        assert!(parse_runtime_from_vrpath("").is_none());
    }

    #[test]
    fn the_runtime_path_survives_a_relative_location() {
        let text = r#"{"runtime" : ["SteamVR"]}"#;
        assert_eq!(
            parse_runtime_from_vrpath(text).unwrap(),
            std::path::PathBuf::from("SteamVR")
        );
    }

    #[test]
    fn status_reports_as_tagged_json() {
        let json = serde_json::to_string(&Status::WaitingForSteamVR).unwrap();
        assert_eq!(json, r#"{"state":"waitingForSteamVR"}"#);

        let json = serde_json::to_string(&Status::WaitingForHeadset).unwrap();
        assert_eq!(json, r#"{"state":"waitingForHeadset"}"#);

        let json = serde_json::to_string(&Status::Unavailable {
            detail: "no dll".into(),
        })
        .unwrap();
        assert!(json.contains("\"state\":\"unavailable\""));
        assert!(json.contains("no dll"));
    }

    /// The overlay must never be the reason SteamVR starts.
    ///
    /// `VRApplication_Overlay` lets `VR_InitInternal` launch `vrserver.exe`, so
    /// initialising as one made merely opening VRCCM bring SteamVR up. The
    /// background type refuses with `NoServerForBackgroundApp` instead, and that
    /// error has to be treated as "waiting" rather than a failure. Both the enum
    /// values and the call site are pinned here, because either one regressing
    /// silently restores the launch.
    #[test]
    fn initialising_never_starts_steamvr() {
        // `EVRApplicationType`: Background is 3, Overlay is 2.
        assert_eq!(VR_APPLICATION_BACKGROUND, 3);
        // 121 is `NoServerForBackgroundApp`; 118 is `SettingsInitFailed`.
        assert_eq!(VR_INIT_ERROR_NO_SERVER_FOR_BACKGROUND_APP, 121);

        let source = include_str!("openvr.rs");
        // Built at run time so this test's own text does not count as a use.
        let overlay_type = concat!("VR_APPLICATION_", "OVERLAY");
        assert!(
            !source.contains(overlay_type),
            "the overlay must not initialise as an overlay application: that starts SteamVR"
        );
        let init = source
            .find("unsafe { init(")
            .expect("the runtime init call is missing");
        assert!(
            source[init..].starts_with("unsafe { init(&mut error, VR_APPLICATION_BACKGROUND)"),
            "VR_InitInternal must be called as a background application"
        );
    }

    #[test]
    fn absent_steamvr_skips_init_and_starting_or_restarting_attempts_it() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "C" fn init(error: *mut i32, application: i32) -> *mut c_void {
            assert_eq!(application, VR_APPLICATION_BACKGROUND);
            CALLS.fetch_add(1, Ordering::SeqCst);
            unsafe { *error = VR_INIT_ERROR_HMD_NOT_FOUND };
            std::ptr::null_mut()
        }

        for _ in 0..3 {
            assert_eq!(initialize_background(init, false), Err(Status::WaitingForSteamVR));
        }
        assert_eq!(CALLS.load(Ordering::SeqCst), 0);
        assert_eq!(initialize_background(init, true), Err(Status::WaitingForHeadset));
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(initialize_background(init, false), Err(Status::WaitingForSteamVR));
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(initialize_background(init, true), Err(Status::WaitingForHeadset));
        assert_eq!(CALLS.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn available_server_preserves_init_success_and_failure_statuses() {
        unsafe extern "C" fn ready(error: *mut i32, _: i32) -> *mut c_void {
            unsafe { *error = VR_INIT_ERROR_NONE };
            std::ptr::dangling_mut::<c_void>()
        }
        unsafe extern "C" fn stopped(error: *mut i32, _: i32) -> *mut c_void {
            unsafe { *error = VR_INIT_ERROR_NO_SERVER_FOR_BACKGROUND_APP };
            std::ptr::null_mut()
        }
        unsafe extern "C" fn failed(error: *mut i32, _: i32) -> *mut c_void {
            unsafe { *error = 118 };
            std::ptr::null_mut()
        }
        assert_eq!(initialize_background(ready, true), Ok(()));
        assert_eq!(initialize_background(stopped, true), Err(Status::WaitingForSteamVR));
        assert_eq!(initialize_background(failed, true), Err(Status::Failed {
            detail: "VR_InitInternal failed with error 118.".into(),
        }));
    }

    #[cfg(windows)]
    #[test]
    fn server_probe_tracks_pipe_creation_busy_state_and_removal() {
        extern "system" {
            fn CreateNamedPipeW(name: *const u16, mode: u32, pipe_mode: u32, instances: u32,
                out_size: u32, in_size: u32, timeout: u32, security: *const c_void) -> *mut c_void;
            fn CreateFileW(name: *const u16, access: u32, share: u32, security: *const c_void,
                creation: u32, flags: u32, template: *mut c_void) -> *mut c_void;
            fn CloseHandle(handle: *mut c_void) -> i32;
        }
        struct Handle(*mut c_void);
        impl Drop for Handle {
            fn drop(&mut self) {
                unsafe { CloseHandle(self.0) };
            }
        }
        let name: Vec<u16> = format!(r"\\.\pipe\vrccm-probe-{}", std::process::id())
            .encode_utf16().chain(Some(0)).collect();
        assert!(!named_pipe_available(&name));
        let server = Handle(unsafe {
            CreateNamedPipeW(name.as_ptr(), 3, 0, 1, 4096, 4096, 0, std::ptr::null())
        });
        assert_ne!(server.0 as isize, -1);
        assert!(named_pipe_available(&name));
        let client = Handle(unsafe {
            CreateFileW(name.as_ptr(), 0xc0000000, 0, std::ptr::null(), 3, 0, std::ptr::null_mut())
        });
        assert_ne!(client.0 as isize, -1);
        assert!(named_pipe_available(&name), "a busy server must still permit initialization");
        drop(client);
        drop(server);
        assert!(!named_pipe_available(&name));
    }

    /// Every overlay drawn over the picture must be placed with the panel.
    /// The chrome is uploaded and sized like a texture, so it is easy to forget
    /// that it is its own overlay. Left out of the placement set it stays at the
    /// world origin and is invisible, while its buttons keep working because the
    /// hit test is geometry rather than anything rendered. That is exactly the
    /// regression this test pins down.
    #[test]
    fn every_panel_layer_is_placed_with_the_panel() {
        let layers = panel_layers(1, 2, 3, 4);
        assert!(
            layers.contains(&4),
            "the chrome must be placed with the panel or it is invisible in VR"
        );
        assert_eq!(layers.len(), 4);
        assert_eq!(panel_layers(0, 0, 0, 0), [0; 4]);
    }

    /// A panel that has been hidden must not be resurrected by an update.
    ///
    /// `upload` used to call `ShowOverlay` as a side effect, so a republish that
    /// landed after the panel faded out — which is exactly what the action pill
    /// does, since adding a world is a slow fetch — made the overlay visible
    /// again at zero opacity, and the loop then polled at frame rate forever for
    /// a panel nobody could see. Visibility is now the caller's decision and
    /// `upload` only replaces pixels, which is checked here by parsing the two
    /// methods: `upload` must not reference `SHOW_OVERLAY`, and `show_panel` must.
    #[test]
    fn uploading_does_not_show_the_panel() {
        let source = include_str!("openvr.rs");
        let body = |name: &str| {
            let start = source
                .find(&format!("fn {name}("))
                .unwrap_or_else(|| panic!("{name} is missing"));
            // Up to the next method or item at the same indentation.
            let rest = &source[start..];
            let end = rest[1..]
                .find("\n    fn ")
                .map(|offset| offset + 1)
                .unwrap_or(rest.len());
            &rest[..end]
        };
        assert!(
            !body("upload").contains("SHOW_OVERLAY"),
            "upload must not show the panel: an update would resurrect a hidden one"
        );
        assert!(
            body("show_panel").contains("SHOW_OVERLAY"),
            "show_panel is where visibility belongs"
        );
    }

    /// A lost session must be dropped so the loop can rebuild it, and the retry
    /// must be bounded so a runtime that keeps dying does not thrash.
    #[test]
    fn a_lost_session_is_rebuilt_a_bounded_number_of_times() {
        // The first losses are recoverable: SteamVR restarting should not be
        // reported as a failure.
        let (count, give_up) = after_loss(0);
        assert_eq!(count, 1);
        assert!(!give_up, "the first loss should be retried, not reported");

        // Walk the whole budget. Only the attempt after the limit gives up, so
        // exactly `MAX_RECOVERIES` rebuilds are attempted.
        let mut recoveries = 0u8;
        let mut rebuilds = 0;
        loop {
            let (next, give_up) = after_loss(recoveries);
            if give_up {
                break;
            }
            rebuilds += 1;
            recoveries = next;
            assert!(rebuilds <= MAX_RECOVERIES as u32, "the retry is unbounded");
        }
        assert_eq!(
            rebuilds, MAX_RECOVERIES as u32,
            "a lost session should be rebuilt {MAX_RECOVERIES} times before giving up"
        );
    }

    #[test]
    fn sending_without_a_thread_is_not_a_panic() {
        // No `spawn` in this test, so the slot is empty.
        assert!(!show(1, 1, vec![0, 0, 0, 0], Vec::new(), false));
        assert!(!hide());
    }

    #[test]
    fn a_portrait_panel_keeps_its_long_edge_at_half_a_metre() {
        assert!((panel_width_meters(1024, 576) - 0.5).abs() < 1e-4);
        // 9:16: width shrinks so the 1024px edge, now vertical, is still 0.5 m.
        let portrait = panel_width_meters(576, 1024);
        let tall = portrait * 1024.0 / 576.0;
        assert!((tall - 0.5).abs() < 1e-4, "portrait height was {tall}");
        assert!(portrait < 0.5);
    }

    /// The pointer must be handed to `Layout::hit` in UV, not pixels. This is
    /// the bug that made the close button inert: `hit` multiplies by the panel
    /// width itself, so a pixel value lands hundreds of pixels off-panel and
    /// every click resolves to `None`.
    #[test]
    fn the_pointer_reaches_the_layout_in_uv() {
        let pointer = Pointer {
            device: 3,
            u: 0.5,
            v: 0.5,
        };
        let (x, y) = pointer.pixels(super::super::WIDTH as f32, super::super::HEIGHT as f32);
        assert!((x - super::super::WIDTH as f32 / 2.0).abs() < 1e-3);
        assert!((y - super::super::HEIGHT as f32 / 2.0).abs() < 1e-3);

        // The centre of the close button, as UV, must resolve to Dismiss. Doing
        // this in pixels is what silently failed.
        let layout = layout::receipt();
        let rect = layout.close;
        let (u, v) = (
            (rect.x + rect.w / 2.0) / super::super::WIDTH as f32,
            (rect.y + rect.h / 2.0) / super::super::HEIGHT as f32,
        );
        assert_eq!(layout.hit(u, v), Some(Action::Dismiss));
        assert_eq!(
            layout.hit(
                u * super::super::WIDTH as f32,
                v * super::super::HEIGHT as f32
            ),
            None,
            "pixel coordinates must not be passed to Layout::hit"
        );
    }

    /// Pinning fires once per trigger press, and never on a trigger that was
    /// already down when the panel was grabbed: a hand that grabs with its
    /// trigger held would otherwise pin the panel on the same frame.
    #[test]
    fn pinning_needs_a_fresh_trigger_press() {
        let mut edge = TriggerEdge::default();

        // Held on the frame the panel is picked up: not a press.
        edge.sync(true);
        assert!(!edge.update(true), "a held trigger must not pin");

        // Released, then pressed: that is the pin.
        assert!(!edge.update(false));
        assert!(edge.update(true), "a fresh press should pin");
        assert!(!edge.update(true), "holding it must not pin again");
        assert!(!edge.update(false), "releasing is not a press");

        // A trigger already down before any sync still produces one edge.
        let mut fresh = TriggerEdge::default();
        assert!(fresh.update(true));
        assert!(!fresh.update(true));
    }

    /// Both hands can take a pinned panel; the nearest gripping hand wins, and a
    /// hand that is merely inside the rectangle only shows the hover hint.
    #[test]
    fn a_pinned_panel_is_picked_up_by_the_nearest_gripping_hand() {
        let bounds = PanelBounds {
            half_width: PANEL_WIDTH_METERS / 2.0,
            half_height: PANEL_HEIGHT_METERS / 2.0,
            margin: 0.04,
            depth: 0.15,
        };
        let panel = translation(0.0, 1.4, -0.6);
        let near = translation(0.05, 1.4, -0.6);
        let far = translation(0.0, 1.45, -0.55);

        // Nothing in reach: no pick, and no hint.
        assert_eq!(
            pick_from_pinned(
                &bounds,
                &panel,
                None,
                [(3, translation(0.0, 0.0, 3.0), true)].into_iter()
            ),
            None
        );

        // In reach without gripping: the hint, but the panel stays put.
        assert_eq!(
            pick_from_pinned(&bounds, &panel, None, [(3, near, false)].into_iter()),
            Some(PinPick::InRange)
        );

        // Both gripping: the closer hand takes it.
        assert_eq!(
            pick_from_pinned(
                &bounds,
                &panel,
                None,
                [(3, far, true), (4, near, true)].into_iter()
            ),
            Some(PinPick::Grab(4))
        );

        // A gripping hand beats a merely hovering one.
        assert_eq!(
            pick_from_pinned(
                &bounds,
                &panel,
                None,
                [(3, near, false), (4, far, true)].into_iter()
            ),
            Some(PinPick::Grab(4))
        );

        // The hand that pinned is ignored until it lets go, so a held grip does
        // not immediately undo the pin.
        assert_eq!(
            pick_from_pinned(&bounds, &panel, Some(4), [(4, near, true)].into_iter()),
            None,
            "the pinning hand must release before it can re-take the panel"
        );
        assert_eq!(
            pick_from_pinned(
                &bounds,
                &panel,
                Some(4),
                [(3, near, true), (4, near, true)].into_iter()
            ),
            Some(PinPick::Grab(3)),
            "the other hand can still take it"
        );
    }

    /// A pinned panel outranks the auto-hide: it was deliberately placed, so it
    /// must not fade away ten seconds later.
    #[test]
    fn pinning_cancels_the_auto_hide() {
        let mut lifecycle = Lifecycle {
            fade: Fade::Shown,
            transient: true,
            ..Lifecycle::default()
        };
        lifecycle.deadline = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        assert!(lifecycle.tick_timeout(false), "unpinned it would expire");

        lifecycle.engage();
        lifecycle.deadline = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        assert!(!lifecycle.tick_timeout(false), "a pinned panel stays");
    }

    /// The ramp must reach its target exactly and then stop, in both directions.
    /// An exponential approach would never quite arrive, leaving the caption a
    /// hair under full opacity for ever and stepping on the last frame.
    #[test]
    fn the_chrome_ramp_reaches_its_target_and_stops() {
        let mut ramp = Ramp::new(0.45);
        ramp.aim(1.0);

        // The rate is a full alpha range per `seconds`, so a tenth of the
        // duration moves 0.1 regardless of the distance to travel.
        assert!((ramp.advance(0.012, 0.12) - 0.55).abs() < 1e-3);
        // Enough time to cover the remaining 0.45 lands exactly on the target.
        assert_eq!(ramp.advance(0.06, 0.12), 1.0);
        // Settled: further frames change nothing, so no alpha is pushed.
        assert_eq!(ramp.advance(0.011, 0.12), 1.0);

        // Reversing from full does not jump: it starts from where it is.
        ramp.aim(0.45);
        let partway = ramp.advance(0.012, 0.12);
        assert!((partway - 0.9).abs() < 1e-3, "got {partway}");
        assert_eq!(ramp.advance(0.06, 0.12), 0.45);
    }

    /// A ramp must never overshoot its target, which would show as a caption
    /// brighter than full or dimmer than rest for a frame.
    #[test]
    fn the_chrome_ramp_does_not_overshoot() {
        let mut ramp = Ramp::new(0.45);
        ramp.aim(1.0);
        // One very long frame: it should land on the target, not past it.
        assert_eq!(ramp.advance(10.0, 0.12), 1.0);
        ramp.aim(0.45);
        assert_eq!(ramp.advance(10.0, 0.12), 0.45);
    }

    /// A zero-duration fade is a snap rather than a division by zero.
    #[test]
    fn a_zero_length_ramp_snaps() {
        let mut ramp = Ramp::new(0.2);
        ramp.aim(0.9);
        assert_eq!(ramp.advance(0.011, 0.0), 0.9);
    }

    /// The chrome must sit dimmer at rest than when pointed at, and both must be
    /// inside the alpha range OpenVR accepts.
    #[test]
    fn the_chrome_sits_back_at_rest() {
        assert!(CHROME_REST_ALPHA < CHROME_FOCUS_ALPHA);
        assert!(CHROME_REST_ALPHA > 0.0 && CHROME_FOCUS_ALPHA <= 1.0);
        // Dim enough to be unobtrusive, bright enough to read a world name.
        assert!(
            (0.35..=0.55).contains(&CHROME_REST_ALPHA),
            "rest alpha {CHROME_REST_ALPHA} is outside the readable-but-quiet band"
        );
    }

    /// The hand the panel is anchored to must never drive the pointer: its own
    /// forward ray passes through the card it is holding, so it would pin the
    /// cursor to the panel and leave no way to aim with the other hand.
    #[test]
    fn the_hand_holding_the_panel_cannot_point() {
        let parent = Some(4);
        assert!(!can_point(4, parent, None), "anchor hand must not point");
        assert!(can_point(5, parent, None), "the free hand must point");
        assert!(
            !can_point(5, parent, Some(5)),
            "a hand dragging the panel must not point"
        );
        assert!(
            !can_point(HMD_DEVICE_INDEX, None, None),
            "the HMD must not point"
        );
    }

    /// The hand transform must keep the panel's visible face towards the
    /// wearer. The face is +Z in overlay space and a controller's +Z points
    /// back at the wearer, so the transformed +Z must stay positive in Z and
    /// only tilt up towards the eye.
    #[test]
    fn the_hand_transform_faces_the_wearer() {
        let (tilt_sin, tilt_cos) = (-0.35_f32).sin_cos();
        let matrix = [
            [1.0, 0.0, 0.0],
            [0.0, tilt_cos, -tilt_sin],
            [0.0, tilt_sin, tilt_cos],
        ];

        // The panel's own face normal, transformed into controller space.
        let normal = [matrix[0][2], matrix[1][2], matrix[2][2]];
        assert!(
            normal[2] > 0.5,
            "panel face should point back towards the wearer, got {normal:?}"
        );
        // A positive X tilt lifts the face towards the eye rather than the floor.
        assert!(
            normal[1] > 0.05,
            "panel should be tilted up towards the eye, got {normal:?}"
        );
    }

    /// A fade is a straight alpha ramp over exactly `FADE_SECONDS`, and it must
    /// interpolate rather than jump: a fade-out caught mid-fade-in has to start
    /// from the current opacity, not from 1.
    #[test]
    fn a_fade_ramps_between_its_endpoints() {
        let mut lifecycle = Lifecycle::default();
        lifecycle.begin_fade_in();
        // Immediately after starting, it is still at the low end.
        assert!(
            lifecycle.alpha() < 0.1,
            "alpha jumped: {}",
            lifecycle.alpha()
        );

        // The interpolation is linear in progress, so half way through the ramp
        // the alpha is half way between the endpoints.
        lifecycle.fade_from = 0.2;
        lifecycle.fade_to = 0.8;
        lifecycle.fade_started = Some(
            std::time::Instant::now() - std::time::Duration::from_secs_f32(FADE_SECONDS / 2.0),
        );
        let midway = lifecycle.alpha();
        assert!((midway - 0.5).abs() < 0.05, "midway alpha was {midway}");

        // A fade-out starts from wherever the panel currently is. The tolerance
        // is loose because the clock advances between the two reads: at this
        // ramp's slope, a debug build's few milliseconds of scheduling jitter
        // moves the alpha by several hundredths.
        lifecycle.begin_fade_out();
        assert!(
            (lifecycle.fade_from - midway).abs() < 0.05,
            "fade-out should ramp from the current alpha {midway}, got {}",
            lifecycle.fade_from
        );
    }

    /// A fade-in only settles once its full duration has elapsed, and settling
    /// is what arms the timeout for a transient panel.
    #[test]
    fn a_fade_in_finishes_and_arms_the_timeout() {
        let mut lifecycle = Lifecycle {
            transient: true,
            ..Lifecycle::default()
        };
        lifecycle.begin_fade_in();
        assert!(!lifecycle.tick_fade(), "a fade-in must not hide the panel");
        assert!(lifecycle.deadline.is_none(), "the timer waits for the fade");

        // Pretend the ramp has elapsed.
        lifecycle.fade_started =
            Some(std::time::Instant::now() - std::time::Duration::from_secs_f32(FADE_SECONDS));
        assert!(!lifecycle.tick_fade(), "finishing a fade-in does not hide");
        assert_eq!(lifecycle.fade, Fade::Shown);
        assert!(
            lifecycle.deadline.is_some(),
            "a settled transient panel should have a deadline"
        );
    }

    /// Only auto-shown panels time out, and any click cancels it permanently.
    #[test]
    fn only_untouched_transient_panels_time_out() {
        let mut lifecycle = Lifecycle {
            fade: Fade::Shown,
            ..Lifecycle::default()
        };

        // A panel the user asked for never expires, however long it is up.
        lifecycle.transient = false;
        lifecycle.deadline = Some(std::time::Instant::now() - std::time::Duration::from_secs(60));
        assert!(
            !lifecycle.tick_timeout(false),
            "a manual panel must not time out"
        );

        // A transient one does, once its deadline passes.
        lifecycle.transient = true;
        lifecycle.deadline = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        assert!(
            lifecycle.tick_timeout(false),
            "an ignored transient panel should go"
        );

        // ...but not if it has been clicked.
        lifecycle.engage();
        lifecycle.deadline = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        assert!(
            !lifecycle.tick_timeout(false),
            "a clicked panel must not time out"
        );
    }

    /// Pointing at the panel or holding it pushes the deadline out, so it cannot
    /// expire while the user is reading it.
    #[test]
    fn attention_postpones_the_timeout() {
        let mut lifecycle = Lifecycle {
            transient: true,
            fade: Fade::Shown,
            ..Lifecycle::default()
        };
        lifecycle.deadline = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));

        assert!(
            !lifecycle.tick_timeout(true),
            "attention must postpone the timeout"
        );
        assert!(
            lifecycle
                .deadline
                .is_some_and(|deadline| deadline > std::time::Instant::now()),
            "the deadline should have been pushed into the future"
        );
    }

    const HAND: Matrix34 = [
        [1.0, 0.0, 0.0, 0.1],
        [0.0, 1.0, 0.0, -0.2],
        [0.0, 0.0, 1.0, -0.4],
    ];
    const HEAD: Matrix34 = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, -1.2],
    ];
    /// A placement the user dragged the panel to, distinct from both defaults.
    const MOVED: Matrix34 = [
        [1.0, 0.0, 0.0, 0.33],
        [0.0, 1.0, 0.0, 0.11],
        [0.0, 0.0, 1.0, -0.7],
    ];

    /// A new panel must appear where the previous one was, not snap back to the
    /// default hand pose. This is the whole point of remembering the home: the
    /// placement is the user's decision and outlives the panel.
    #[test]
    fn a_remembered_controller_home_survives_a_new_panel() {
        let (device, offset) = Session::next_home(Some((4, MOVED)), Some(7), HAND, HEAD);
        assert_eq!(device, 4, "the remembered device should win");
        assert_eq!(offset, MOVED, "the dragged placement should be kept");
    }

    /// The first panel of a session can appear before SteamVR reports a
    /// controller, forcing an HMD anchor. Once a controller exists it should take
    /// over: a receipt welded to the face is worse than a snap-back.
    #[test]
    fn a_controller_takes_over_from_a_head_fallback() {
        let (device, offset) =
            Session::next_home(Some((HMD_DEVICE_INDEX, HEAD)), Some(4), HAND, HEAD);
        assert_eq!(device, 4);
        assert_eq!(offset, HAND);
    }

    /// With no controller at all, the HMD fallback is kept rather than recomputed.
    #[test]
    fn the_head_fallback_persists_while_no_controller_exists() {
        let (device, offset) = Session::next_home(Some((HMD_DEVICE_INDEX, HEAD)), None, HAND, HEAD);
        assert_eq!(device, HMD_DEVICE_INDEX);
        assert_eq!(offset, HEAD);
    }

    /// Nothing remembered yet: the default is a hand if one is tracked, else the HMD.
    #[test]
    fn a_first_panel_falls_back_to_the_default_pose() {
        assert_eq!(Session::next_home(None, Some(5), HAND, HEAD), (5, HAND));
        assert_eq!(
            Session::next_home(None, None, HAND, HEAD),
            (HMD_DEVICE_INDEX, HEAD)
        );
    }
}
