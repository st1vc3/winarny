//! Loaded into every program of the desktop by winarny-session, so that they
//! draw and decode video on the GPU. WSL's only graphics device is vgem, which
//! Mesa and Firefox don't expect with a Direct3D driver behind it.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::arch::naked_asm;
use std::ffi::{CStr, CString, c_char, c_int, c_ulong, c_void};
use std::mem::{transmute, zeroed};
use std::sync::OnceLock;
use winarny_sys::gl::{GBM_BO_USE_RENDERING, drmDevicePtr, drmPciDeviceInfo, drmVersionPtr, gbm_bo, gbm_device};

/// The function that this library hides, looked up once.
macro_rules! next {
    ($kind:ty, $name:literal) => {{
        static NEXT: OnceLock<$kind> = OnceLock::new();
        // SAFETY: the function by this name has this type, and is in a library
        // that this one is linked to.
        *NEXT.get_or_init(|| unsafe {
            let at = libc::dlsym(libc::RTLD_NEXT, $name.as_ptr());
            if at.is_null() {
                libc::abort();
            }
            transmute::<*mut c_void, $kind>(at)
        })
    }};
}

/// The file that an address is in.
fn file_of(address: *const c_void) -> Option<&'static CStr> {
    // SAFETY: only looks the address up. The name lasts as long as the
    // library, and those asked about here are never unloaded.
    unsafe {
        let mut info: libc::Dl_info = zeroed();
        let found = libc::dladdr(address, &mut info) != 0 && !info.dli_fname.is_null();
        found.then(|| CStr::from_ptr(info.dli_fname))
    }
}

/// Mesa has no driver by the name of vgem. Windows then get their pictures
/// through ordinary memory, at a fraction of the speed. The one called
/// kms_swrast works, and in spite of its name uses the GPU. Mesa's video
/// decoding does need to hear vgem, so only the part for windows is told this.
/// MESA_LOADER_DRIVER_OVERRIDE would reach both.
///
/// # Safety
/// As for libdrm's own.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "C" fn drmGetVersion(device: c_int) -> drmVersionPtr {
    // Adds who called, which is what the stack begins with, as the 2nd.
    naked_asm!("mov rsi, [rsp]", "jmp {}", sym version)
}
unsafe extern "C" fn version(device: c_int, caller: *const c_void) -> drmVersionPtr {
    type Version = unsafe extern "C" fn(c_int) -> drmVersionPtr;
    let next = next!(Version, c"drmGetVersion");
    // SAFETY: passes on what the program gave. libdrm made the name with
    // malloc, and drmFreeVersion will free the new one.
    unsafe {
        let version = next(device);
        if !version.is_null()
            && !(*version).name.is_null()
            && CStr::from_ptr((*version).name) == c"vgem"
            && file_of(caller).is_some_and(|f| f.to_string_lossy().contains("libEGL_mesa"))
        {
            let name = libc::strdup(c"kms_swrast".as_ptr());
            if !name.is_null() {
                libc::free((*version).name.cast());
                (*version).name = name;
                (*version).name_len = libc::strlen(name) as _;
            }
        }
        version
    }
}

/// As in for-hyprland: buffers for a monitor to show, or laid out line by line,
/// can't be had here. All are read by the same driver, so one that is only
/// drawn to does as well. Firefox needs this for WebGL.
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

/// Firefox tries the GPU in a program of its own, gfxtest, which takes every
/// graphics device to be a PCI one and crashes on vgem. Firefox then does
/// without the GPU. So give gfxtest the numbers of WSL's virtual GPU, which is
/// on the PCI bus.
fn in_gfxtest() -> bool {
    unsafe extern "C" {
        static program_invocation_short_name: *const c_char;
    }
    // SAFETY: glibc sets it before any library's code runs.
    unsafe { CStr::from_ptr(program_invocation_short_name) == c"gfxtest" }
}

type Open = unsafe extern "C" fn(*const c_char, c_int) -> *mut c_void;

/// Our driver, once it is connected to the decoder.
static VIDEO_DRIVER: OnceLock<Option<CString>> = OnceLock::new();
fn video_driver() -> Option<&'static CStr> {
    VIDEO_DRIVER.get()?.as_deref()
}

