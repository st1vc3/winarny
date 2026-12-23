//! Encodes desktop pictures, or a moving test picture drawn here, with NVIDIA's
//! encoder. `encoder.rs` divides the work among threads.

use anyhow::{Result, anyhow, bail, ensure};
use std::cell::Cell;
use std::ffi::{CStr, c_int, c_uint, c_void};
use std::mem::{transmute_copy, zeroed};
use std::ptr::null_mut;
use winarny_sys::nvenc::*;

/// Frames being worked on at once: one drawn while others encode.
pub const SLOTS: usize = 3;

/// The numbers the driver knows these by. The header has them in a form that
/// can't be converted.
const H264: GUID = guid(
    0x6bc82762,
    0x4e63,
    0x4ca4,
    [0xaa, 0x85, 0x1e, 0x50, 0xf3, 0x21, 0xf6, 0xbf],
);
const HEVC: GUID = guid(
    0x790cdc88,
    0x4522,
    0x4d7b,
    [0x94, 0x25, 0xbd, 0xa9, 0x97, 0x5f, 0x76, 0x03],
);
const PRESET_P1: GUID = guid(
    0xfc0a8d3e,
    0x45f8,
    0x4cf8,
    [0x80, 0xc7, 0x29, 0x88, 0x71, 0x59, 0x0e, 0xbf],
);
const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> GUID {
    GUID {
        Data1: a,
        Data2: b,
        Data3: c,
        Data4: d,
    }
}

/// An address in the GPU's memory.
type Device = u64;

/// CUDA's CUDA_MEMCPY2D.
#[repr(C)]
struct Copy2d {
    src_x: usize,
    src_y: usize,
    src_kind: c_uint,
    src_host: *const c_void,
    src_device: Device,
    src_array: *mut c_void,
    src_pitch: usize,
    dst_x: usize,
    dst_y: usize,
    dst_kind: c_uint,
    dst_host: *mut c_void,
    dst_device: Device,
    dst_array: *mut c_void,
    dst_pitch: usize,
    width: usize,
    height: usize,
}

/// What the pictures are.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Test,
    Noise,
    Desktop,
}

/// A driver library, which stays loaded.
struct Library(*mut c_void);
impl Library {
    fn open(wsl: &CStr, name: &CStr) -> Result<Library> {
        for name in [wsl, name] {
            // SAFETY: a terminated name.
            let at = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW) };
            if !at.is_null() {
                return Ok(Library(at));
            }
        }
        // SAFETY: after a failure this is a terminated string.
        bail!("{}", unsafe { CStr::from_ptr(libc::dlerror()) }.to_string_lossy());
    }

    /// # Safety
    /// `F` has to be the type of the function with that name.
    unsafe fn get<F: Copy>(&self, name: &CStr) -> Result<F> {
        const { assert!(size_of::<F>() == size_of::<*mut c_void>()) };
        // SAFETY: a terminated name; the rest is as the caller promises.
        unsafe {
            let at = libc::dlsym(self.0, name.as_ptr());
            ensure!(!at.is_null(), "no {} in the driver", name.to_string_lossy());
            Ok(transmute_copy(&at))
        }
    }
}

type Alloc = unsafe extern "C" fn(*mut Device, *mut usize, usize, usize, c_uint) -> c_int;
type Create = unsafe extern "C" fn(*mut *mut c_void, c_uint, c_int) -> c_int;
type OnHost = unsafe extern "C" fn(*mut *mut c_void, usize) -> c_int;

struct Cuda {
    sync: unsafe extern "C" fn() -> c_int,
    fill: unsafe extern "C" fn(Device, usize, u8, usize, usize) -> c_int,
    free: unsafe extern "C" fn(Device) -> c_int,
    destroy: unsafe extern "C" fn(*mut c_void) -> c_int,
    make_current: unsafe extern "C" fn(*mut c_void) -> c_int,
    alloc: Alloc,
    alloc_plain: unsafe extern "C" fn(*mut Device, usize) -> c_int,
    alloc_host: OnHost,
    free_host: unsafe extern "C" fn(*mut c_void) -> c_int,
    upload: unsafe extern "C" fn(*const Copy2d, *mut c_void) -> c_int,
    upload_plain: unsafe extern "C" fn(Device, *const c_void, usize) -> c_int,
    copy: unsafe extern "C" fn(Device, Device, usize) -> c_int,
}

