//! Turns the desktop's pictures into the encoder's format on the GPU, then
//! copies them to memory: 1.5 bytes a pixel in place of 4, with the copies
//! overlapping. Mesa's Direct3D 12 driver and CUDA cannot share GPU memory
//! here, so a trip through memory is needed.

use anyhow::{Result, bail, ensure};
use std::collections::VecDeque;
use std::ffi::{CStr, c_void};
use std::fs::File;
use std::marker::PhantomData;
use std::mem::transmute;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr::{null, null_mut};
use winarny_sys::gl::*;

/// The compositor draws into these.
const PICTURES: usize = 4;
/// On their way to memory at once.
const COPIES: usize = 2;

const CORNERS: &CStr = c"#version 310 es
void main() {
    vec2 p = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2);
    gl_Position = vec4(p * 2.0 - 1.0, 0, 1);
}
";

/// Each texel written is four bytes of an NV12 picture, BT.709 in studio
/// range: rows of brightness, then half as many rows of colour pairs.
const NV12: &CStr = c"#version 310 es
precision highp float;
precision highp int;
uniform sampler2D picture;
uniform ivec2 size;
out vec4 bytes;
const vec3 weights = vec3(0.2126, 0.7152, 0.0722);
vec3 at(int x, int y) { return texelFetch(picture, min(ivec2(x, y), size - 1), 0).rgb; }
float luma(int x, int y) { return (16.0 + 219.0 * dot(at(x, y), weights)) / 255.0; }
vec2 chroma(int x, int y) {
    vec3 c = (at(x, y) + at(x + 1, y) + at(x, y + 1) + at(x + 1, y + 1)) * 0.25;
    float l = dot(c, weights);
    return (128.0 + 224.0 * vec2((c.b - l) / 1.8556, (c.r - l) / 1.5748)) / 255.0;
}
void main() {
    ivec2 to = ivec2(gl_FragCoord.xy);
    int x = to.x * 4, y = (to.y - size.y) * 2;
    bytes = to.y < size.y ? vec4(luma(x, to.y), luma(x + 1, to.y), luma(x + 2, to.y), luma(x + 3, to.y))
                          : vec4(chroma(x, y), chroma(x + 2, y));
}
";

fn shader(kind: GLenum, source: &CStr) -> Result<GLuint> {
    let (mut ok, mut log) = (0, [0u8; 256]);
    // SAFETY: callers have made a context current; the text is terminated.
    unsafe {
        let s = glCreateShader(kind);
        glShaderSource(s, 1, &source.as_ptr(), null());
        glCompileShader(s);
        glGetShaderiv(s, GL_COMPILE_STATUS, &mut ok);
        if ok != 0 {
            return Ok(s);
        }
        glGetShaderInfoLog(s, log.len() as GLsizei - 1, null_mut(), log.as_mut_ptr().cast());
    }
    let log = CStr::from_bytes_until_nul(&log).unwrap_or_default();
    bail!("shader: {}", log.to_string_lossy());
}

/// What OpenGL and GBM made. Stays on the thread that opens it. Every function
/// here can count on its context being the current one.
struct Gpu {
    gbm: *mut gbm_device,
    display: EGLDisplay,
    context: EGLContext,
    shared: Vec<*mut gbm_bo>,
    pictures: [GLuint; PICTURES],
    buffers: [GLuint; COPIES],
    done: [GLsync; COPIES],
    texels: u32,
    rows: u32,
    /// Closed last.
    _node: File,
}

impl Drop for Gpu {
    fn drop(&mut self) {
        // SAFETY: each was made in `open`, if it isn't null, and is used by
        // nothing else. Deleting the context frees everything made in it.
        unsafe {
            if !self.display.is_null() {
                eglMakeCurrent(self.display, null_mut(), null_mut(), null_mut());
                if !self.context.is_null() {
                    eglDestroyContext(self.display, self.context);
                }
                eglTerminate(self.display);
            }
            for &bo in &self.shared {
                gbm_bo_destroy(bo);
            }
            gbm_device_destroy(self.gbm);
        }
    }
}

