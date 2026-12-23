//! What the driver, inside a program such as Firefox, asks of the decoder.
//! Each request gets one reply. Both sides are built together and run on one
//! machine.

use std::io::{Error, ErrorKind, Result};
use std::mem::{size_of, zeroed};
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use winarny_sys::va::*;

/// The requests: what is in `Head::arg`; what follows -> what comes back, in
/// `arg` or after the reply.
pub mod op {
    /// -> limits; name of the driver
    pub const HELLO: u32 = 0;
    /// -> VAProfile[]
    pub const PROFILES: u32 = 1;
    /// profile -> VAEntrypoint[]
    pub const ENTRYPOINTS: u32 = 2;
    /// profile, entrypoint; VAConfigAttrib[] -> the same
    pub const GET_ATTRIBUTES: u32 = 3;
    /// profile, entrypoint; VAConfigAttrib[] -> id
    pub const CREATE_CONFIG: u32 = 4;
    /// id
    pub const DESTROY_CONFIG: u32 = 5;
    /// id -> profile, entrypoint; VAConfigAttrib[]
    pub const QUERY_CONFIG: u32 = 6;
    /// config -> VASurfaceAttrib[]
    pub const SURFACE_ATTRIBUTES: u32 = 7;
    /// -> VAImageFormat[]
    pub const IMAGE_FORMATS: u32 = 8;
    /// width, height, count, fourcc -> VASurfaceID[]
    pub const CREATE_SURFACES: u32 = 9;
    /// VASurfaceID[]
    pub const DESTROY_SURFACES: u32 = 10;
    /// config, width, height, flag; VASurfaceID[] -> id
    pub const CREATE_CONTEXT: u32 = 11;
    /// id
    pub const DESTROY_CONTEXT: u32 = 12;
    /// context, surface; Part and its data, repeated
    pub const PICTURE: u32 = 13;
    /// surface
    pub const SYNC: u32 = 14;
    /// surface -> width, height, fourcc, pitch; 2 descriptors
    pub const EXPORT: u32 = 15;
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Head {
    /// In a reply, the VAStatus.
    pub op: u32,
    /// Of what follows.
    pub size: u32,
    pub arg: [u32; 6],
}

/// A buffer of a picture, followed by its data, padded to 8 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Part {
    pub kind: u32,
    /// `count` elements of `size` bytes.
    pub size: u32,
    pub count: u32,
    /// Of one call to vaRenderPicture.
    pub last: u32,
}

pub const MOST_BYTES: usize = 64 << 20;

pub fn padded(n: u64) -> u64 {
    (n + 7) & !7
}

/// # Safety
/// Every pattern of bytes has to be a value of the type.
pub unsafe trait Plain: Copy {}
macro_rules! plain {
    ($($t:ty),* $(,)?) => { $(
        // SAFETY: C structs of numbers, unions of those, and raw pointers.
        unsafe impl Plain for $t {}
    )* };
}
plain!(
    u8,
    i32,
    u32,
    Head,
    Part,
    VAConfigAttrib,
    VASurfaceAttrib,
    VAImageFormat,
    VAPictureParameterBufferH264,
    VAIQMatrixBufferH264,
    VASliceParameterBufferH264,
    VAPictureParameterBufferHEVC,
    VAIQMatrixBufferHEVC,
    VASliceParameterBufferHEVC,
    VADecPictureParameterBufferVP9,
    VASliceParameterBufferVP9,
    VADecPictureParameterBufferAV1,
    VASliceParameterBufferAV1,
);

pub fn bytes<T: Plain>(list: &[T]) -> &[u8] {
    // SAFETY: the same memory, which is initialised: values that go through
    // here were made from bytes or zeroes, padding included.
    unsafe { std::slice::from_raw_parts(list.as_ptr().cast(), size_of_val(list)) }
}

/// All zeroes, which `Plain` makes a value.
pub fn zero<T: Plain>() -> T {
    // SAFETY: as the trait promises.
    unsafe { zeroed() }
}

/// The value that the data begins with.
pub fn read<T: Plain>(data: &[u8]) -> Option<T> {
    let from = data.get(..size_of::<T>())?;
    // SAFETY: long enough, and any bytes make a T.
    Some(unsafe { from.as_ptr().cast::<T>().read_unaligned() })
}

/// All of the data as values, if it divides evenly.
pub fn list<T: Plain>(data: &[u8]) -> Option<Vec<T>> {
    let whole = data.len().is_multiple_of(size_of::<T>());
    whole.then(|| data.chunks_exact(size_of::<T>()).filter_map(read).collect())
}

