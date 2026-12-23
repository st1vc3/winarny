//! The little of Direct3D 12 that the decoder needs, on Linux: a texture other
//! programs can open, and copying one picture into two of them. The numbers in
//! `call!` are places in the interfaces' function tables.

use std::ffi::{CStr, c_char, c_void};
use std::io::{Error, Result};
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

type Object = *mut c_void;
type HResult = i32; // negative for errors

#[repr(C)]
#[derive(PartialEq, Eq)]
pub struct Guid(u32, u16, u16, [u8; 8]);
const ADAPTER_FACTORY: Guid = Guid(
    0x78ee5945,
    0xc36e,
    0x4b13,
    [0xa6, 0x69, 0x00, 0x5d, 0xd1, 0x1c, 0x0f, 0x06],
);
const ADAPTER_LIST: Guid = Guid(
    0x526c7776,
    0x40e9,
    0x459b,
    [0xb7, 0x11, 0xf3, 0x2a, 0xd7, 0x6d, 0xfc, 0x28],
);
const ADAPTER: Guid = Guid(
    0xf0db4c7f,
    0xfe5a,
    0x42a2,
    [0xbd, 0x62, 0xf2, 0xa6, 0xcf, 0x6f, 0xc8, 0x3e],
);
const DOES_GRAPHICS: Guid = Guid(
    0x0c9ece4d,
    0x2f6e,
    0x4f01,
    [0x8c, 0x96, 0xe8, 0x9e, 0x33, 0x1b, 0x47, 0xb1],
);
const DEVICE: Guid = Guid(
    0x189819f1,
    0x1db6,
    0x4b57,
    [0xbe, 0x54, 0x18, 0x21, 0x33, 0x9b, 0x85, 0xf7],
);
const QUEUE: Guid = Guid(
    0x0ec870a6,
    0x5d7e,
    0x4c22,
    [0x8c, 0xfc, 0x5b, 0xaa, 0xe0, 0x76, 0x16, 0xed],
);
const ALLOCATOR: Guid = Guid(
    0x6102dee4,
    0xaf59,
    0x4b09,
    [0xb9, 0x99, 0xb4, 0x4d, 0x73, 0xf0, 0x9b, 0x24],
);
const LIST: Guid = Guid(
    0x5b160d0f,
    0xac1b,
    0x4185,
    [0x8b, 0xa8, 0xb3, 0xae, 0x42, 0xa5, 0xa4, 0x55],
);
const FENCE: Guid = Guid(
    0x0a753dcf,
    0xc4d8,
    0x4b91,
    [0xad, 0xf6, 0xbe, 0x5a, 0x60, 0xd9, 0x5a, 0x76],
);
const RESOURCE: Guid = Guid(
    0x696442be,
    0xa72e,
    0x4059,
    [0xbc, 0x79, 0x5b, 0x5c, 0x98, 0x04, 0x0f, 0xad],
);

const NV12: u32 = 103;
const P010: u32 = 104;
pub const R8: u32 = 61;
pub const RG8: u32 = 49;
pub const R16: u32 = 56;
pub const RG16: u32 = 35;
const COPY_QUEUE: u32 = 3;
/// OpenGL in the other program expects to be allowed to draw on its textures,
/// and to use them without agreeing on a state with us first.
const FOR_OPENGL: u32 = 0x1 | 0x20;

#[repr(C)]
#[derive(Default)]
struct Heap {
    kind: u32,
    cpu: u32,
    pool: u32,
    created_on: u32,
    visible_to: u32,
}
#[repr(C)]
#[derive(Default)]
struct Texture {
    dimension: u32,
    alignment: u64,
    width: u64,
    height: u32,
    depth: u16,
    mips: u16,
    format: u32,
    samples: u32,
    quality: u32,
    layout: u32,
    flags: u32,
}
#[repr(C)]
struct Place {
    resource: Object,
    kind: u32,
    /// The plane, then what only buffers need.
    which: [u64; 4],
}

/// Calls the function at a place in an object's table.
macro_rules! call {
    ($object:expr, $place:literal, ($($kind:ty),*) -> $result:ty, $($value:expr),* $(,)?) => {{
        let object: Object = $object;
        let table = *object.cast::<*const *const c_void>();
        let f: unsafe extern "C" fn(Object $(, $kind)*) -> $result = std::mem::transmute(*table.add($place));
        f(object $(, $value)*)
    }};
}

