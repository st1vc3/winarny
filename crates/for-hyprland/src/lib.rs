//! Loaded into Hyprland by winarny-session, for three things that Hyprland
//! expects of a graphics device and driver and that WSL's do differently.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::arch::naked_asm;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::mem::{transmute, zeroed};
use std::ptr::null_mut;
use std::sync::OnceLock;
use winarny_sys::gl::{GBM_BO_USE_RENDERING, gbm_bo, gbm_device};

/// The function that this library hides, looked up once.
macro_rules! next {
    ($kind:ty, $name:literal) => {{
        static NEXT: OnceLock<$kind> = OnceLock::new();
        // SAFETY: the function by this name has this type. The program is
        // linked to the library it is in, so it is there.
        *NEXT.get_or_init(|| unsafe {
            let at = libc::dlsym(libc::RTLD_NEXT, $name.as_ptr());
            if at.is_null() {
                libc::abort();
            }
            transmute::<*mut c_void, $kind>(at)
        })
    }};
}

/// Hyprland asks for buffers that a monitor could show directly. On vgem's
/// render node nothing can, so every request fails. Our monitor is headless and
/// nothing is ever shown that way, so ask again for one that is only drawn to.
///
/// # Safety
/// As for GBM's own.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gbm_bo_create(
    gbm: *mut gbm_device,
    width: u32,
    height: u32,
    format: u32,
    flags: u32,
) -> *mut gbm_bo {
    type Create = unsafe extern "C" fn(*mut gbm_device, u32, u32, u32, u32) -> *mut gbm_bo;
    let next = next!(Create, c"gbm_bo_create");
    // SAFETY: passes on what the program gave.
    unsafe {
        let bo = next(gbm, width, height, format, flags);
        if bo.is_null() && flags & GBM_BO_USE_RENDERING != 0 {
            return next(gbm, width, height, format, GBM_BO_USE_RENDERING);
        }
        bo
    }
}

/// Whether an address is in the Hyprland program itself, not in a library.
fn in_program(address: *const c_void) -> bool {
    /// The start of glibc's.
    #[repr(C)]
    struct LinkMap {
        base: usize,
        name: *const c_char,
    }
    unsafe extern "C" {
        fn dladdr1(address: *const c_void, info: *mut libc::Dl_info, extra: *mut *mut c_void, which: c_int) -> c_int;
    }
    const LINK_MAP: c_int = 2; // RTLD_DL_LINKMAP
    let mut map = null_mut();
    // SAFETY: only looks the address up. The map lasts as long as what it is
    // about, which is running.
    unsafe {
        let mut info: libc::Dl_info = zeroed();
        let found = dladdr1(address, &mut info, &mut map, LINK_MAP) != 0 && !map.is_null();
        found && CStr::from_ptr((*map.cast::<LinkMap>()).name).is_empty()
    }
}

/// Before importing a picture another program shares, Hyprland tries it on the
/// graphics device and throws the result away. Memory shared by the Direct3D
/// driver is not vgem's, so that fails, though the driver can import it. Say
/// yes to that trial only; the driver still refuses what it can't import.
///
/// # Safety
/// As for libdrm's own.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "C" fn drmPrimeFDToHandle(device: c_int, fd: c_int, handle: *mut u32) -> c_int {
    // Adds who called, which is what the stack begins with, as the 4th.
    naked_asm!("mov rcx, [rsp]", "jmp {}", sym import)
}
unsafe extern "C" fn import(device: c_int, fd: c_int, handle: *mut u32, caller: *const c_void) -> c_int {
    type Import = unsafe extern "C" fn(c_int, c_int, *mut u32) -> c_int;
    let next = next!(Import, c"drmPrimeFDToHandle");
    // SAFETY: passes on what the program gave.
    unsafe {
        let r = next(device, fd, handle);
        if r != 0 && in_program(caller) {
            *handle = 0; // no real handle is ever 0
            return 0;
        }
        r
    }
}

/// # Safety
/// As for libdrm's own.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn drmCloseBufferHandle(device: c_int, handle: u32) -> c_int {
    type Close = unsafe extern "C" fn(c_int, u32) -> c_int;
    if handle == 0 {
        return 0;
    }
    let next = next!(Close, c"drmCloseBufferHandle");
    // SAFETY: passes on what the program gave.
    unsafe { next(device, handle) }
}

/// After drawing, Hyprland flushes and tells others that the picture is ready.
/// Most drivers then keep them from reading it before the GPU is done. The
/// Direct3D one doesn't, and now and then an old picture was read. So wait.
///
/// # Safety
/// As for OpenGL's own.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "C" fn glFlush() {
    naked_asm!("mov rdi, [rsp]", "jmp {}", sym flush)
}
unsafe extern "C" fn flush(caller: *const c_void) {
    type Flush = unsafe extern "C" fn();
    let (finish, flush) = (next!(Flush, c"glFinish"), next!(Flush, c"glFlush"));
    // SAFETY: called by a program that draws.
    unsafe { if in_program(caller) { finish() } else { flush() } }
}