/// Overwrites what the data begins with.
pub fn write<T: Plain>(data: &mut [u8], value: &T) {
    data[..size_of::<T>()].copy_from_slice(bytes(std::slice::from_ref(value)));
}

/// Where the decoder listens.
pub fn address() -> Result<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").ok_or(ErrorKind::NotFound)?;
    Ok(PathBuf::from(dir).join("winarny-video"))
}

fn again(n: isize) -> Result<Option<usize>> {
    match n {
        0 => Err(ErrorKind::UnexpectedEof.into()),
        1.. => Ok(Some(n as usize)),
        _ => match Error::last_os_error() {
            e if e.kind() == ErrorKind::Interrupted => Ok(None),
            e => Err(e),
        },
    }
}

pub fn send_all(s: RawFd, mut data: &[u8]) -> Result<()> {
    while !data.is_empty() {
        // SAFETY: reads from the slice only.
        let n = unsafe { libc::send(s, data.as_ptr().cast(), data.len(), libc::MSG_NOSIGNAL) };
        if let Some(n) = again(n)? {
            data = &data[n..];
        }
    }
    Ok(())
}

pub fn receive_all(s: RawFd, mut data: &mut [u8]) -> Result<()> {
    while !data.is_empty() {
        // SAFETY: writes to the slice only.
        let n = unsafe { libc::recv(s, data.as_mut_ptr().cast(), data.len(), 0) };
        if let Some(n) = again(n)? {
            data = &mut data[n..];
        }
    }
    Ok(())
}

/// Room for a control message with a few descriptors, aligned as it has to be.
type Control = [u64; 8];

fn envelope(io: &mut libc::iovec, control: &mut Control) -> libc::msghdr {
    // SAFETY: a C struct for which zeroes mean nothing is there.
    let mut h: libc::msghdr = unsafe { zeroed() };
    h.msg_iov = io;
    h.msg_iovlen = 1;
    h.msg_control = control.as_mut_ptr().cast();
    h.msg_controllen = size_of::<Control>();
    h
}

/// Sends data that descriptors go along with.
pub fn send_with(s: RawFd, data: &[u8], fds: &[RawFd]) -> Result<()> {
    assert!(!data.is_empty() && fds.len() <= 4);
    let mut control = Control::default();
    let mut io = libc::iovec {
        iov_base: data.as_ptr().cast_mut().cast(),
        iov_len: data.len(),
    };
    let mut h = envelope(&mut io, &mut control);
    let size = size_of_val(fds) as u32;
    // SAFETY: the control message fits, as checked above.
    unsafe {
        h.msg_controllen = libc::CMSG_SPACE(size) as usize;
        let c = libc::CMSG_FIRSTHDR(&h);
        (*c).cmsg_level = libc::SOL_SOCKET;
        (*c).cmsg_type = libc::SCM_RIGHTS;
        (*c).cmsg_len = libc::CMSG_LEN(size) as usize;
        std::ptr::copy_nonoverlapping(fds.as_ptr().cast(), libc::CMSG_DATA(c), size as usize);
    }
    loop {
        // SAFETY: all that it points to is alive.
        let n = unsafe { libc::sendmsg(s, &h, libc::MSG_NOSIGNAL) };
        if let Some(n) = again(n)? {
            return send_all(s, &data[n..]);
        }
    }
}

/// Fills `data`, and returns the descriptors that came along.
pub fn receive_with(s: RawFd, data: &mut [u8]) -> Result<Vec<OwnedFd>> {
    let mut control = Control::default();
    let mut io = libc::iovec {
        iov_base: data.as_mut_ptr().cast(),
        iov_len: data.len(),
    };
    let mut h = envelope(&mut io, &mut control);
    let n = loop {
        // SAFETY: all that it points to is alive and may be written.
        let n = unsafe { libc::recvmsg(s, &mut h, libc::MSG_CMSG_CLOEXEC) };
        if let Some(n) = again(n)? {
            break n;
        }
    };
    let mut fds = Vec::new();
    // SAFETY: the kernel filled the control buffer, and says how far.
    unsafe {
        let c = libc::CMSG_FIRSTHDR(&h);
        if !c.is_null() && (*c).cmsg_level == libc::SOL_SOCKET && (*c).cmsg_type == libc::SCM_RIGHTS {
            let size = (*c).cmsg_len - libc::CMSG_LEN(0) as usize;
            let from = libc::CMSG_DATA(c).cast::<RawFd>();
            for i in 0..size / size_of::<RawFd>() {
                fds.push(OwnedFd::from_raw_fd(from.add(i).read_unaligned()));
            }
        }
    }
    receive_all(s, &mut data[n..])?;
    Ok(fds)
}