/// One reference to an object, given up when this is dropped.
pub struct Held(Object);
impl Held {
    /// # Safety
    /// It has to be an object, which is alive now.
    pub unsafe fn keep(object: Object) -> Held {
        // SAFETY: as the caller promises.
        unsafe { call!(object, 1, () -> u32,) };
        Held(object)
    }
}
impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: this reference was ours, so it is still alive.
        unsafe { call!(self.0, 2, () -> u32,) };
    }
}

fn failed(what: &str) -> Error {
    Error::other(format!("Direct3D 12: {what} failed"))
}

/// Runs what makes an object, and takes the reference to it.
fn made(what: &str, make: impl FnOnce(*mut Object) -> HResult) -> Result<Held> {
    let mut object = null_mut();
    if make(&mut object) < 0 || object.is_null() {
        return Err(failed(what));
    }
    Ok(Held(object))
}

/// A texture on the GPU, and a descriptor others can open it by.
pub struct Shared {
    texture: Held,
    pub fd: OwnedFd,
}

pub struct Device {
    fence: Held,
    list: Held,
    allocator: Held,
    queue: Held,
    device: Held,
    copies: u64,
}

fn library(name: &CStr) -> Result<*mut c_void> {
    // Opened privately: the two define functions of the same names.
    // SAFETY: a terminated name.
    let at = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if at.is_null() {
        Err(failed("loading it"))
    } else {
        Ok(at)
    }
}

fn function(library: *mut c_void, name: &CStr) -> Result<*mut c_void> {
    // SAFETY: an open library and a terminated name.
    let at = unsafe { libc::dlsym(library, name.as_ptr()) };
    if at.is_null() {
        Err(failed("finding a function"))
    } else {
        Ok(at)
    }
}

impl Device {
    /// Opens the first GPU with this in its name, the way Mesa picks one.
    pub fn open(name: &str) -> Result<Device> {
        type CreateFactory = unsafe extern "C" fn(&Guid, *mut Object) -> HResult;
        type CreateDevice = unsafe extern "C" fn(Object, i32, &Guid, *mut Object) -> HResult;
        // SAFETY: calls as Direct3D's headers declare them, on objects that
        // are held until they were made.
        unsafe {
            let at = function(library(c"libdxcore.so")?, c"DXCoreCreateAdapterFactory")?;
            let create_factory: CreateFactory = std::mem::transmute(at);
            let at = function(library(c"libd3d12.so")?, c"D3D12CreateDevice")?;
            let create_device: CreateDevice = std::mem::transmute(at);
            let factory = made("listing GPUs", |to| create_factory(&ADAPTER_FACTORY, to))?;
            let adapters = made(
                "listing GPUs",
                |to| call!(factory.0, 3, (u32, &Guid, &Guid, *mut Object) -> HResult, 1, &DOES_GRAPHICS, &ADAPTER_LIST, to),
            )?;
            let count = call!(adapters.0, 4, () -> u32,);
            let mut adapter = None;
            for i in 0..count {
                let a = made(
                    "opening a GPU",
                    |to| call!(adapters.0, 3, (u32, &Guid, *mut Object) -> HResult, i, &ADAPTER, to),
                )?;
                let mut text = [0u8; 256];
                call!(a.0, 6, (u32, usize, *mut c_void) -> HResult, 2, text.len() - 1, text.as_mut_ptr().cast());
                let text = CStr::from_bytes_until_nul(&text)
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_lowercase();
                if text.contains(&name.to_lowercase()) {
                    adapter = Some(a);
                    break;
                }
            }
            let adapter = adapter.ok_or_else(|| failed("finding the GPU"))?;
            let device = made("opening the GPU", |to| create_device(adapter.0, 0xb000, &DEVICE, to))?;
            let d = device.0;
            let kind = [COPY_QUEUE, 0, 0, 0];
            let queue = made(
                "making a queue",
                |to| call!(d, 8, (*const u32, &Guid, *mut Object) -> HResult, kind.as_ptr(), &QUEUE, to),
            )?;
            let allocator = made(
                "making an allocator",
                |to| call!(d, 9, (u32, &Guid, *mut Object) -> HResult, COPY_QUEUE, &ALLOCATOR, to),
            )?;
            let list = made(
                "making a list",
                |to| call!(d, 12, (u32, u32, Object, Object, &Guid, *mut Object) -> HResult, 0, COPY_QUEUE, allocator.0, null_mut(), &LIST, to),
            )?;
            let fence = made(
                "making a fence",
                |to| call!(d, 36, (u64, u32, &Guid, *mut Object) -> HResult, 0, 0, &FENCE, to),
            )?;
            if call!(list.0, 9, () -> HResult,) < 0 {
                return Err(failed("closing a list")); // it starts out open
            }
            Ok(Device {
                fence,
                list,
                allocator,
                queue,
                device,
                copies: 0,
            })
        }
    }

