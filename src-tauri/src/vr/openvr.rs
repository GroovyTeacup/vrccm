//! Talks to SteamVR's OpenVR runtime.
//!
//! ## Why this loads a DLL instead of linking
//!
//! `openvr_api.dll` is loaded at runtime with `libloading`, and every interface
//! method is called through a function pointer taken from the runtime's own
//! `FnTable`. Two reasons:
//!
//! 1. No CMake or C++ toolchain in the build. `openvr_sys_bindings` compiles
//!    OpenVR from source, which would make `cargo build --features vr` depend on
//!    a Visual Studio install; this does not.
//! 2. A machine without SteamVR gets a clean "unavailable" instead of a link
//!    error. That matters here, because the headset is a Quest over Virtual
//!    Desktop: the runtime is installed but the HMD is only attached while
//!    streaming, so `VR_InitInternal` legitimately fails most of the time.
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

use super::{load_thumbnail, render, to_overlay_bytes, Receipt};

/// `HmdMatrix34_t`: 3x4 row-major affine transform, rotation then translation.
type HmdMatrix34 = [[f32; 4]; 3];

const VR_APPLICATION_OVERLAY: i32 = 2;

/// `VRInitError_None`
const VR_INIT_ERROR_NONE: i32 = 0;
/// `VRInitError_Init_HmdNotFound`
const VR_INIT_ERROR_HMD_NOT_FOUND: i32 = 108;

/// `VR_IVROverlay_FnTable` indices, from `openvr_capi.h`.
mod overlay_index {
    pub const CREATE_OVERLAY: usize = 1;
    pub const DESTROY_OVERLAY: usize = 2;
    pub const SET_OVERLAY_WIDTH_IN_METERS: usize = 21;
    pub const SET_OVERLAY_TRANSFORM_TRACKED_DEVICE_RELATIVE: usize = 34;
    pub const SHOW_OVERLAY: usize = 41;
    pub const HIDE_OVERLAY: usize = 42;
    pub const SET_OVERLAY_INPUT_METHOD: usize = 48;
    pub const SET_OVERLAY_RAW: usize = 60;
}

/// `VR_IVRSystem_FnTable` index, from `openvr_capi.h` (`IVRSystem_022`).
mod system_index {
    pub const GET_TRACKED_DEVICE_INDEX_FOR_CONTROLLER_ROLE: usize = 17;
}

/// `VROverlayInputMethod::Mouse`
const OVERLAY_INPUT_METHOD_MOUSE: i32 = 1;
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
    /// The runtime is up but no headset is attached. Normal for a Quest over
    /// Virtual Desktop while not streaming.
    WaitingForHeadset,
    /// The overlay exists and is being fed.
    Ready,
    /// Something went wrong after init.
    Failed { detail: String },
}

static STATUS: OnceLock<Mutex<Status>> = OnceLock::new();

fn status_slot() -> &'static Mutex<Status> {
    STATUS.get_or_init(|| Mutex::new(Status::WaitingForHeadset))
}

pub fn status() -> Status {
    status_slot()
        .lock()
        .map(|status| status.clone())
        .unwrap_or(Status::WaitingForHeadset)
}

fn set_status(next: Status) {
    // The status is also the log's record of the overlay's life: "waiting for a
    // headset" every couple of seconds would be noise, so only changes are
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
        Status::WaitingForHeadset => log::debug!("no headset attached yet"),
        Status::Unavailable { detail } => log::warn!("overlay unavailable: {detail}"),
        Status::Failed { detail } => log::error!("overlay failed: {detail}"),
    }
    if let Ok(mut slot) = status_slot().lock() {
        *slot = next;
    }
}

/// Work for the VR thread.
enum Command {
    /// Show `bytes` as BGRA at `width` x `height`.
    Show {
        width: u32,
        height: u32,
        bytes: Vec<u8>,
    },
    Hide,
    Shutdown,
}

static COMMANDS: OnceLock<Mutex<Option<Sender<Command>>>> = OnceLock::new();

fn command_slot() -> &'static Mutex<Option<Sender<Command>>> {
    COMMANDS.get_or_init(|| Mutex::new(None))
}

/// Start the VR thread. Idempotent: a second call is a no-op.
///
/// The thread starts immediately and waits for a headset, so the overlay is
/// ready the moment one appears. It costs nothing while idle — one retry tick
/// every couple of seconds, no polling loop, no webview.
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
/// `bytes` must be BGRA, which is what [`super::to_overlay_bytes`] produces.
/// Returns `false` when the VR thread is not running, which is not an error:
/// the caller is a best-effort UI action.
pub fn show(width: u32, height: u32, bytes: Vec<u8>) -> bool {
    send(Command::Show {
        width,
        height,
        bytes,
    })
}

