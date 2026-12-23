//! The process that has the GPU. Every program gets one of its own. One is
//! always kept ready, as getting ready takes seconds.

use crate::check::{Checked, Job, Kind, Size, find_codec};
use crate::direct3d::{self, Device, Held, Shared, take_new_picture};
use crate::lock;
use crate::protocol::{
    Head, MOST_BYTES, Part, Plain, address, bytes, list, op, padded, receive_all, receive_with, send_all, send_with,
    zero,
};
use std::collections::HashMap;
use std::ffi::CStr;
use std::io::{Error, Result};
use std::os::fd::{AsRawFd, IntoRawFd, OwnedFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::ptr::null_mut;
use winarny_sys::va::*;

const MOST_PROGRAMS: usize = 8;
const MOST_SURFACES: usize = 512;
const MOST_CONTEXTS: usize = 32;
const LARGEST: u32 = 8192;

type Answer<T> = std::result::Result<T, VAStatus>;
const INVALID: VAStatus = VA_STATUS_ERROR_INVALID_PARAMETER as VAStatus;
const TOO_MANY: VAStatus = VA_STATUS_ERROR_MAX_NUM_EXCEEDED as VAStatus;
const NO_SURFACE: VAStatus = VA_STATUS_ERROR_INVALID_SURFACE as VAStatus;
const NO_CONFIG: VAStatus = VA_STATUS_ERROR_INVALID_CONFIG as VAStatus;

fn done(status: VAStatus) -> Answer<()> {
    if status == 0 { Ok(()) } else { Err(status) }
}

struct Context {
    profile: VAProfile,
    size: Size,
}

/// Other programs can't open the texture a picture is decoded to. Even if it
/// were shared, OpenGL couldn't take one with brightness and colour in it. So
/// it is copied, on the GPU, to two more.
struct Surface {
    kind: Kind,
    picture: Option<Held>,
    planes: Option<[Shared; 2]>,
}

/// What a program has made. Mesa's own lists have more in them, and it trusts
/// the numbers it is given, so only those that are here get to it.
struct Decoder {
    display: VADisplay,
    device: Device,
    configs: HashMap<VAConfigID, VAProfile>,
    contexts: HashMap<VAContextID, Context>,
    surfaces: HashMap<VASurfaceID, Surface>,
}

impl Decoder {
    fn open() -> Result<Decoder> {
        // The real driver, whatever the programs were told to use.
        // SAFETY: there are no other threads yet.
        unsafe {
            std::env::set_var("LIBVA_DRIVER_NAME", "d3d12");
            std::env::remove_var("LIBVA_DRIVERS_PATH");
            std::env::set_var("MESA_SHADER_CACHE_DISABLE", "true");
        }
        let gpu = std::env::var("MESA_D3D12_DEFAULT_ADAPTER_NAME").unwrap_or_default();
        let card = std::fs::File::options()
            .read(true)
            .write(true)
            .open("/dev/dri/renderD128")?;
        let (mut major, mut minor) = (0, 0);
        // SAFETY: the device stays open, as nothing closes it from here on.
        let display = unsafe {
            let display = vaGetDisplayDRM(card.into_raw_fd());
            if display.is_null() || vaInitialize(display, &mut major, &mut minor) != 0 {
                return Err(Error::other("no video decoding"));
            }
            display
        };
        let device = Device::open(&gpu)?;
        device.watch_mesa()?;
        Ok(Decoder {
            display,
            device,
            configs: HashMap::new(),
            contexts: HashMap::new(),
            surfaces: HashMap::new(),
        })
    }

    fn create_surfaces(&mut self, size: Size, count: u32, fourcc: u32) -> Answer<Vec<VASurfaceID>> {
        let ten = fourcc == VA_FOURCC_P010;
        let allowed = |n| (1..=LARGEST).contains(&n);
        if !allowed(size.width)
            || !allowed(size.height)
            || count == 0
            || count as usize > MOST_SURFACES
            || (!ten && fourcc != VA_FOURCC_NV12)
        {
            return Err(INVALID);
        }
        if self.surfaces.len() + count as usize > MOST_SURFACES {
            return Err(TOO_MANY);
        }
        let mut how: VASurfaceAttrib = zero();
        how.type_ = VASurfaceAttribPixelFormat;
        how.flags = VA_SURFACE_ATTRIB_SETTABLE;
        how.value.type_ = VAGenericValueTypeInteger;
        how.value.value.i = fourcc as i32;
        let format = if ten {
            VA_RT_FORMAT_YUV420_10
        } else {
            VA_RT_FORMAT_YUV420
        };
        let mut ids = vec![0; count as usize];
        // SAFETY: room for as many numbers as are asked for.
        done(unsafe {
            vaCreateSurfaces(
                self.display,
                format,
                size.width,
                size.height,
                ids.as_mut_ptr(),
                count,
                &mut how,
                1,
            )
        })?;
        let even = Size {
            width: size.width.next_multiple_of(2),
            height: size.height.next_multiple_of(2),
        };
        for &id in &ids {
            // Mesa makes the texture when it is first needed, which this does.
            take_new_picture();
            // SAFETY: a surface that was just made, and a struct to fill.
            unsafe {
                let mut image: VAImage = std::mem::zeroed();
                if vaDeriveImage(self.display, id, &mut image) == 0 {
                    vaDestroyImage(self.display, image.image_id);
                }
            }
            let kind = Kind { size: even, fourcc };
            let surface = Surface {
                kind,
                picture: take_new_picture(),
                planes: None,
            };
            self.surfaces.insert(id, surface);
        }
        Ok(ids)
    }

    fn destroy_surface(&mut self, mut id: VASurfaceID) -> Answer<()> {
        self.surfaces.remove(&id).ok_or(NO_SURFACE)?;
        // SAFETY: one that exists, and once.
        done(unsafe { vaDestroySurfaces(self.display, &mut id, 1) })
    }

    fn create_context(
        &mut self,
        config: VAConfigID,
        size: Size,
        flag: u32,
        mut targets: Vec<VASurfaceID>,
    ) -> Answer<VAContextID> {
        let profile = *self.configs.get(&config).ok_or(NO_CONFIG)?;
        let allowed = |n| (1..=LARGEST).contains(&n);
        if targets.len() > MOST_SURFACES || !allowed(size.width) || !allowed(size.height) {
            return Err(INVALID);
        }
        if !targets.iter().all(|id| self.surfaces.contains_key(id)) {
            return Err(NO_SURFACE);
        }
        if self.contexts.len() >= MOST_CONTEXTS {
            return Err(TOO_MANY);
        }
        let (width, height) = (size.width as i32, size.height as i32);
        let (flag, mut id) = ((flag & VA_PROGRESSIVE) as i32, 0);
        // SAFETY: a config and surfaces that exist.
        done(unsafe {
            vaCreateContext(
                self.display,
                config,
                width,
                height,
                flag,
                targets.as_mut_ptr(),
                targets.len() as i32,
                &mut id,
            )
        })?;
        self.contexts.insert(id, Context { profile, size });
        Ok(id)
    }

    fn picture(&mut self, context: VAContextID, target: VASurfaceID, data: &mut [u8]) -> Answer<()> {
        let c = self.contexts.get(&context).ok_or(NO_SURFACE)?;
        if !self.surfaces.contains_key(&target) {
            return Err(NO_SURFACE);
        }
        let surfaces = |id| self.surfaces.get(&id).map(|s| s.kind);
        let job = Job {
            profile: c.profile,
            context: c.size,
            target,
            surfaces: &surfaces,
        };
        let parts = job.check(data).ok_or(INVALID)?;
        take_new_picture();
        let result = self.decode(context, target, &parts, data);
        if let (Some(new), Some(s)) = (take_new_picture(), self.surfaces.get_mut(&target)) {
            s.picture = Some(new); // in place of the first one
        }
        result
    }

    fn decode(&self, context: VAContextID, target: VASurfaceID, parts: &[Checked], data: &mut [u8]) -> Answer<()> {
        let mut ids = Vec::with_capacity(parts.len());
        let mut result = Ok(());
        // SAFETY: what is given was checked; Mesa copies the buffers' data.
        unsafe {
            for p in parts {
                let from = data[p.data.clone()].as_mut_ptr().cast();
                let mut id = 0;
                result = done(vaCreateBuffer(
                    self.display,
                    context,
                    p.part.kind,
                    p.part.size,
                    p.part.count,
                    from,
                    &mut id,
                ));
                if result.is_err() {
                    break;
                }
                ids.push(id);
            }
            result = result.and_then(|()| done(vaBeginPicture(self.display, context, target)));
            if result.is_ok() {
                let mut first = 0;
                for (i, p) in parts.iter().enumerate() {
                    if p.part.last != 0 || i == parts.len() - 1 {
                        let these = &mut ids[first..=i];
                        result = done(vaRenderPicture(
                            self.display,
                            context,
                            these.as_mut_ptr(),
                            these.len() as i32,
                        ));
                        if result.is_err() {
                            break;
                        }
                        first = i + 1;
                    }
                }
                let end = done(vaEndPicture(self.display, context));
                result = result.and(end);
            }
            for id in ids {
                vaDestroyBuffer(self.display, id);
            }
        }
        result
    }

    fn sync(&self, id: VASurfaceID) -> Answer<()> {
        // SAFETY: callers have seen that it exists.
        done(unsafe { vaSyncSurface(self.display, id) })
    }

    /// Makes a surface's picture ready for others to open.
    fn export(&mut self, id: VASurfaceID) -> Answer<(Kind, [RawFd; 2])> {
        if !self.surfaces.contains_key(&id) {
            return Err(NO_SURFACE);
        }
        self.sync(id).map_err(|_| VA_STATUS_ERROR_DECODING_ERROR as VAStatus)?;
        let s = self.surfaces.get_mut(&id).ok_or(NO_SURFACE)?;
        let picture = s.picture.as_ref().ok_or(NO_SURFACE)?;
        let Kind {
            size: Size { width, height },
            fourcc,
        } = s.kind;
        if s.planes.is_none() {
            let formats = if fourcc == VA_FOURCC_P010 {
                [direct3d::R16, direct3d::RG16]
            } else {
                [direct3d::R8, direct3d::RG8]
            };
            let make = || -> Result<[Shared; 2]> {
                Ok([
                    self.device.shared_texture(formats[0], width, height)?,
                    self.device.shared_texture(formats[1], width / 2, height / 2)?,
                ])
            };
            s.planes = Some(make().map_err(|_| VA_STATUS_ERROR_ALLOCATION_FAILED as VAStatus)?);
        }
        let planes = s.planes.as_ref().ok_or(NO_SURFACE)?;
        self.device
            .split_planes(picture, planes.each_ref(), width, height)
            .map_err(|_| VA_STATUS_ERROR_OPERATION_FAILED as VAStatus)?;
        Ok((s.kind, planes.each_ref().map(|p| p.fd.as_raw_fd())))
    }

    /// Answers one request. What follows the reply goes to `out`.
    fn answer(
        &mut self,
        request: &Head,
        data: &mut [u8],
        arg: &mut [u32; 6],
        out: &mut Vec<u8>,
    ) -> Answer<Option<[RawFd; 2]>> {
        let given = request.arg;
        let display = self.display;
        // SAFETY: only asks for numbers.
        let limits = unsafe {
            [
                vaMaxNumProfiles(display),
                vaMaxNumEntrypoints(display),
                vaMaxNumConfigAttributes(display),
                vaMaxNumImageFormats(display),
            ]
        };
        let profile = || {
            let codec = find_codec(given[0]).ok_or(VA_STATUS_ERROR_UNSUPPORTED_PROFILE as VAStatus)?;
            Ok::<_, VAStatus>(codec.profile)
        };
        let mut n = 0;
        match request.op {
            op::HELLO => {
                for (to, limit) in arg.iter_mut().zip(limits) {
                    *to = limit as u32;
                }
                // SAFETY: a terminated string that lasts as long as the display.
                let name = unsafe { CStr::from_ptr(vaQueryVendorString(display)) }.to_string_lossy();
                out.extend(format!("winarny, using {name}").bytes().take(200));
            }
            op::PROFILES => {
                let mut all = room::<VAProfile>(limits[0]);
                // SAFETY: room for as many as the driver says there can be.
                done(unsafe { vaQueryConfigProfiles(display, all.as_mut_ptr(), &mut n) })?;
                all.truncate(n as usize);
                all.retain(|&p| find_codec(p as u32).is_some());
                out.extend(bytes(&all));
            }
            op::ENTRYPOINTS => {
                profile()?;
                out.extend(bytes(&[VAEntrypointVLD]));
            }
            op::GET_ATTRIBUTES | op::CREATE_CONFIG => {
                let profile = profile()?;
                if given[1] != VAEntrypointVLD {
                    return Err(VA_STATUS_ERROR_UNSUPPORTED_ENTRYPOINT as VAStatus);
                }
                let mut all: Vec<VAConfigAttrib> = list(data).ok_or(INVALID)?;
                if all.len() > VAConfigAttribTypeMax as usize {
                    return Err(INVALID);
                }
                let (to, count) = (all.as_mut_ptr(), all.len() as i32);
                if request.op == op::GET_ATTRIBUTES {
                    // SAFETY: a list of that length.
                    done(unsafe { vaGetConfigAttributes(display, profile, VAEntrypointVLD, to, count) })?;
                    out.extend(bytes(&all));
                } else {
                    if self.configs.len() >= MOST_CONTEXTS {
                        return Err(TOO_MANY);
                    }
                    // SAFETY: a list of that length.
                    done(unsafe { vaCreateConfig(display, profile, VAEntrypointVLD, to, count, &mut arg[0]) })?;
                    self.configs.insert(arg[0], profile);
                }
            }
            op::DESTROY_CONFIG => {
                self.configs.remove(&given[0]).ok_or(NO_CONFIG)?;
                // SAFETY: one that exists, and once.
                done(unsafe { vaDestroyConfig(display, given[0]) })?;
            }
            op::QUERY_CONFIG => {
                self.configs.get(&given[0]).ok_or(NO_CONFIG)?;
                let mut all = room::<VAConfigAttrib>(limits[2]);
                let (mut profile, mut entrypoint) = (0, 0);
                // SAFETY: room for as many as the driver says there can be.
                done(unsafe {
                    vaQueryConfigAttributes(
                        display,
                        given[0],
                        &mut profile,
                        &mut entrypoint,
                        all.as_mut_ptr(),
                        &mut n,
                    )
                })?;
                (arg[0], arg[1]) = (profile as u32, entrypoint);
                out.extend(bytes(&all[..n as usize]));
            }
            op::SURFACE_ATTRIBUTES => {
                self.configs.get(&given[0]).ok_or(NO_CONFIG)?;
                let mut all = room::<VASurfaceAttrib>(64);
                let mut n = all.len() as u32;
                // SAFETY: the driver is told how much room there is.
                done(unsafe { vaQuerySurfaceAttributes(display, given[0], all.as_mut_ptr(), &mut n) })?;
                all.truncate(n as usize);
                all.retain_mut(|a| {
                    if a.type_ == VASurfaceAttribMemoryType {
                        a.value.value.i = VA_SURFACE_ATTRIB_MEM_TYPE_VA as i32;
                    }
                    // SAFETY: a union, of which this is also valid.
                    let value = unsafe { a.value.value.i } as u32;
                    let format = a.type_ == VASurfaceAttribPixelFormat;
                    let address = [VAGenericValueTypePointer, VAGenericValueTypeFunc].contains(&a.value.type_);
                    !address && (!format || value == VA_FOURCC_NV12 || value == VA_FOURCC_P010)
                });
                out.extend(bytes(&all));
            }
            op::IMAGE_FORMATS => {
                let mut all = room::<VAImageFormat>(limits[3]);
                // SAFETY: room for as many as the driver says there can be.
                done(unsafe { vaQueryImageFormats(display, all.as_mut_ptr(), &mut n) })?;
                out.extend(bytes(&all[..n as usize]));
            }
            op::CREATE_SURFACES => {
                let size = Size {
                    width: given[0],
                    height: given[1],
                };
                out.extend(bytes(&self.create_surfaces(size, given[2], given[3])?));
            }
            op::DESTROY_SURFACES => {
                for id in list(data).ok_or(INVALID)? {
                    self.destroy_surface(id)?;
                }
            }
            op::CREATE_CONTEXT => {
                let size = Size {
                    width: given[1],
                    height: given[2],
                };
                arg[0] = self.create_context(given[0], size, given[3], list(data).ok_or(INVALID)?)?;
            }
            op::DESTROY_CONTEXT => self.destroy_context(given[0])?,
            op::PICTURE => self.picture(given[0], given[1], data)?,
            op::SYNC => {
                self.surfaces.get(&given[0]).ok_or(NO_SURFACE)?;
                self.sync(given[0])?;
            }
            op::EXPORT => {
                let (kind, fds) = self.export(given[0])?;
                let pitch = kind.size.width << u32::from(kind.fourcc == VA_FOURCC_P010);
                arg[..4].copy_from_slice(&[kind.size.width, kind.size.height, kind.fourcc, pitch]);
                return Ok(Some(fds));
            }
            _ => return Err(VA_STATUS_ERROR_UNIMPLEMENTED as VAStatus),
        }
        Ok(None)
    }

    fn destroy_context(&mut self, id: VAContextID) -> Answer<()> {
        self.contexts
            .remove(&id)
            .ok_or(VA_STATUS_ERROR_INVALID_CONTEXT as VAStatus)?;
        // SAFETY: one that exists, and once.
        done(unsafe { vaDestroyContext(self.display, id) })
    }

    /// Decodes a small grey picture as often as Mesa has places for one at the
    /// same time, as the first in each place is slow; see direct3d.rs. Firefox
    /// opens a video before it is done with the last, and gives up on the GPU
    /// when 16 pictures are late. So this is enough for five at once.
    fn warm_up(&mut self) -> Answer<()> {
        const SIDE: u32 = 128;
        const TIMES: usize = 40;
        const VIDEOS: usize = 5;
        let size = Size {
            width: SIDE,
            height: SIDE,
        };
        let id = self.create_surfaces(size, 1, VA_FOURCC_NV12)?[0];
        let mut config = 0;
        // SAFETY: no attributes, and room for the number.
        done(unsafe {
            vaCreateConfig(
                self.display,
                VAProfileH264Main,
                VAEntrypointVLD,
                null_mut(),
                0,
                &mut config,
            )
        })?;
        self.configs.insert(config, VAProfileH264Main);
        let request = grey_picture(id, SIDE as usize / 16);
        let mut open = Vec::new();
        let result = (|| {
            for _ in 0..VIDEOS {
                open.push(self.create_context(config, size, VA_PROGRESSIVE, vec![id])?);
            }
            for &context in &open {
                for _ in 0..TIMES {
                    self.picture(context, id, &mut request.clone())?;
                    self.sync(id)?;
                }
            }
            Ok(())
        })();
        for context in open {
            self.destroy_context(context)?;
        }
        self.configs.remove(&config);
        // SAFETY: made above, and gone from the list.
        done(unsafe { vaDestroyConfig(self.display, config) })?;
        self.destroy_surface(id)?;
        result
    }
}

/// Zeroes for a driver to fill in.
fn room<T: Plain>(most: i32) -> Vec<T> {
    vec![zero(); most.max(0) as usize]
}

struct Bits {
    bytes: Vec<u8>,
    free: u32, // in the last byte
}
impl Bits {
    fn put(&mut self, bits: &str) {
        for b in bits.bytes() {
            if self.free == 0 {
                self.bytes.push(0);
                self.free = 8;
            }
            self.free -= 1;
            *self.bytes.last_mut().unwrap() |= (b - b'0') << self.free;
        }
    }
}

/// An H.264 key frame, packed like a program's request to go the same way.
/// Every block of it is stored as it is ("I_PCM").
fn grey_picture(target: VASurfaceID, blocks: usize) -> Vec<u8> {
    let mut slice = Bits {
        bytes: vec![0x65],
        free: 0,
    };
    // First block 0, only intra blocks, parameter set 0, frame 0, id 0, no
    // special reference handling, no change of quality.
    for bits in ["1", "0001000", "1", "0000", "1", "00", "1"] {
        slice.put(bits);
    }
    for _ in 0..blocks * blocks {
        slice.put("000011010");
        slice.bytes.extend([0x80; 384]);
        slice.free = 0;
    }
    slice.bytes.push(0x80);

    let mut picture: VAPictureParameterBufferH264 = zero();
    picture.CurrPic.picture_id = target;
    picture.CurrPic.flags = VA_PICTURE_H264_SHORT_TERM_REFERENCE;
    for r in &mut picture.ReferenceFrames {
        (r.picture_id, r.flags) = (VA_INVALID_ID, VA_PICTURE_H264_INVALID);
    }
    picture.picture_width_in_mbs_minus1 = blocks as u16 - 1;
    picture.picture_height_in_mbs_minus1 = blocks as u16 - 1;
    picture.num_ref_frames = 1;
    // SAFETY: unions of a number and its bits.
    unsafe {
        let bits = &mut picture.seq_fields.bits;
        bits.set_chroma_format_idc(1);
        bits.set_frame_mbs_only_flag(1);
        bits.set_direct_8x8_inference_flag(1);
        bits.set_pic_order_cnt_type(2);
        picture.pic_fields.bits.set_reference_pic_flag(1);
    }
    let matrix = [16u8; size_of::<VAIQMatrixBufferH264>()];
    let mut how: VASliceParameterBufferH264 = zero();
    how.slice_data_size = slice.bytes.len() as u32;
    how.slice_data_bit_offset = 25;
    how.slice_type = 7;
    how.RefPicList0.fill(picture.ReferenceFrames[0]);
    how.RefPicList1.fill(picture.ReferenceFrames[0]);

    let mut all = Vec::new();
    for (kind, data) in [
        (VAPictureParameterBufferType, bytes(&[picture])),
        (VAIQMatrixBufferType, &matrix[..]),
        (VASliceParameterBufferType, bytes(&[how])),
        (VASliceDataBufferType, &slice.bytes[..]),
    ] {
        let part = Part {
            kind,
            size: data.len() as u32,
            count: 1,
            last: 1,
        };
        all.extend(bytes(&[part]));
        all.extend(data);
        all.resize(padded(all.len() as u64) as usize, 0);
    }
    all
}

/// Gets ready, waits for a program to serve, and serves it.
fn serve(from: UnixStream) -> Result<()> {
    lock::down()?;
    let mut decoder = Decoder::open()?;
    if decoder.warm_up().is_err() {
        eprintln!("winarny-video {}: videos will start slowly", std::process::id());
    }
    let Ok(mut program) = receive_with(from.as_raw_fd(), &mut [0]) else {
        return Ok(()); // the one that hands them over has gone
    };
    let program: OwnedFd = program.pop().ok_or_else(|| Error::other("no program came"))?;
    drop(from);
    let s = program.as_raw_fd();
    let (mut data, mut out) = (Vec::new(), Vec::new());
    let mut head = [0; size_of::<Head>()];
    while receive_all(s, &mut head).is_ok() {
        let request: Head = crate::protocol::read(&head).unwrap_or_default();
        let size = request.size as usize;
        if size > MOST_BYTES {
            return Err(Error::other("a request is too large"));
        }
        if data.len() < size {
            data.resize(size, 0);
        }
        if receive_all(s, &mut data[..size]).is_err() {
            break;
        }
        let mut reply = Head::default();
        out.clear();
        let answer = decoder.answer(&request, &mut data[..size], &mut reply.arg, &mut out);
        if let Err(status) = answer {
            reply.op = status as u32;
            out.clear();
        }
        reply.size = out.len() as u32;
        let head = bytes(std::slice::from_ref(&reply));
        let sent = match answer {
            Ok(Some(fds)) => send_with(s, head, &fds),
            _ => send_all(s, head),
        };
        if sent.and_then(|()| send_all(s, &out)).is_err() {
            break;
        }
    }
    Ok(())
}

/// Hands every program that connects to a decoder of its own.
pub fn main() -> Result<()> {
    let at = address()?;
    let _ = std::fs::remove_file(&at);
    // SAFETY: plain calls, before there are other threads.
    unsafe {
        libc::umask(0o077);
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
    }
    let door = UnixListener::bind(&at)?;
    let mut programs = 0;
    let mut ready: Option<(libc::pid_t, UnixStream)> = None;
    loop {
        // Wakes now and then to count the programs that have left.
        let mut visitor = None;
        if ready.is_some() || programs >= MOST_PROGRAMS {
            let mut p = libc::pollfd {
                fd: door.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one struct, which lives on.
            if unsafe { libc::poll(&mut p, 1, 1000) } > 0 {
                visitor = door.accept().ok().map(|(s, _)| s);
            }
        }
        let mut how = 0;
        // SAFETY: only children of this process are asked for.
        while let gone @ 1.. = unsafe { libc::waitpid(-1, &mut how, libc::WNOHANG) } {
            if libc::WIFSIGNALED(how) {
                eprintln!("winarny-video {gone}: stopped by signal {}", libc::WTERMSIG(how));
            }
            if ready.as_ref().is_none_or(|(pid, _)| *pid != gone) {
                programs -= 1;
            } else if visitor.is_none() {
                // Don't try again and again if the GPU can't be used.
                return Err(Error::other("no decoder is ready"));
            } else {
                ready = None;
            }
        }
        if let (Some(s), Some((_, to))) = (visitor, &ready)
            && send_with(to.as_raw_fd(), &[0], &[s.as_raw_fd()]).is_ok()
        {
            programs += 1;
            ready = None;
        }
        if ready.is_none() && programs < MOST_PROGRAMS {
            let (to, from) = UnixStream::pair()?;
            // SAFETY: there is one thread, so the child may do anything.
            match unsafe { libc::fork() } {
                0 => {
                    // SAFETY: plain calls; leaves without running what Mesa
                    // wants done at the end, which isn't needed.
                    unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) };
                    drop((to, door));
                    let result = std::panic::catch_unwind(|| serve(from));
                    let fine = match result {
                        Ok(Ok(())) => true,
                        Ok(Err(e)) => {
                            eprintln!("winarny-video {}: {e}", std::process::id());
                            false
                        }
                        Err(_) => false,
                    };
                    // SAFETY: as above.
                    unsafe { libc::_exit(i32::from(!fine)) }
                }
                -1 => return Err(Error::last_os_error()),
                pid => ready = Some((pid, to)),
            }
        }
    }
}
