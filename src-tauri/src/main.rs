// A `vrccm://` open starts a second copy of this exe, which hands the URL to
// the running instance and exits. The debug build used to be a console
// program, so Windows allocated a command window for that copy and it flashed
// on every add. The windows subsystem never allocates one. When a parent
// console exists (`tauri dev`), attach to it so logs still land there.
#![windows_subsystem = "windows"]

fn main() {
    #[cfg(windows)]
    attach_parent_console();
    vrccm_lib::run();
}

/// `ATTACH_PARENT_PROCESS`. Fails quietly when the parent has no console,
/// which is the browser case, and creates nothing of its own.
#[cfg(windows)]
fn attach_parent_console() {
    extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
    }
    unsafe {
        AttachConsole(u32::MAX);
    }
}