    pub fn shared_texture(&self, format: u32, width: u32, height: u32) -> Result<Shared> {
        let heap = Heap {
            kind: 1,
            ..Default::default()
        };
        let t = Texture {
            dimension: 3,
            width: width.into(),
            height,
            depth: 1,
            mips: 1,
            format,
            samples: 1,
            flags: FOR_OPENGL,
            ..Default::default()
        };
        const SHARED: u32 = 1;
        const ALL_RIGHTS: u32 = 0x1000_0000;
        // SAFETY: as in `open`; the structs outlive the calls.
        unsafe {
            let texture = made("making a texture", |to| {
                call!(self.device.0, 27, (&Heap, u32, &Texture, u32, *const c_void, &Guid, *mut Object) -> HResult,
                    &heap, SHARED, &t, 0, null(), &RESOURCE, to)
            })?;
            let mut handle: Object = null_mut();
            let r = call!(self.device.0, 31, (Object, *const c_void, u32, *const c_void, *mut Object) -> HResult,
                texture.0, null(), ALL_RIGHTS, null(), &mut handle);
            if r < 0 {
                return Err(failed("sharing a texture"));
            }
            // On Linux the handle is a descriptor, and ours to close.
            let fd = OwnedFd::from_raw_fd(handle as isize as RawFd);
            Ok(Shared { texture, fd })
        }
    }

    /// Copies brightness and colour of a picture to a texture each, and waits
    /// until it's done. The picture may be larger, with padding right and below.
    pub fn split_planes(&mut self, from: &Held, to: [&Shared; 2], width: u32, height: u32) -> Result<()> {
        let fine = |r: HResult| {
            if r < 0 {
                Err(failed("copying a picture"))
            } else {
                Ok(())
            }
        };
        let place = |resource, plane| Place {
            resource,
            kind: 0,
            which: [plane, 0, 0, 0],
        };
        // SAFETY: as in `open`. The wait at the end keeps all in use alive.
        unsafe {
            fine(call!(self.allocator.0, 8, () -> HResult,))?;
            fine(call!(self.list.0, 10, (Object, Object) -> HResult, self.allocator.0, null_mut()))?;
            for (i, to) in to.iter().enumerate() {
                let (target, source) = (place(to.texture.0, 0), place(from.0, i as u64));
                let part = [0, 0, 0, width >> i, height >> i, 1];
                call!(self.list.0, 16, (&Place, u32, u32, u32, &Place, *const u32) -> (), &target, 0, 0, 0, &source, part.as_ptr());
            }
            fine(call!(self.list.0, 9, () -> HResult,))?;
            call!(self.queue.0, 10, (u32, *const Object) -> (), 1, &self.list.0);
            self.copies += 1;
            fine(call!(self.queue.0, 14, (Object, u64) -> HResult, self.fence.0, self.copies))?;
            fine(call!(self.fence.0, 9, (u64, Object) -> HResult, self.copies, null_mut()))
        }
    }