#[derive(Clone)]
struct Slot {
    picture: Device,
    /// Memory the GPU can fetch from by itself. Only for a desktop.
    staging: *mut u8,
    registered: NV_ENC_REGISTERED_PTR,
    output: NV_ENC_OUTPUT_PTR,
    /// For the submitting thread only.
    mapped: Cell<NV_ENC_INPUT_PTR>,
    /// For the collecting thread only.
    locked: Cell<bool>,
}

pub struct Encoder {
    cuda: Cuda,
    api: NV_ENCODE_API_FUNCTION_LIST,
    context: *mut c_void,
    session: *mut c_void,
    source: Source,
    slots: Vec<Slot>,
    noise: Device,
    pitch: usize,
    width: u32,
    height: u32,
}
// SAFETY: NVENC lets one thread submit while another collects, and loading
// uses only the slot's own memory. Each of the three is done by one thread, and
// a slot passes between them through channels, so never belongs to two at once.
// `submit`, `load` and `collect` are unsafe to call for that reason.
unsafe impl Send for Encoder {}
unsafe impl Sync for Encoder {}

/// A frame as it left the encoder.
pub struct Encoded<'a> {
    pub data: &'a [u8],
    pub key: bool,
}

fn check(what: &str, status: impl Into<i64>) -> Result<()> {
    let status = status.into();
    ensure!(status == 0, "{what} failed ({status})");
    Ok(())
}

/// Calls one of the encoder's functions, all of which the driver filled in.
macro_rules! nvenc {
    ($e:expr, $name:ident, $($value:expr),*) => {
        match $e.api.$name {
            Some(f) => check(stringify!($name), f($e.session, $($value),*)),
            None => Err(anyhow!("no {} in the driver", stringify!($name))),
        }
    };
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: gives back what `open` got so far, once each, in the order
        // the driver asks for. This may be any thread.
        unsafe {
            (self.cuda.make_current)(self.context);
            if !self.session.is_null() {
                for s in &self.slots {
                    if s.locked.get() {
                        let _ = nvenc!(self, nvEncUnlockBitstream, s.output);
                    }
                    if !s.mapped.get().is_null() {
                        let _ = nvenc!(self, nvEncUnmapInputResource, s.mapped.get());
                    }
                    if !s.registered.is_null() {
                        let _ = nvenc!(self, nvEncUnregisterResource, s.registered);
                    }
                    if !s.output.is_null() {
                        let _ = nvenc!(self, nvEncDestroyBitstreamBuffer, s.output);
                    }
                }
                let _ = nvenc!(self, nvEncDestroyEncoder,);
            }
            if self.noise != 0 {
                (self.cuda.free)(self.noise);
            }
            for s in &self.slots {
                (self.cuda.free)(s.picture);
                if !s.staging.is_null() {
                    (self.cuda.free_host)(s.staging.cast());
                }
            }
            (self.cuda.destroy)(self.context);
        }
    }
}