impl Gpu {
    fn open(width: u32, height: u32, format: u32) -> Result<Gpu> {
        let node = File::options().read(true).write(true).open("/dev/dri/renderD128");
        let Ok(node) = node else {
            bail!("no /dev/dri/renderD128");
        };
        // SAFETY: the calls are OpenGL's, EGL's and GBM's as their headers
        // declare them, with addresses of locals that outlive each call.
        unsafe {
            let gbm = gbm_create_device(node.as_raw_fd());
            ensure!(!gbm.is_null(), "GBM does not take the graphics device");
            let mut c = Gpu {
                gbm,
                display: null_mut(),
                context: null_mut(),
                shared: Vec::new(),
                pictures: [0; PICTURES],
                buffers: [0; COPIES],
                done: [null_mut(); COPIES],
                texels: width.div_ceil(4),
                rows: height * 3 / 2,
                _node: node,
            };
            c.display = eglGetPlatformDisplay(EGL_PLATFORM_GBM_KHR, gbm.cast(), null());
            let started = !c.display.is_null() && eglInitialize(c.display, null_mut(), null_mut()) != 0;
            ensure!(started, "EGL does not start ({:x})", eglGetError());
            eglBindAPI(EGL_OPENGL_ES_API);
            let want = [EGL_CONTEXT_MAJOR_VERSION, 3, EGL_CONTEXT_MINOR_VERSION, 1, EGL_NONE].map(|n| n as EGLint);
            c.context = eglCreateContext(c.display, null_mut(), null_mut(), want.as_ptr());
            let current = !c.context.is_null() && eglMakeCurrent(c.display, null_mut(), null_mut(), c.context) != 0;
            ensure!(current, "no OpenGL ES 3.1 ({:x})", eglGetError());

            let image_of: PFNEGLCREATEIMAGEKHRPROC = transmute(eglGetProcAddress(c"eglCreateImageKHR".as_ptr()));
            let forget: PFNEGLDESTROYIMAGEKHRPROC = transmute(eglGetProcAddress(c"eglDestroyImageKHR".as_ptr()));
            let using: PFNGLEGLIMAGETARGETTEXTURE2DOESPROC =
                transmute(eglGetProcAddress(c"glEGLImageTargetTexture2DOES".as_ptr()));
            let (Some(image_of), Some(forget), Some(using)) = (image_of, forget, using) else {
                bail!("OpenGL cannot use shared pictures");
            };
            glGenTextures(PICTURES as GLsizei, c.pictures.as_mut_ptr());
            for picture in c.pictures {
                let bo = gbm_bo_create(gbm, width, height, format, GBM_BO_USE_RENDERING);
                ensure!(!bo.is_null(), "no GPU memory for a picture");
                c.shared.push(bo);
                let (fd, stride) = c.share(c.shared.len() - 1)?;
                let about = [
                    (EGL_WIDTH, width as EGLint),
                    (EGL_HEIGHT, height as EGLint),
                    (EGL_LINUX_DRM_FOURCC_EXT, format as EGLint),
                    (EGL_DMA_BUF_PLANE0_FD_EXT, fd.as_raw_fd()),
                    (EGL_DMA_BUF_PLANE0_OFFSET_EXT, 0),
                    (EGL_DMA_BUF_PLANE0_PITCH_EXT, stride as EGLint),
                    (EGL_NONE, 0),
                ]
                .map(|(what, value)| [what as EGLint, value]);
                let about = about.as_flattened().as_ptr();
                let image = image_of(c.display, null_mut(), EGL_LINUX_DMA_BUF_EXT, null_mut(), about);
                ensure!(
                    !image.is_null(),
                    "OpenGL refuses a shared picture ({:x})",
                    eglGetError()
                );
                glBindTexture(GL_TEXTURE_2D, picture);
                using(GL_TEXTURE_2D, image);
                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST as GLint);
                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST as GLint);
                forget(c.display, image);
            }

            let program = glCreateProgram();
            glAttachShader(program, shader(GL_VERTEX_SHADER, CORNERS)?);
            glAttachShader(program, shader(GL_FRAGMENT_SHADER, NV12)?);
            glLinkProgram(program);
            let mut ok = 0;
            glGetProgramiv(program, GL_LINK_STATUS, &mut ok);
            ensure!(ok != 0, "the shaders do not link");
            glUseProgram(program);
            glUniform2i(
                glGetUniformLocation(program, c"size".as_ptr()),
                width as GLint,
                height as GLint,
            );
            let mut vertices = 0;
            glGenVertexArrays(1, &mut vertices);
            glBindVertexArray(vertices);

