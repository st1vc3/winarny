//! Before Firefox trusts decoded pictures, it opens one in OpenGL. It does so
//! in the process that decodes, though another one will draw them. That
//! process has no GPU here, so its OpenGL is Mesa's software one, which can't
//! open pictures that are on the GPU. This stands in for those: an empty
//! texture of the same kind. Nothing is ever drawn from it. Whether the real
//! ones can be opened is what linux/video/test.c checks.

use std::ffi::{CStr, c_char, c_void};
use std::mem::transmute;
use std::ptr::null_mut;
use std::sync::OnceLock;
use winarny_sys::gl::*;

/// A function of the real libEGL's, or null.
fn find(name: &CStr) -> *mut c_void {
    type Find = unsafe extern "C" fn(*const c_char) -> *mut c_void;
    static NEXT: OnceLock<Option<Find>> = OnceLock::new();
    // SAFETY: the function by this name has this type.
    let next = NEXT.get_or_init(|| unsafe { transmute(libc::dlsym(libc::RTLD_NEXT, c"eglGetProcAddress".as_ptr())) });
    // SAFETY: a terminated name.
    next.map_or(null_mut(), |f| unsafe { f(name.as_ptr()) })
}

/// # Safety
/// `how` has to be null or a list that ends as EGL's do.
unsafe fn stand_in(display: EGLDisplay, mut how: *const EGLint) -> Option<EGLImageKHR> {
    let (mut width, mut height, mut format) = (0, 0, 0);
    // SAFETY: as the caller promises. The functions have the types that go
    // with their names, and get what those need.
    unsafe {
        while !how.is_null() && *how != EGL_NONE as EGLint {
            let value = *how.add(1);
            match *how as u32 {
                EGL_WIDTH => width = value,
                EGL_HEIGHT => height = value,
                EGL_LINUX_DRM_FOURCC_EXT => format = value,
                _ => {}
            }
            how = how.add(2);
        }
        let kind = match &format.to_le_bytes() {
            b"R8  " | b"R16 " => GL_R8,
            b"GR88" | b"GR32" => GL_RG8,
            _ => return None,
        };
        let create = transmute::<*mut c_void, PFNEGLCREATEIMAGEKHRPROC>(find(c"eglCreateImageKHR"))?;
        let generate = transmute::<*mut c_void, PFNGLGENTEXTURESPROC>(find(c"glGenTextures"))?;
        let get = transmute::<*mut c_void, PFNGLGETINTEGERVPROC>(find(c"glGetIntegerv"))?;
        let bind = transmute::<*mut c_void, PFNGLBINDTEXTUREPROC>(find(c"glBindTexture"))?;
        let store = transmute::<*mut c_void, PFNGLTEXSTORAGE2DPROC>(find(c"glTexStorage2D"))?;
        let delete = transmute::<*mut c_void, PFNGLDELETETEXTURESPROC>(find(c"glDeleteTextures"))?;
        let context = eglGetCurrentContext();
        if context.is_null() {
            return None;
        }
        let (mut before, mut texture) = (0, 0);
        get(GL_TEXTURE_BINDING_2D, &mut before);
        generate(1, &mut texture);
        bind(GL_TEXTURE_2D, texture);
        store(GL_TEXTURE_2D, 1, kind, width, height);
        let image = create(
            display,
            context,
            EGL_GL_TEXTURE_2D_KHR,
            texture as usize as EGLClientBuffer,
            std::ptr::null(),
        );
        bind(GL_TEXTURE_2D, before as GLuint);
        delete(1, &texture); // the image keeps what it needs
        Some(image)
    }
}

/// # Safety
/// As for EGL's own.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn eglCreateImageKHR(
    display: EGLDisplay,
    context: EGLContext,
    target: EGLenum,
    buffer: EGLClientBuffer,
    how: *const EGLint,
) -> EGLImageKHR {
    // SAFETY: passes on what the program gave.
    unsafe {
        if target == EGL_LINUX_DMA_BUF_EXT {
            return stand_in(display, how).unwrap_or(null_mut());
        }
        let next = transmute::<*mut c_void, PFNEGLCREATEIMAGEKHRPROC>(find(c"eglCreateImageKHR"));
        next.map_or(null_mut(), |f| f(display, context, target, buffer, how))
    }
}

/// # Safety
/// As for EGL's own.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn eglGetProcAddress(name: *const c_char) -> *mut c_void {
    // SAFETY: a terminated name.
    let name = unsafe { CStr::from_ptr(name) };
    if name == c"eglCreateImageKHR" {
        eglCreateImageKHR as *mut c_void
    } else {
        find(name)
    }
}