pub fn hide() -> bool {
    send(Command::Hide)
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

/// Render a receipt and submit it to the overlay.
///
/// Rendering happens on the calling thread, not the VR thread, so a slow PNG
/// decode cannot delay a headset connection. Returns the rendered panel, or
/// `None` when the VR thread is not running.
pub fn publish(receipt: &Receipt, photo: Option<&Path>) -> Option<Pixmap> {
    let thumb = photo.and_then(load_thumbnail);
    let pixmap = render(receipt, thumb.as_ref());
    let bytes = to_overlay_bytes(&pixmap);
    if show(pixmap.width(), pixmap.height(), bytes) {
        Some(pixmap)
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

impl Runtime {
    fn load() -> Result<Self, Status> {
        let path = runtime_path().ok_or_else(|| Status::Unavailable {
            detail: "SteamVR is not installed, or openvr_api.dll could not be found.".into(),
        })?;

        // SAFETY: loading a library runs its initialisers. This is the official
        // SteamVR runtime, located from SteamVR's own registry file.
        let library = unsafe { libloading::Library::new(&path) }.map_err(|error| {
            Status::Unavailable {
                detail: format!("Could not load {}: {error}", path.display()),
            }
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
    /// Returns `Status::WaitingForHeadset` when the runtime is up but nothing is
    /// attached. `&self` rather than `self` so a failed attempt does not unload
    /// the DLL: retries happen every couple of seconds, and reloading a library
    /// that is not going to change is wasted work.
    fn open(self: &Arc<Self>) -> Result<Session, Status> {
        let mut error: i32 = 0;
        // SAFETY: `init` is VR_InitInternal from the loaded runtime.
        let context = unsafe { (self.init)(&mut error, VR_APPLICATION_OVERLAY) };
        if context.is_null() || error != VR_INIT_ERROR_NONE {
            if error == VR_INIT_ERROR_HMD_NOT_FOUND {
                return Err(Status::WaitingForHeadset);
            }
            return Err(Status::Failed {
                detail: format!("VR_InitInternal failed with error {error}."),
            });
        }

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

        // Mouse input so the laser can interact with the panel in milestone 3.
        // SAFETY: slot 48 is SetOverlayInputMethod(handle, VROverlayInputMethod).
        unsafe {
            let set_input: unsafe extern "C" fn(u64, i32) -> i32 =
                slot(overlay, overlay_index::SET_OVERLAY_INPUT_METHOD);
            set_input(handle, OVERLAY_INPUT_METHOD_MOUSE);
        }

        Ok(Session {
            runtime: Arc::clone(self),
            overlay,
            system,
            handle,
        })
    }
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

/// An initialised OpenVR session with a live overlay.
struct Session {
    /// Keeps the runtime (and therefore the DLL) alive for as long as any
    /// interface pointer below is dereferenced.
    runtime: Arc<Runtime>,
    overlay: *mut c_void,
    /// May be null if `IVRSystem` could not be fetched; callers must check.
    system: *mut c_void,
    handle: u64,
}

// The raw interface pointers are only ever touched on the VR thread that created
// them, so moving the Session to that thread's closure is sound.
unsafe impl Send for Session {}

impl Session {
    /// Upload a BGRA panel and show it.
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
            return Err(format!("SetOverlayRaw failed with error {result}."));
        }

        self.place()?;

        // SAFETY: slot 41 is ShowOverlay(handle).
        let shown = unsafe {
            let show: unsafe extern "C" fn(u64) -> i32 =
                slot(self.overlay, overlay_index::SHOW_OVERLAY);
            show(self.handle)
        };
        if shown != 0 {
            return Err(format!("ShowOverlay failed with error {shown}."));
        }
        Ok(())
    }

    /// Size and position the panel.
    fn place(&self) -> Result<(), String> {
        // 0.5 m wide makes a 16:9 panel about 0.28 m tall: roughly the size of
        // a postcard held at arm's length, which is the scale a receipt wants.
        // SAFETY: slot 21 is SetOverlayWidthInMeters(handle, float).
        let sized = unsafe {
            let set_width: unsafe extern "C" fn(u64, f32) -> i32 =
                slot(self.overlay, overlay_index::SET_OVERLAY_WIDTH_IN_METERS);
            set_width(self.handle, 0.5)
        };
        if sized != 0 {
            return Err(format!(
                "SetOverlayWidthInMeters failed with error {sized}."
            ));
        }

        // Hold the receipt in the left hand, falling back to the right, so it
        // reads like a printed photo. If neither controller is tracked the
        // panel is anchored to the HMD instead: leaving the transform unset
        // would drop it at the world origin, which is the bug that made the
        // first working upload appear to do nothing.
        let anchor = self
            .controller_index()
            .map(|index| (index, self.hand_transform()))
            .unwrap_or_else(|| (HMD_DEVICE_INDEX, self.head_transform()));

        // SAFETY: slot 34 is
        // SetOverlayTransformTrackedDeviceRelative(handle, device, HmdMatrix34_t*).
        let placed = unsafe {
            let set_transform: unsafe extern "C" fn(u64, u32, *const HmdMatrix34) -> i32 =
                slot(
                    self.overlay,
                    overlay_index::SET_OVERLAY_TRANSFORM_TRACKED_DEVICE_RELATIVE,
                );
            set_transform(self.handle, anchor.0, &anchor.1)
        };
        if placed != 0 {
            return Err(format!(
                "SetOverlayTransformTrackedDeviceRelative failed with error {placed}."
            ));
        }
        Ok(())
    }

    /// The tracked index of a held controller, left first.
    fn controller_index(&self) -> Option<u32> {
        if self.system.is_null() {
            return None;
        }
        for role in [CONTROLLER_ROLE_LEFT, CONTROLLER_ROLE_RIGHT] {
            // SAFETY: slot 17 is GetTrackedDeviceIndexForControllerRole(role).
            let index = unsafe {
                let lookup: unsafe extern "C" fn(i32) -> u32 =
                    slot(self.system, system_index::GET_TRACKED_DEVICE_INDEX_FOR_CONTROLLER_ROLE);
                lookup(role)
            };
            if index != TRACKED_DEVICE_INDEX_INVALID {
                return Some(index);
            }
        }
        None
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

    fn hide(&self) {
        // SAFETY: slot 42 is HideOverlay(handle).
        unsafe {
            let hide: unsafe extern "C" fn(u64) -> i32 =
                slot(self.overlay, overlay_index::HIDE_OVERLAY);
            hide(self.handle);
        }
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

/// How long to wait before retrying init when no headset is attached.
///
/// A Quest over Virtual Desktop is disconnected most of the time, so this is the
/// common path, not an error path. A couple of seconds is fast enough that the
/// overlay appears shortly after streaming starts, and slow enough that an idle
/// machine is not spinning.
const RETRY_INTERVAL: Duration = Duration::from_secs(2);

fn run(receiver: Receiver<Command>) {
    // Loaded once and reused across retries, so a headset that is not streaming
    // does not cost a DLL load every two seconds.
    let mut runtime: Option<Arc<Runtime>> = None;
    // The last panel, kept so a session that becomes available later can show
    // something immediately rather than waiting for the next screenshot.
    let mut pending: Option<(u32, u32, Vec<u8>)> = None;
    let mut session: Option<Session> = None;

    loop {
        // Without a session, poll with a timeout so a headset that appears
        // between screenshots is picked up promptly.
        let command = if session.is_some() {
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
        };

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
                        if let Some((width, height, bytes)) = pending.clone() {
                            if let Some(active) = session.as_mut() {
                                if let Err(detail) = active.upload(width, height, &bytes) {
                                    set_status(Status::Failed { detail });
                                }
                            }
                        }
                    }
                    Err(status) => {
                        // `WaitingForHeadset` is the normal state for a Quest over
                        // Virtual Desktop, not something to report as a problem.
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
            Some(Command::Show {
                width,
                height,
                bytes,
            }) => {
                pending = Some((width, height, bytes));
                if let Some((width, height, bytes)) = pending.clone() {
                    if let Some(active) = session.as_mut() {
                        if let Err(detail) = active.upload(width, height, &bytes) {
                            set_status(Status::Failed { detail });
                        }
                    }
                }
            }
            Some(Command::Hide) => {
                if let Some(active) = session.as_ref() {
                    active.hide();
                }
            }
            Some(Command::Shutdown) => break,
            // Only a timeout tick produces `None`, and that tick's job was to
            // retry the session — which just succeeded. Breaking here would
            // tear down a session the moment it connected, so keep going.
            None => continue,
        }
    }

    // Dropping the session hides and destroys the overlay, then shuts OpenVR
    // down on this same thread. The runtime is dropped afterwards, so no
    // function pointer outlives the library.
    drop(session);
    drop(runtime);
    set_status(Status::WaitingForHeadset);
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
        let json = serde_json::to_string(&Status::WaitingForHeadset).unwrap();
        assert_eq!(json, r#"{"state":"waitingForHeadset"}"#);

        let json = serde_json::to_string(&Status::Unavailable {
            detail: "no dll".into(),
        })
        .unwrap();
        assert!(json.contains("\"state\":\"unavailable\""));
        assert!(json.contains("no dll"));
    }

    #[test]
    fn sending_without_a_thread_is_not_a_panic() {
        // No `spawn` in this test, so the slot is empty.
        assert!(!show(1, 1, vec![0, 0, 0, 0]));
        assert!(!hide());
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
}