            let (mut target, mut framebuffer) = (0, 0);
            let (texels, rows) = (c.texels as GLsizei, c.rows as GLsizei);
            glGenTextures(1, &mut target);
            glBindTexture(GL_TEXTURE_2D, target);
            glTexStorage2D(GL_TEXTURE_2D, 1, GL_RGBA8, texels, rows);
            glGenFramebuffers(1, &mut framebuffer);
            glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
            glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, target, 0);
            let complete = glCheckFramebufferStatus(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE;
            ensure!(complete, "nothing to draw the converted picture on");
            glViewport(0, 0, texels, rows);
            glGenBuffers(COPIES as GLsizei, c.buffers.as_mut_ptr());
            for buffer in c.buffers {
                glBindBuffer(GL_PIXEL_PACK_BUFFER, buffer);
                glBufferData(GL_PIXEL_PACK_BUFFER, c.size() as GLsizeiptr, null(), GL_STREAM_READ);
            }
            let e = glGetError();
            ensure!(e == 0, "OpenGL error {e:x}");
            Ok(c)
        }
    }

    fn stride(&self) -> usize {
        self.texels as usize * 4
    }

    fn size(&self) -> usize {
        self.stride() * self.rows as usize
    }

    /// A picture for the compositor to draw into, and the length of its rows.
    fn share(&self, picture: usize) -> Result<(OwnedFd, u32)> {
        let bo = self.shared[picture];
        // SAFETY: the picture is live, and the descriptor is new and ours.
        unsafe {
            let fd = gbm_bo_get_fd(bo);
            ensure!(fd >= 0, "a picture cannot be shared");
            Ok((OwnedFd::from_raw_fd(fd), gbm_bo_get_stride(bo)))
        }
    }

    /// Starts converting a picture and copying it out.
    fn start(&mut self, picture: usize, copy: usize) -> Result<()> {
        // SAFETY: with a buffer bound, the last argument of glReadPixels is a
        // place in it, and `open` made it large enough.
        let e = unsafe {
            glBindTexture(GL_TEXTURE_2D, self.pictures[picture]);
            glDrawArrays(GL_TRIANGLES, 0, 3);
            glBindBuffer(GL_PIXEL_PACK_BUFFER, self.buffers[copy]);
            let (width, height) = (self.texels as GLsizei, self.rows as GLsizei);
            glReadPixels(0, 0, width, height, GL_RGBA, GL_UNSIGNED_BYTE, null_mut());
            self.done[copy] = glFenceSync(GL_SYNC_GPU_COMMANDS_COMPLETE, 0);
            glFlush();
            glGetError()
        };
        ensure!(e == 0, "converting a picture failed ({e:x})");
        Ok(())
    }

    /// Waits for a copy that was started and hands over its bytes.
    fn finish<R>(&mut self, copy: usize, each: impl FnOnce(&[u8]) -> R) -> Result<R> {
        const LONGEST: u64 = 2_000_000_000;
        // SAFETY: the fence was made by `start` and is deleted once. The bytes
        // are mapped until the end of this function, and `size` long.
        unsafe {
            let r = glClientWaitSync(self.done[copy], GL_SYNC_FLUSH_COMMANDS_BIT, LONGEST);
            glDeleteSync(self.done[copy]);
            let arrived = r == GL_ALREADY_SIGNALED || r == GL_CONDITION_SATISFIED;
            ensure!(arrived, "a converted picture never arrived");
            glBindBuffer(GL_PIXEL_PACK_BUFFER, self.buffers[copy]);
            let size = self.size();
            let at: *const c_void = glMapBufferRange(GL_PIXEL_PACK_BUFFER, 0, size as GLsizeiptr, GL_MAP_READ_BIT);
            ensure!(!at.is_null(), "a converted picture cannot be read");
            let result = each(std::slice::from_raw_parts(at.cast(), size));
            glBindBuffer(GL_PIXEL_PACK_BUFFER, self.buffers[copy]);
            glUnmapBuffer(GL_PIXEL_PACK_BUFFER);
            Ok(result)
        }
    }
}

/// Stays on the thread that opened it. `T` goes along with each picture and
/// is dropped once the picture may be drawn into again.
pub struct Converter<T> {
    gpu: Gpu,
    next: usize,
    under_way: VecDeque<(usize, T)>,
    _here: PhantomData<*const ()>,
}

/// NV12 bytes.
pub struct Converted<'a> {
    pub pixels: &'a [u8],
    pub stride: usize,
}

impl<T> Converter<T> {
    /// `format` is a DRM fourcc of the pictures to come.
    pub fn open(width: u32, height: u32, format: u32) -> Result<Converter<T>> {
        ensure!(
            width > 0 && height > 0 && width <= 16384 && height <= 8192 && height.is_multiple_of(2),
            "a desktop of {width}x{height} is not supported"
        );
        let gpu = Gpu::open(width, height, format).map_err(|e| e.context("using the desktop's pictures"))?;
        Ok(Converter {
            gpu,
            next: 0,
            under_way: VecDeque::new(),
            _here: PhantomData,
        })
    }

    /// The pictures to draw into, each with the length of its rows.
    pub fn share(&self) -> Result<Vec<(OwnedFd, u32)>> {
        (0..PICTURES).map(|i| self.gpu.share(i)).collect()
    }

    pub fn has_room(&self) -> bool {
        self.under_way.len() < COPIES
    }

    pub fn is_idle(&self) -> bool {
        self.under_way.is_empty()
    }

    /// Starts converting a picture; there must be room.
    pub fn start(&mut self, picture: usize, with: T) -> Result<()> {
        ensure!(self.has_room() && picture < PICTURES, "no such picture, or no room");
        let copy = self.next;
        self.gpu.start(picture, copy)?;
        self.next = (copy + 1) % COPIES;
        self.under_way.push_back((copy, with));
        Ok(())
    }

    /// Waits for the oldest picture under way and hands it to `each`.
    pub fn finish<R>(&mut self, each: impl FnOnce(Converted<'_>, &T) -> R) -> Result<Option<R>> {
        let Some((copy, with)) = self.under_way.pop_front() else {
            return Ok(None);
        };
        let stride = self.gpu.stride();
        self.gpu
            .finish(copy, |pixels| each(Converted { pixels, stride }, &with))
            .map(Some)
    }
}