impl Encoder {
    pub fn open(width: u32, height: u32, fps: u32, bitrate: u32, hevc: bool, source: Source) -> Result<Encoder> {
        let library =
            Library::open(c"/usr/lib/wsl/lib/libcuda.so.1", c"libcuda.so.1").map_err(|e| e.context("CUDA"))?;
        let encoder = Library::open(c"/usr/lib/wsl/lib/libnvidia-encode.so.1", c"libnvidia-encode.so.1")
            .map_err(|e| e.context("NVENC"))?;
        // SAFETY: the types are those of the functions in CUDA's and NVENC's
        // headers. What is passed to them outlives each call, and structs are
        // zeroed, which for theirs means "as usual".
        unsafe {
            let init: unsafe extern "C" fn(c_uint) -> c_int = library.get(c"cuInit")?;
            let device: unsafe extern "C" fn(*mut c_int, c_int) -> c_int = library.get(c"cuDeviceGet")?;
            let create: Create = library.get(c"cuCtxCreate_v2")?;
            let cuda = Cuda {
                sync: library.get(c"cuCtxSynchronize")?,
                fill: library.get(c"cuMemsetD2D8_v2")?,
                free: library.get(c"cuMemFree_v2")?,
                destroy: library.get(c"cuCtxDestroy_v2")?,
                make_current: library.get(c"cuCtxSetCurrent")?,
                alloc: library.get(c"cuMemAllocPitch_v2")?,
                alloc_plain: library.get(c"cuMemAlloc_v2")?,
                alloc_host: library.get(c"cuMemAllocHost_v2")?,
                free_host: library.get(c"cuMemFreeHost")?,
                upload: library.get(c"cuMemcpy2DAsync_v2")?,
                upload_plain: library.get(c"cuMemcpyHtoD_v2")?,
                copy: library.get(c"cuMemcpyDtoD_v2")?,
            };
            let instance: unsafe extern "C" fn(*mut NV_ENCODE_API_FUNCTION_LIST) -> NVENCSTATUS =
                encoder.get(c"NvEncodeAPICreateInstance")?;
            let mut api: NV_ENCODE_API_FUNCTION_LIST = zeroed();
            api.version = NV_ENCODE_API_FUNCTION_LIST_IS;
            check("NvEncodeAPICreateInstance", instance(&mut api))?;

            let (mut number, mut context) = (0, null_mut());
            check("cuInit", init(0))?;
            check("cuDeviceGet", device(&mut number, 0))?;
            check("cuCtxCreate", create(&mut context, 0, number))?;
            let mut e = Encoder {
                cuda,
                api,
                context,
                session: null_mut(),
                source,
                slots: Vec::new(),
                noise: 0,
                pitch: 0,
                width,
                height,
            };
            // NV12: the brightness plane, then a half-height colour plane.
            let rows = height as usize * 3 / 2;
            for _ in 0..SLOTS {
                let mut picture = 0;
                let r = (e.cuda.alloc)(&mut picture, &mut e.pitch, width as usize, rows, 16);
                check("cuMemAllocPitch", r)?;
                e.slots.push(Slot {
                    picture,
                    staging: null_mut(),
                    registered: null_mut(),
                    output: null_mut(),
                    mapped: Cell::new(null_mut()),
                    locked: Cell::new(false),
                });
                if source == Source::Desktop {
                    let mut staging = null_mut();
                    check(
                        "cuMemAllocHost",
                        (e.cuda.alloc_host)(&mut staging, width as usize * rows),
                    )?;
                    e.slots.last_mut().expect("just added").staging = staging.cast();
                }
            }
            if source == Source::Noise {
                // Twice a brightness plane, so each frame can start somewhere else.
                let mut x = 88172645463325252u64;
                let bytes: Vec<u8> = (0..e.pitch * height as usize * 2)
                    .map(|_| {
                        x ^= x << 13;
                        x ^= x >> 7;
                        x ^= x << 17;
                        (16 + (x >> 32) % 220) as u8
                    })
                    .collect();
                check("cuMemAlloc", (e.cuda.alloc_plain)(&mut e.noise, bytes.len()))?;
                check(
                    "cuMemcpyHtoD",
                    (e.cuda.upload_plain)(e.noise, bytes.as_ptr().cast(), bytes.len()),
                )?;
            }
            e.start(fps, bitrate, hevc)?;
            Ok(e)
        }
    }