    /// Mesa has the same device as we do. So its calls can be seen, by
    /// replacing them in the table of functions.
    pub fn watch_mesa(&self) -> Result<()> {
        const ALLOCATOR_AT: usize = 9;
        const TEXTURE_AT: usize = 76;
        // SAFETY: the table has over 76 places, all of functions, and is only
        // changed here, before Mesa uses the device in another thread.
        unsafe {
            let table = *self.device.0.cast::<*mut *mut c_void>();
            let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            let start = table.add(ALLOCATOR_AT) as usize & !(page - 1);
            let size = table.add(TEXTURE_AT + 1) as usize - start;
            let protect = |how| match libc::mprotect(start as *mut c_void, size, how) {
                0 => Ok(()),
                _ => Err(Error::last_os_error()),
            };
            protect(libc::PROT_READ | libc::PROT_WRITE)?;
            for (at, ours, theirs) in [
                (ALLOCATOR_AT, create_or_reuse as *mut c_void, &CREATE_ALLOCATOR),
                (TEXTURE_AT, create_and_remember as *mut c_void, &CREATE_TEXTURE),
            ] {
                theirs.store(*table.add(at) as usize, Ordering::Release);
                *table.add(at) = ours;
            }
            protect(libc::PROT_READ)
        }
    }
}

type CreateAllocator = unsafe extern "C" fn(Object, u32, *const Guid, *mut Object) -> HResult;
type CreateTexture = unsafe extern "C" fn(
    Object,
    *const c_void,
    u32,
    *const c_void,
    u32,
    *const c_void,
    Object,
    u32,
    *const c_void,
    *const Guid,
    *mut Object,
) -> HResult;
static CREATE_ALLOCATOR: AtomicUsize = AtomicUsize::new(0);
static CREATE_TEXTURE: AtomicUsize = AtomicUsize::new(0);

/// The first use of an allocator takes 20 to 30 ms, and Mesa makes 36 new ones
/// for every video, so each would start slowly. So the ones Mesa makes are
/// kept here, and its next call gets those that it is done with. `warm_up` in
/// decoder.rs lets it use some before the first video.
static KEPT: Mutex<Vec<(usize, u32)>> = Mutex::new(Vec::new());

unsafe extern "C" fn create_or_reuse(this: Object, kind: u32, id: *const Guid, to: *mut Object) -> HResult {
    // SAFETY: called by Mesa as the function it replaces, which is set by then.
    unsafe {
        let create: CreateAllocator = std::mem::transmute(CREATE_ALLOCATOR.load(Ordering::Acquire));
        if to.is_null() || *id != ALLOCATOR {
            return create(this, kind, id, to);
        }
        let mut kept = KEPT.lock().unwrap();
        for &(a, _) in kept.iter().filter(|(_, k)| *k == kind) {
            let a = a as Object;
            if call!(a, 1, () -> u32,) == 2 {
                *to = a; // only this list still had it
                return 0;
            }
            call!(a, 2, () -> u32,);
        }
        let r = create(this, kind, id, to);
        if r >= 0 && kept.len() < 256 {
            call!(*to, 1, () -> u32,);
            kept.push((*to as usize, kind));
        }
        r
    }
}

/// Mesa has no way to share the pictures it decodes, nor to ask for the
/// texture that a picture is in. So this remembers the last one it made.
static NEW_PICTURE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

/// The texture of the last picture Mesa made since this was last asked.
pub fn take_new_picture() -> Option<Held> {
    let new = NEW_PICTURE.swap(null_mut(), Ordering::AcqRel);
    // SAFETY: Mesa made it within the call that was just finished and
    // still has it.
    (!new.is_null()).then(|| unsafe { Held::keep(new) })
}

unsafe extern "C" fn create_and_remember(
    this: Object,
    heap: *const c_void,
    flags: u32,
    t: *const c_void,
    layout: u32,
    clear: *const c_void,
    session: Object,
    casts: u32,
    formats: *const c_void,
    id: *const Guid,
    to: *mut Object,
) -> HResult {
    // SAFETY: called by Mesa as the function it replaces, which is set by then.
    unsafe {
        let create: CreateTexture = std::mem::transmute(CREATE_TEXTURE.load(Ordering::Acquire));
        let r = create(this, heap, flags, t, layout, clear, session, casts, formats, id, to);
        if r >= 0 && !to.is_null() && matches!((*t.cast::<Texture>()).format, NV12 | P010) {
            NEW_PICTURE.store(*to, Ordering::Release);
        }
        r
    }
}

const _: () = assert!(size_of::<Place>() == 48 && size_of::<Texture>() == 56 && size_of::<c_char>() == 1);