/// Firefox decodes video in a process that may not touch the graphics device.
/// Just before it gives up the right to open anything, which begins with a call
/// to prctl, connect it to our decoder, a process that has the graphics device
/// but little else; see winarny-video. Firefox's own limits stay as they are.
fn connect_video() -> Option<CString> {
    let this = file_of(connect_video as *const c_void)?.to_bytes();
    let dir = &this[..this.iter().rposition(|&b| b == b'/')?];
    let driver = CString::new([dir, b"/winarny_drv_video.so"].concat()).ok()?;
    let open = next!(Open, c"dlopen");
    // SAFETY: terminated names, and the function by this name has this type.
    // Firefox itself changes its environment at this point too.
    unsafe {
        let library = open(driver.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
        if library.is_null() {
            return None;
        }
        let at = libc::dlsym(library, c"winarny_video_connect".as_ptr());
        let connect = transmute::<*mut c_void, Option<unsafe extern "C" fn() -> c_int>>(at)?;
        if connect() != 0 {
            return None;
        }
        libc::setenv(c"LIBVA_DRIVER_NAME".as_ptr(), c"winarny".as_ptr(), 1);
        libc::setenv(c"GALLIUM_DRIVER".as_ptr(), c"llvmpipe".as_ptr(), 1); // see the driver's egl.rs
    }
    Some(driver)
}

/// In C this takes any number of arguments. On this kind of processor, taking
/// all that there can be comes to the same.
///
/// # Safety
/// As for the C library's own.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn prctl(option: c_int, a: c_ulong, b: c_ulong, c: c_ulong, d: c_ulong) -> c_int {
    type Prctl = unsafe extern "C" fn(c_int, ...) -> c_int;
    let next = next!(Prctl, c"prctl");
    // SAFETY: passes on what the program gave; a name takes up to 16 bytes.
    unsafe {
        if option == libc::PR_SET_NO_NEW_PRIVS && VIDEO_DRIVER.get().is_none() {
            let mut name = [0u8; 17];
            let named = next(libc::PR_GET_NAME, name.as_mut_ptr()) == 0;
            if named && name.starts_with(b"RDD Process\0") {
                // Not within get_or_init: what is opened may end up here again.
                let driver = connect_video();
                let _ = VIDEO_DRIVER.set(driver);
            }
        }
        next(option, a, b, c, d)
    }
}

/// Some programs look functions up in a library they open themselves, and
/// would miss those here. Give them this one, which finds the rest in the
/// libraries it links to.
unsafe extern "C" fn instead_of(file: *const c_char) -> *const c_char {
    if file.is_null() {
        return file;
    }
    // SAFETY: a terminated name.
    let name = unsafe { CStr::from_ptr(file) }.to_bytes();
    let gbm = name == b"libgbm.so.1" || name == b"libdrm.so.2" && in_gfxtest();
    // By the very name it was opened with above, the driver is found without a
    // look at the disk, which Firefox no longer allows at that point.
    // libEGL: see the driver's egl.rs.
    let video = name.ends_with(b"/winarny_drv_video.so") || name == b"libEGL.so.1" || name == b"libEGL.so";
    let other = if gbm {
        file_of(gbm_bo_create as *const c_void)
    } else if video {
        video_driver()
    } else {
        None
    };
    other.map_or(file, CStr::as_ptr)
}
unsafe extern "C" fn next_dlopen() -> Open {
    next!(Open, c"dlopen")
}
/// Where dlopen looks depends on who calls it, so that must not be this. So
/// this ends with a jump, after which the real one returns to the program.
///
/// # Safety
/// As for the C library's own.
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "C" fn dlopen(file: *const c_char, flags: c_int) -> *mut c_void {
    naked_asm!(
        "push rsi", // also aligns the stack for the calls
        "call {instead_of}",
        "push rax",
        "sub rsp, 8",
        "call {next}",
        "add rsp, 8",
        "pop rdi",
        "pop rsi",
        "jmp rax",
        instead_of = sym instead_of,
        next = sym next_dlopen,
    )
}

/// # Safety
/// As for libdrm's own.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn drmGetDevices2(flags: u32, devices: *mut drmDevicePtr, max: c_int) -> c_int {
    type Devices = unsafe extern "C" fn(u32, *mut drmDevicePtr, c_int) -> c_int;
    let next = next!(Devices, c"drmGetDevices2");
    // SAFETY: passes on what the program gave, then looks at as many as were
    // filled in. What they are given lasts, as it is never freed.
    unsafe {
        let n = next(flags, devices, max);
        if !devices.is_null() && in_gfxtest() {
            for i in 0..n.min(max).max(0) as usize {
                let device = *devices.add(i);
                if !device.is_null() && (*device).deviceinfo.pci.is_null() {
                    let mut gpu: drmPciDeviceInfo = zeroed();
                    (gpu.vendor_id, gpu.device_id) = (0x1414, 0x008e);
                    (*device).deviceinfo.pci = Box::leak(Box::new(gpu));
                }
            }
        }
        n
    }
}