    /// Opens the encoder itself.
    ///
    /// # Safety
    /// Once, from `open`, for the same reasons.
    unsafe fn start(&mut self, fps: u32, bitrate: u32, hevc: bool) -> Result<()> {
        // SAFETY: as in `open`.
        unsafe {
            let mut open: NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS = zeroed();
            open.version = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_IS;
            open.deviceType = NV_ENC_DEVICE_TYPE_CUDA;
            open.device = self.context;
            open.apiVersion = WINARNY_API_VERSION;
            let f = self
                .api
                .nvEncOpenEncodeSessionEx
                .ok_or_else(|| anyhow!("no encoder in the driver"))?;
            check("nvEncOpenEncodeSessionEx", f(&mut open, &mut self.session))?;

            let codec = if hevc { HEVC } else { H264 };
            let tuning = NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY;
            let mut preset: NV_ENC_PRESET_CONFIG = zeroed();
            preset.version = NV_ENC_PRESET_CONFIG_IS;
            preset.presetCfg.version = NV_ENC_CONFIG_IS;
            nvenc!(
                self,
                nvEncGetEncodePresetConfigEx,
                codec,
                PRESET_P1,
                tuning,
                &mut preset
            )?;
            let c = &mut preset.presetCfg;
            // The connection loses nothing, so one key frame starts the stream.
            c.gopLength = WINARNY_INFINITE;
            c.frameIntervalP = 1;
            c.rcParams.rateControlMode = NV_ENC_PARAMS_RC_CBR;
            c.rcParams.averageBitRate = bitrate;
            c.rcParams.maxBitRate = bitrate;
            c.rcParams.vbvBufferSize = bitrate / fps * 2;
            c.rcParams.vbvInitialDelay = c.rcParams.vbvBufferSize;
            c.rcParams.set_zeroReorderDelay(1);
            let v = if hevc {
                let h = &mut c.encodeCodecConfig.hevcConfig;
                h.idrPeriod = WINARNY_INFINITE;
                h.set_repeatSPSPPS(1);
                &mut h.hevcVUIParameters
            } else {
                let h = &mut c.encodeCodecConfig.h264Config;
                h.idrPeriod = WINARNY_INFINITE;
                h.set_repeatSPSPPS(1);
                h.h264VUIParameters.bitstreamRestrictionFlag = 1; // says no pictures are reordered
                &mut h.h264VUIParameters
            };
            // BT.709 in studio range, which the host converts back from.
            v.videoSignalTypePresentFlag = 1;
            v.videoFormat = NV_ENC_VUI_VIDEO_FORMAT_UNSPECIFIED;
            v.colourDescriptionPresentFlag = 1;
            v.colourPrimaries = NV_ENC_VUI_COLOR_PRIMARIES_BT709;
            v.transferCharacteristics = NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709;
            v.colourMatrix = NV_ENC_VUI_MATRIX_COEFFS_BT709;

            let (width, height) = (self.width, self.height);
            let mut p: NV_ENC_INITIALIZE_PARAMS = zeroed();
            p.version = NV_ENC_INITIALIZE_PARAMS_IS;
            (p.encodeGUID, p.presetGUID, p.tuningInfo) = (codec, PRESET_P1, tuning);
            (p.encodeWidth, p.encodeHeight, p.darWidth, p.darHeight) = (width, height, width, height);
            (p.frameRateNum, p.frameRateDen) = (fps, 1);
            p.enablePTD = 1;
            p.encodeConfig = c;
            nvenc!(self, nvEncInitializeEncoder, &mut p)?;

            for i in 0..SLOTS {
                let mut b: NV_ENC_CREATE_BITSTREAM_BUFFER = zeroed();
                b.version = NV_ENC_CREATE_BITSTREAM_BUFFER_IS;
                nvenc!(self, nvEncCreateBitstreamBuffer, &mut b)?;
                self.slots[i].output = b.bitstreamBuffer;
                let mut r: NV_ENC_REGISTER_RESOURCE = zeroed();
                r.version = NV_ENC_REGISTER_RESOURCE_IS;
                r.resourceType = NV_ENC_INPUT_RESOURCE_TYPE_CUDADEVICEPTR;
                (r.width, r.height, r.pitch) = (width, height, self.pitch as u32);
                r.resourceToRegister = self.slots[i].picture as *mut c_void;
                r.bufferFormat = NV_ENC_BUFFER_FORMAT_NV12;
                r.bufferUsage = NV_ENC_INPUT_IMAGE;
                nvenc!(self, nvEncRegisterResource, &mut r)?;
                self.slots[i].registered = r.registeredResource;
            }
        }
        Ok(())
    }

