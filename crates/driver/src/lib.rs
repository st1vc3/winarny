//! A VA-API driver that has no access to the GPU: it passes the work on to
//! winarny-video. Firefox decodes video in a process that may not open the
//! graphics device, and this lets it stay that way. Only decoding is offered.
#![cfg(target_os = "linux")]

mod egl;

use std::collections::BTreeMap;
use std::ffi::{c_char, c_int, c_uint, c_void};
use std::os::fd::{AsRawFd, IntoRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::ptr::null_mut;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use winarny_sys::va::*;
use winarny_video::protocol::{
    Head, MOST_BYTES, Part, Plain, address, bytes, list, op, padded, read, receive_all, receive_with, send_all,
};

type Answer<T> = Result<T, VAStatus>;
const LOST: VAStatus = VA_STATUS_ERROR_OPERATION_FAILED as VAStatus;
const NO_BUFFER: VAStatus = VA_STATUS_ERROR_INVALID_BUFFER as VAStatus;
const NO_CONTEXT: VAStatus = VA_STATUS_ERROR_INVALID_CONTEXT as VAStatus;
const NO_ROOM: VAStatus = VA_STATUS_ERROR_ALLOCATION_FAILED as VAStatus;

/// A buffer stays here until the picture it belongs to is complete.
struct Buffer {
    part: Part,
    /// Programs write to it, and expect it to be aligned like this.
    data: Vec<u128>,
}

struct Picture {
    surface: VASurfaceID,
    data: Vec<u8>,
}

struct State {
    decoder: Option<UnixStream>,
    buffers: BTreeMap<VABufferID, Buffer>,
    last_id: VABufferID,
    pictures: BTreeMap<VAContextID, Picture>,
}
static STATE: Mutex<State> = Mutex::new(State {
    decoder: None,
    buffers: BTreeMap::new(),
    last_id: 0,
    pictures: BTreeMap::new(),
});

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `for-programs` calls this before Firefox gives up the right to.
#[unsafe(no_mangle)]
pub extern "C" fn winarny_video_connect() -> c_int {
    let mut state = state();
    if state.decoder.is_none() {
        let connect = || -> std::io::Result<UnixStream> {
            let s = UnixStream::connect(address()?)?;
            // Better to go on without it than to hang. Getting ready takes
            // seconds.
            let most = Some(Duration::from_secs(10));
            s.set_read_timeout(most)?;
            s.set_write_timeout(most)?;
            Ok(s)
        };
        state.decoder = connect().ok();
    }
    if state.decoder.is_some() { 0 } else { -1 }
}

struct Reply {
    arg: [u32; 6],
    data: Vec<u8>,
    fds: Vec<OwnedFd>,
}

impl State {
    /// Sends a request and waits for the reply.
    fn ask(&mut self, op: u32, arg: &[u32], data: &[u8]) -> Answer<Reply> {
        let Some(decoder) = &self.decoder else {
            return Err(LOST);
        };
        match exchange(decoder.as_raw_fd(), op, arg, data) {
            Ok((0, reply)) => Ok(reply),
            Ok((status, _)) => Err(status as VAStatus),
            Err(_) => {
                // The decoder is gone or confused. The program can decode by
                // itself.
                self.decoder = None;
                Err(LOST)
            }
        }
    }
}

fn exchange(s: c_int, op: u32, arg: &[u32], data: &[u8]) -> std::io::Result<(u32, Reply)> {
    const MOST_IN_REPLY: u32 = 1 << 20;
    let mut head = Head {
        op,
        size: data.len() as u32,
        arg: [0; 6],
    };
    head.arg[..arg.len()].copy_from_slice(arg);
    send_all(s, bytes(&[head]))?;
    send_all(s, data)?;
    let mut to = [0; size_of::<Head>()];
    let fds = receive_with(s, &mut to)?;
    let head: Head = read(&to).unwrap_or_default();
    if head.size > MOST_IN_REPLY {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut data = vec![0; head.size as usize];
    receive_all(s, &mut data)?;
    Ok((
        head.op,
        Reply {
            arg: head.arg,
            data,
            fds,
        },
    ))
}

fn ask(op: u32, arg: &[u32], data: &[u8]) -> Answer<Reply> {
    state().ask(op, arg, data)
}

fn status(answer: Answer<()>) -> VAStatus {
    answer.err().unwrap_or(VA_STATUS_SUCCESS as VAStatus)
}

/// What a program passed as an address and a length.
///
/// # Safety
/// They have to go together, unless there are none.
unsafe fn given<'a, T>(from: *const T, count: usize) -> &'a [T] {
    if from.is_null() || count == 0 {
        return &[];
    }
    // SAFETY: as the caller promises.
    unsafe { std::slice::from_raw_parts(from, count) }
}

/// Writes a list where the program has room for `room` of them.
///
/// # Safety
/// It has to have that room.
unsafe fn put<T: Plain>(reply: &Reply, to: *mut T, room: usize, count: *mut c_int) -> Answer<()> {
    let all: Vec<T> = list(&reply.data).ok_or(LOST)?;
    if all.len() > room {
        return Err(VA_STATUS_ERROR_MAX_NUM_EXCEEDED as VAStatus);
    }
    // SAFETY: as the caller promises.
    unsafe {
        std::ptr::copy_nonoverlapping(all.as_ptr(), to, all.len());
        if !count.is_null() {
            *count = all.len() as c_int;
        }
    }
    Ok(())
}

// From here on, functions that libva calls as va.h describes them. So the
// addresses they get are good for what they are used for.

unsafe extern "C" fn terminate(_: VADriverContextP) -> VAStatus {
    // The connection can't be made again, so it stays for the next display.
    VA_STATUS_SUCCESS as VAStatus
}

unsafe extern "C" fn profiles(c: VADriverContextP, to: *mut VAProfile, count: *mut c_int) -> VAStatus {
    // SAFETY: programs make room for as many as the limit says.
    status(ask(op::PROFILES, &[], &[]).and_then(|r| unsafe { put(&r, to, (*c).max_profiles as usize, count) }))
}

unsafe extern "C" fn entrypoints(
    c: VADriverContextP,
    profile: VAProfile,
    to: *mut VAEntrypoint,
    count: *mut c_int,
) -> VAStatus {
    let reply = ask(op::ENTRYPOINTS, &[profile as u32], &[]);
    // SAFETY: as above.
    status(reply.and_then(|r| unsafe { put(&r, to, (*c).max_entrypoints as usize, count) }))
}

unsafe extern "C" fn get_attributes(
    _: VADriverContextP,
    profile: VAProfile,
    entrypoint: VAEntrypoint,
    all: *mut VAConfigAttrib,
    count: c_int,
) -> VAStatus {
    // SAFETY: a list of that length, to be filled in.
    unsafe {
        let asked = bytes(given(all, count as usize)).to_vec();
        let reply = ask(op::GET_ATTRIBUTES, &[profile as u32, entrypoint], &asked);
        status(reply.and_then(|r| put(&r, all, count as usize, null_mut())))
    }
}

unsafe extern "C" fn create_config(
    _: VADriverContextP,
    profile: VAProfile,
    entrypoint: VAEntrypoint,
    all: *mut VAConfigAttrib,
    count: c_int,
    id: *mut VAConfigID,
) -> VAStatus {
    // SAFETY: a list of that length, and room for the number.
    unsafe {
        let asked = bytes(given(all, count as usize));
        let reply = ask(op::CREATE_CONFIG, &[profile as u32, entrypoint], asked);
        *id = reply.as_ref().map_or(VA_INVALID_ID, |r| r.arg[0]);
        status(reply.map(|_| ()))
    }
}

unsafe extern "C" fn destroy_config(_: VADriverContextP, id: VAConfigID) -> VAStatus {
    status(ask(op::DESTROY_CONFIG, &[id], &[]).map(|_| ()))
}

unsafe extern "C" fn query_config(
    c: VADriverContextP,
    id: VAConfigID,
    profile: *mut VAProfile,
    entrypoint: *mut VAEntrypoint,
    all: *mut VAConfigAttrib,
    count: *mut c_int,
) -> VAStatus {
    // SAFETY: programs make room for as many as the limit says.
    status(ask(op::QUERY_CONFIG, &[id], &[]).and_then(|r| unsafe {
        *profile = r.arg[0] as VAProfile;
        *entrypoint = r.arg[1] as VAEntrypoint;
        put(&r, all, (*c).max_attributes as usize, count)
    }))
}

unsafe extern "C" fn surface_attributes(
    _: VADriverContextP,
    config: VAConfigID,
    to: *mut VASurfaceAttrib,
    count: *mut c_uint,
) -> VAStatus {
    status(ask(op::SURFACE_ATTRIBUTES, &[config], &[]).and_then(|r| {
        let there = r.data.len() / size_of::<VASurfaceAttrib>();
        // SAFETY: without a list, only the number is wanted. Otherwise it
        // says how much room there is.
        unsafe {
            let room = std::mem::replace(&mut *count, there as c_uint);
            if to.is_null() {
                Ok(())
            } else {
                put(&r, to, room as usize, null_mut())
            }
        }
    }))
}

unsafe extern "C" fn create_surfaces2(
    _: VADriverContextP,
    format: c_uint,
    width: c_uint,
    height: c_uint,
    ids: *mut VASurfaceID,
    count: c_uint,
    all: *mut VASurfaceAttrib,
    attributes: c_uint,
) -> VAStatus {
    let mut fourcc = match format {
        VA_RT_FORMAT_YUV420 => VA_FOURCC_NV12,
        VA_RT_FORMAT_YUV420_10 => VA_FOURCC_P010,
        _ => return VA_STATUS_ERROR_UNSUPPORTED_RT_FORMAT as VAStatus,
    };
    // SAFETY: a list of that length, and room for that many numbers.
    unsafe {
        for a in given(all, attributes as usize) {
            if a.flags & VA_SURFACE_ATTRIB_SETTABLE == 0 {
                continue;
            }
            let value = a.value.value.i as u32;
            if a.type_ == VASurfaceAttribPixelFormat {
                fourcc = value;
            } else if a.type_ == VASurfaceAttribMemoryType && value != VA_SURFACE_ATTRIB_MEM_TYPE_VA {
                return VA_STATUS_ERROR_UNSUPPORTED_MEMORY_TYPE as VAStatus;
            }
        }
        let reply = ask(op::CREATE_SURFACES, &[width, height, count, fourcc], &[]);
        status(reply.and_then(|r| put(&r, ids, count as usize, null_mut())))
    }
}

unsafe extern "C" fn create_surfaces(
    c: VADriverContextP,
    width: c_int,
    height: c_int,
    format: c_int,
    count: c_int,
    ids: *mut VASurfaceID,
) -> VAStatus {
    // SAFETY: the same, without a list.
    unsafe {
        create_surfaces2(
            c,
            format as c_uint,
            width as c_uint,
            height as c_uint,
            ids,
            count as c_uint,
            null_mut(),
            0,
        )
    }
}

unsafe extern "C" fn destroy_surfaces(_: VADriverContextP, ids: *mut VASurfaceID, count: c_int) -> VAStatus {
    // SAFETY: a list of that length.
    status(ask(op::DESTROY_SURFACES, &[], unsafe { bytes(given(ids, count as usize)) }).map(|_| ()))
}

unsafe extern "C" fn create_context(
    _: VADriverContextP,
    config: VAConfigID,
    width: c_int,
    height: c_int,
    flag: c_int,
    targets: *mut VASurfaceID,
    count: c_int,
    id: *mut VAContextID,
) -> VAStatus {
    let mut state = state();
    // SAFETY: a list of that length, and room for the number.
    unsafe {
        let targets = bytes(given(targets, count as usize));
        let reply = state.ask(
            op::CREATE_CONTEXT,
            &[config, width as u32, height as u32, flag as u32],
            targets,
        );
        *id = reply.as_ref().map_or(VA_INVALID_ID, |r| r.arg[0]);
        status(reply.map(|r| {
            let picture = Picture {
                surface: VA_INVALID_ID,
                data: Vec::new(),
            };
            state.pictures.insert(r.arg[0], picture);
        }))
    }
}

unsafe extern "C" fn destroy_context(_: VADriverContextP, id: VAContextID) -> VAStatus {
    let mut state = state();
    state.pictures.remove(&id);
    status(state.ask(op::DESTROY_CONTEXT, &[id], &[]).map(|_| ()))
}

unsafe extern "C" fn create_buffer(
    _: VADriverContextP,
    _: VAContextID,
    kind: VABufferType,
    size: c_uint,
    count: c_uint,
    from: *mut c_void,
    id: *mut VABufferID,
) -> VAStatus {
    let whole = u64::from(size) * u64::from(count);
    if whole > MOST_BYTES as u64 {
        return NO_ROOM;
    }
    let mut data = vec![0u128; (whole as usize).div_ceil(16)];
    let mut state = state();
    // SAFETY: if there is an address, that many bytes are at it, and they fit.
    unsafe {
        if !from.is_null() {
            std::ptr::copy_nonoverlapping(from.cast::<u8>(), data.as_mut_ptr().cast(), whole as usize);
        }
        state.last_id += 1;
        *id = state.last_id;
    }
    let (part, id) = (
        Part {
            kind,
            size,
            count,
            last: 0,
        },
        state.last_id,
    );
    state.buffers.insert(id, Buffer { part, data });
    VA_STATUS_SUCCESS as VAStatus
}

unsafe extern "C" fn set_elements(_: VADriverContextP, id: VABufferID, count: c_uint) -> VAStatus {
    match state().buffers.get_mut(&id) {
        Some(b) if count <= b.part.count => {
            b.part.count = count;
            VA_STATUS_SUCCESS as VAStatus
        }
        _ => NO_BUFFER,
    }
}

unsafe extern "C" fn map_buffer(_: VADriverContextP, id: VABufferID, to: *mut *mut c_void) -> VAStatus {
    let mut state = state();
    let at = state.buffers.get_mut(&id).map(|b| b.data.as_mut_ptr().cast());
    // SAFETY: room for an address.
    unsafe { *to = at.unwrap_or(null_mut()) };
    if at.is_some() {
        VA_STATUS_SUCCESS as VAStatus
    } else {
        NO_BUFFER
    }
}

unsafe extern "C" fn unmap_buffer(_: VADriverContextP, _: VABufferID) -> VAStatus {
    VA_STATUS_SUCCESS as VAStatus
}

unsafe extern "C" fn destroy_buffer(_: VADriverContextP, id: VABufferID) -> VAStatus {
    status(state().buffers.remove(&id).map(|_| ()).ok_or(NO_BUFFER))
}

unsafe extern "C" fn begin_picture(_: VADriverContextP, context: VAContextID, surface: VASurfaceID) -> VAStatus {
    let mut state = state();
    status(state.pictures.get_mut(&context).ok_or(NO_CONTEXT).map(|p| {
        p.surface = surface;
        p.data.clear();
    }))
}

unsafe extern "C" fn render_picture(
    _: VADriverContextP,
    context: VAContextID,
    ids: *mut VABufferID,
    count: c_int,
) -> VAStatus {
    let State { buffers, pictures, .. } = &mut *state();
    let Some(p) = pictures.get_mut(&context) else {
        return NO_CONTEXT;
    };
    // SAFETY: a list of that length.
    let ids = unsafe { given(ids, count as usize) };
    for (i, id) in ids.iter().enumerate() {
        let Some(b) = buffers.get(id) else {
            return NO_BUFFER;
        };
        let size = b.part.size as usize * b.part.count as usize;
        let end = padded((p.data.len() + size_of::<Part>() + size) as u64) as usize;
        if end > MOST_BYTES {
            return NO_ROOM;
        }
        let part = Part {
            last: u32::from(i == ids.len() - 1),
            ..b.part
        };
        p.data.extend(bytes(&[part]));
        // SAFETY: the buffer was made for at least this many bytes.
        p.data.extend(unsafe { given(b.data.as_ptr().cast::<u8>(), size) });
        p.data.resize(end, 0);
    }
    VA_STATUS_SUCCESS as VAStatus
}

unsafe extern "C" fn end_picture(_: VADriverContextP, context: VAContextID) -> VAStatus {
    let mut state = state();
    let Some(p) = state.pictures.get_mut(&context) else {
        return NO_CONTEXT;
    };
    let (surface, data) = (p.surface, std::mem::take(&mut p.data));
    let reply = state.ask(op::PICTURE, &[context, surface], &data);
    if let Some(p) = state.pictures.get_mut(&context) {
        p.data = data; // to use its memory again
    }
    status(reply.map(|_| ()))
}

unsafe extern "C" fn sync_surface(_: VADriverContextP, surface: VASurfaceID) -> VAStatus {
    status(ask(op::SYNC, &[surface], &[]).map(|_| ()))
}

unsafe extern "C" fn surface_status(c: VADriverContextP, surface: VASurfaceID, to: *mut VASurfaceStatus) -> VAStatus {
    // SAFETY: room for the answer.
    unsafe {
        *to = VASurfaceReady;
        sync_surface(c, surface)
    }
}

unsafe extern "C" fn image_formats(c: VADriverContextP, to: *mut VAImageFormat, count: *mut c_int) -> VAStatus {
    // SAFETY: programs make room for as many as the limit says.
    status(
        ask(op::IMAGE_FORMATS, &[], &[]).and_then(|r| unsafe { put(&r, to, (*c).max_image_formats as usize, count) }),
    )
}

const fn fourcc(name: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*name)
}

unsafe extern "C" fn export_surface(
    _: VADriverContextP,
    surface: VASurfaceID,
    kind: u32,
    flags: u32,
    to: *mut c_void,
) -> VAStatus {
    if kind != VA_SURFACE_ATTRIB_MEM_TYPE_DRM_PRIME_2
        || flags & VA_EXPORT_SURFACE_SEPARATE_LAYERS == 0
        || flags & VA_EXPORT_SURFACE_WRITE_ONLY != 0
    {
        return VA_STATUS_ERROR_UNSUPPORTED_MEMORY_TYPE as VAStatus;
    }
    let mut state = state();
    let reply = match state.ask(op::EXPORT, &[surface], &[]) {
        Ok(reply) => reply,
        Err(status) => return status,
    };
    let Ok(fds) = <[OwnedFd; 2]>::try_from(reply.fds) else {
        state.decoder = None;
        return LOST;
    };
    let [width, height, format, pitch, ..] = reply.arg;
    let layers = if format == VA_FOURCC_P010 {
        [fourcc(b"R16 "), fourcc(b"GR32")]
    } else {
        [fourcc(b"R8  "), fourcc(b"GR88")]
    };
    // SAFETY: a C struct of numbers.
    let mut d: VADRMPRIMESurfaceDescriptor = unsafe { std::mem::zeroed() };
    (d.fourcc, d.width, d.height, d.num_objects, d.num_layers) = (format, width, height, 2, 2);
    for (i, fd) in fds.into_iter().enumerate() {
        d.objects[i].fd = fd.into_raw_fd(); // the program's from here on
        d.objects[i].size = (pitch * height) >> i;
        d.objects[i].drm_format_modifier = (1 << 56) - 1; // up to the driver
        d.layers[i].drm_format = layers[i];
        d.layers[i].num_planes = 1;
        d.layers[i].object_index[0] = i as u32;
        d.layers[i].pitch[0] = pitch;
    }
    // SAFETY: for this kind, the program has room for this struct.
    unsafe { to.cast::<VADRMPRIMESurfaceDescriptor>().write_unaligned(d) };
    VA_STATUS_SUCCESS as VAStatus
}

/// libva insists on these being there.
unsafe extern "C" fn no() -> VAStatus {
    VA_STATUS_ERROR_UNIMPLEMENTED as VAStatus
}

// Part of the name that libva looks for. Later ones look for this one too.
const _: () = assert!(VA_MAJOR_VERSION == 1 && VA_MINOR_VERSION == 24);

/// # Safety
/// Only for libva, which passes a context to fill in.
#[unsafe(export_name = "__vaDriverInit_1_24")]
pub unsafe extern "C" fn init(c: VADriverContextP) -> VAStatus {
    if winarny_video_connect() != 0 {
        return LOST;
    }
    let reply = match ask(op::HELLO, &[], &[]) {
        Ok(reply) => reply,
        Err(status) => return status,
    };
    // Lasts as long as the program, as libva never says when it is done.
    let mut vendor = reply.data;
    vendor.push(0);
    let vendor: &'static [u8] = vendor.leak();
    // SAFETY: libva made both structs, for this to fill in. All before the
    // last of the functions are pointers to functions, and `no` ignores
    // whatever it is called with.
    unsafe {
        let c = &mut *c;
        (c.version_major, c.version_minor) = (VA_MAJOR_VERSION as c_int, VA_MINOR_VERSION as c_int);
        let [profiles, entrypoints, attributes, formats, ..] = reply.arg.map(|n| n as c_int);
        (c.max_profiles, c.max_entrypoints) = (profiles, entrypoints);
        (c.max_attributes, c.max_image_formats) = (attributes, formats);
        (c.max_subpic_formats, c.max_display_attributes) = (1, 1);
        c.str_vendor = vendor.as_ptr().cast::<c_char>();
        let first = c.vtable.cast::<*const c_void>();
        for i in 0..std::mem::offset_of!(VADriverVTable, vaExportSurfaceHandle) / size_of::<*const c_void>() {
            *first.add(i) = no as *const c_void;
        }
    }
    // SAFETY: as above.
    let v = unsafe { &mut *(*c).vtable };
    v.vaTerminate = Some(terminate);
    v.vaQueryConfigProfiles = Some(profiles);
    v.vaQueryConfigEntrypoints = Some(entrypoints);
    v.vaGetConfigAttributes = Some(get_attributes);
    v.vaCreateConfig = Some(create_config);
    v.vaDestroyConfig = Some(destroy_config);
    v.vaQueryConfigAttributes = Some(query_config);
    v.vaCreateSurfaces = Some(create_surfaces);
    v.vaCreateSurfaces2 = Some(create_surfaces2);
    v.vaDestroySurfaces = Some(destroy_surfaces);
    v.vaQuerySurfaceAttributes = Some(surface_attributes);
    v.vaCreateContext = Some(create_context);
    v.vaDestroyContext = Some(destroy_context);
    v.vaCreateBuffer = Some(create_buffer);
    v.vaBufferSetNumElements = Some(set_elements);
    v.vaMapBuffer = Some(map_buffer);
    v.vaUnmapBuffer = Some(unmap_buffer);
    v.vaDestroyBuffer = Some(destroy_buffer);
    v.vaBeginPicture = Some(begin_picture);
    v.vaRenderPicture = Some(render_picture);
    v.vaEndPicture = Some(end_picture);
    v.vaSyncSurface = Some(sync_surface);
    v.vaQuerySurfaceStatus = Some(surface_status);
    v.vaQueryImageFormats = Some(image_formats);
    v.vaExportSurfaceHandle = Some(export_surface);
    VA_STATUS_SUCCESS as VAStatus
}