    fn slot(&self, seq: u64) -> &Slot {
        &self.slots[(seq % SLOTS as u64) as usize]
    }

    /// Fills part of a picture's brightness, as far as it is inside.
    fn luma(&self, to: Device, x: u32, y: u32, w: u32, h: u32, value: u8) -> Result<()> {
        if x >= self.width || y >= self.height {
            return Ok(());
        }
        let (w, h) = (w.min(self.width - x), h.min(self.height - y));
        let at = to + y as u64 * self.pitch as u64 + x as u64;
        // SAFETY: inside the picture, as worked out above.
        check("filling", unsafe {
            (self.cuda.fill)(at, self.pitch, value, w as usize, h as usize)
        })
    }

    /// Sliding bars, drifting tiles, and the frame number as 32 black or white
    /// squares in the top left corner, which the host reads back to check that
    /// what it shows is what was sent.
    fn draw(&self, to: Device, seq: u64) -> Result<()> {
        let plane = self.pitch * self.height as usize;
        let (width, height) = (u64::from(self.width), self.height);
        if self.noise != 0 {
            // A new picture every time: nothing in it can be predicted.
            let from = self.noise + seq.wrapping_mul(7919 * 4099) % plane as u64;
            // SAFETY: the noise is two planes long.
            check("copying", unsafe { (self.cuda.copy)(to, from, plane) })?;
        } else {
            self.luma(to, 0, 0, self.width, height, 50)?;
            for k in 0..8 {
                self.luma(to, ((seq * 8 + k * width / 8) % width) as u32, 0, 48, height, 200)?;
            }
            let mut random = 12345u32;
            for k in 0..60 {
                random = random.wrapping_mul(1103515245).wrapping_add(12345);
                let x = (u64::from(random >> 8) + seq * (1 + k % 7)) % width;
                let (y, size) = (64 + (random >> 16) % height, 24 + k as u32 % 40);
                self.luma(to, x as u32, y, size, size, (30 + random % 200) as u8)?;
            }
        }
        // SAFETY: the colour plane, which begins where brightness ends.
        check("filling", unsafe {
            (self.cuda.fill)(
                to + plane as u64,
                self.pitch,
                128,
                self.width as usize,
                height as usize / 2,
            )
        })?;
        for bit in 0..32 {
            self.luma(to, bit * 16, 0, 16, 16, if seq >> bit & 1 != 0 { 235 } else { 16 })?;
        }
        // SAFETY: only waits.
        check("drawing", unsafe { (self.cuda.sync)() })
    }

    /// Makes the encoder usable on the calling thread.
    pub fn attach(&self) -> Result<()> {
        // SAFETY: the context is live.
        check("attaching to the encoder", unsafe {
            (self.cuda.make_current)(self.context)
        })
    }

    // One thread submits frames and another collects them, both in order. The
    // caller keeps at most SLOTS frames between the two.

    /// Copies a desktop's NV12 pixels to where the GPU can fetch them, for a
    /// `submit` of the same frame. Fetching straight from Direct3D's memory
    /// takes CUDA far longer. Uses only the slot, so another frame can be
    /// submitted meanwhile on another thread.
    ///
    /// # Safety
    /// The source has to be a desktop, and nothing else may use the slot now.
    pub unsafe fn load(&self, seq: u64, pixels: &[u8], stride: usize) {
        let (width, rows) = (self.width as usize, self.height as usize * 3 / 2);
        // SAFETY: that many bytes were made for it, and they are ours alone.
        let to = unsafe { std::slice::from_raw_parts_mut(self.slot(seq).staging, width * rows) };
        if stride == width {
            to.copy_from_slice(&pixels[..width * rows]);
        } else {
            for (to, from) in to.chunks_exact_mut(width).zip(pixels.chunks(stride)) {
                to.copy_from_slice(&from[..width]);
            }
        }
    }

    /// Encodes the loaded picture of a desktop, or draws the test picture and
    /// returns when that was done.
    ///
    /// # Safety
    /// One thread at a time, attached, and nothing else may use the slot now.
    pub unsafe fn submit(&self, seq: u64) -> Result<Option<u64>> {
        let s = self.slot(seq);
        // SAFETY: as in `open`; the slot is ours, as the caller promises.
        unsafe {
            let before = s.mapped.replace(null_mut());
            if !before.is_null() {
                nvenc!(self, nvEncUnmapInputResource, before)?;
            }
            let mut drawn = None;
            if self.source == Source::Desktop {
                const HOST: c_uint = 1;
                const DEVICE: c_uint = 2;
                let c = Copy2d {
                    src_kind: HOST,
                    src_host: s.staging.cast(),
                    src_pitch: self.width as usize,
                    dst_kind: DEVICE,
                    dst_device: s.picture,
                    dst_pitch: self.pitch,
                    width: self.width as usize,
                    height: self.height as usize * 3 / 2,
                    ..zeroed()
                };
                // The encoder's own work on this context comes after it.
                check("uploading", (self.cuda.upload)(&c, null_mut()))?;
            } else {
                self.draw(s.picture, seq)?;
                drawn = Some(crate::encoder::now());
            }
            let mut m: NV_ENC_MAP_INPUT_RESOURCE = zeroed();
            m.version = NV_ENC_MAP_INPUT_RESOURCE_IS;
            m.registeredResource = s.registered;
            nvenc!(self, nvEncMapInputResource, &mut m)?;
            s.mapped.set(m.mappedResource);
            let mut p: NV_ENC_PIC_PARAMS = zeroed();
            p.version = NV_ENC_PIC_PARAMS_IS;
            (p.inputWidth, p.inputHeight, p.inputPitch) = (self.width, self.height, self.pitch as u32);
            (p.inputBuffer, p.bufferFmt) = (m.mappedResource, m.mappedBufferFmt);
            p.outputBitstream = s.output;
            p.pictureStruct = NV_ENC_PIC_STRUCT_FRAME;
            p.inputTimeStamp = seq;
            nvenc!(self, nvEncEncodePicture, &mut p)?;
            Ok(drawn)
        }
    }

    /// Waits for a submitted frame and hands it to `each`.
    ///
    /// # Safety
    /// One thread at a time, attached, once for each frame, in order.
    pub unsafe fn collect<R>(&self, seq: u64, each: impl FnOnce(Encoded<'_>) -> R) -> Result<R> {
        let s = self.slot(seq);
        // SAFETY: as in `open`. The bytes stay until they are unlocked.
        unsafe {
            let mut l: NV_ENC_LOCK_BITSTREAM = zeroed();
            l.version = NV_ENC_LOCK_BITSTREAM_IS;
            l.outputBitstream = s.output;
            nvenc!(self, nvEncLockBitstream, &mut l)?;
            s.locked.set(true);
            let data: *const u8 = l.bitstreamBufferPtr.cast();
            ensure!(!data.is_null(), "the encoder returned nothing");
            let result = each(Encoded {
                data: std::slice::from_raw_parts(data, l.bitstreamSizeInBytes as usize),
                key: l.pictureType == NV_ENC_PIC_TYPE_IDR,
            });
            s.locked.set(false);
            nvenc!(self, nvEncUnlockBitstream, s.output)?;
            Ok(result)
        }
    }
}
