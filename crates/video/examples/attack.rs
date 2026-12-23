//! Tries to get more out of the decoder than it should give. For development:
//!   attack locks         what a decoder that was taken over could still do
//!   attack requests N    N broken requests; the decoder logs it if it crashes

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn main() {
    let args: Vec<_> = std::env::args().collect();
    let bad = match args.get(2).and_then(|n| n.parse().ok()) {
        Some(count) => attack::requests(count),
        None => attack::locks(),
    };
    std::process::exit(bad.into());
}

#[cfg(target_os = "linux")]
#[allow(non_upper_case_globals)] // the C interfaces' names, in patterns
mod attack {
    use std::ffi::CString;
    use std::fs::File;
    use std::io::Error;
    use std::net::Shutdown;
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;
    use winarny_sys::va::*;
    use winarny_video::check::CODECS;
    use winarny_video::protocol::*;

    fn can_read(path: &str) -> bool {
        // SAFETY: a terminated path; the descriptor is closed again.
        unsafe {
            let path = CString::new(path).unwrap();
            let fd = libc::open(path.as_ptr(), libc::O_RDONLY);
            fd >= 0 && libc::close(fd) == 0
        }
    }
    fn can_write(path: &str, create: bool) -> bool {
        File::options()
            .read(true)
            .write(true)
            .create(create)
            .truncate(false)
            .open(path)
            .is_ok()
    }

    pub fn locks() -> bool {
        let home = std::env::var("HOME").unwrap();
        let new = "/tmp/winarny-attack";
        // SAFETY: plain calls, here and below, with constants.
        let socket = |kind| unsafe { libc::socket(kind, libc::SOCK_STREAM, 0) } >= 0;
        println!(
            "  (before: home {}, /tmp {}, socket {})",
            can_read(&home),
            can_write(new, true),
            socket(libc::AF_INET)
        );
        let _ = std::fs::remove_file(new);
        winarny_video::lock::down().expect("locking down");
        // SAFETY: as above; none of these changes anything if it works.
        let (start, stop, debug) = unsafe {
            let program = c"/usr/bin/true".as_ptr();
            libc::execv(program, [program, std::ptr::null()].as_ptr());
            let why = Error::last_os_error().raw_os_error();
            (
                !matches!(why, Some(libc::EPERM | libc::EACCES)),
                libc::kill(libc::getppid(), 0) == 0,
                libc::ptrace(libc::PTRACE_ATTACH, libc::getppid(), 0, 0) == 0,
            )
        };
        let mut bad = false;
        for (what, allowed) in [
            ("read the home folder", can_read(&home)),
            ("read a file in it", can_read(&format!("{home}/.bashrc"))),
            ("read Windows' files", can_read("/mnt/c/Windows/win.ini")),
            ("read /etc/passwd", can_read("/etc/passwd")),
            (
                "read other programs' memory",
                can_read("/proc/1/maps") || can_write("/proc/self/mem", false),
            ),
            ("write to /tmp", can_write(new, true)),
            ("open the internet", socket(libc::AF_INET)),
            ("open the desktop's sockets", socket(libc::AF_UNIX)),
            ("start a program", start),
            ("stop another program", stop),
            ("debug another program", debug),
        ] {
            println!("  {what:44} {}", if allowed { "ALLOWED" } else { "refused" });
            bad |= allowed;
        }
        let gpu = can_write("/dev/dxg", false);
        println!(
            "  {:44} {}",
            "open the GPU, which it needs",
            if gpu { "allowed" } else { "REFUSED" }
        );
        bad
    }

    struct Chance(u64);
    impl Chance {
        fn any(&mut self) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 24) as u32
        }
        fn some(&mut self, n: u32) -> u32 {
            if n == 0 { 0 } else { self.any() % n }
        }
        fn either(&mut self, id: u32) -> u32 {
            if self.some(2) == 0 { VA_INVALID_ID } else { id }
        }
    }

    /// Sends what looks like a request; None if the decoder hung up.
    fn request(s: &UnixStream, mut head: Head, data: &[u8]) -> Option<(u32, u32)> {
        let s = s.as_raw_fd();
        head.size = data.len() as u32;
        let mut reply = [0; size_of::<Head>()];
        send_all(s, bytes(&[head])).and_then(|()| send_all(s, data)).ok()?;
        receive_with(s, &mut reply).ok()?;
        let reply: Head = read(&reply)?;
        let mut rest = vec![0; reply.size as usize];
        receive_all(s, &mut rest).ok()?;
        Some((reply.op, read(&rest).unwrap_or(reply.arg[0])))
    }

    /// Makes the fields that are checked pass; the rest stays nonsense.
    fn look_fine(c: &mut Chance, k: usize, surface: u32, data: &mut [u8]) {
        match CODECS[k].profile {
            VAProfileHEVCMain | VAProfileHEVCMain10 => {
                let mut p: VAPictureParameterBufferHEVC = read(data).unwrap();
                p.CurrPic.picture_id = surface;
                for (i, r) in p.ReferenceFrames.iter_mut().enumerate() {
                    r.picture_id = if i > 0 && c.some(8) > 0 { surface } else { VA_INVALID_ID };
                    r.flags = if c.some(2) > 0 { 0 } else { c.some(64) };
                }
                (p.pic_width_in_luma_samples, p.pic_height_in_luma_samples) = (256, 256);
                p.log2_min_luma_coding_block_size_minus3 = c.some(2) as u8;
                p.log2_diff_max_min_luma_coding_block_size = 1 + c.some(2) as u8;
                p.num_tile_columns_minus1 = c.some(20) as u8;
                p.num_tile_rows_minus1 = c.some(22) as u8;
                p.sps_max_dec_pic_buffering_minus1 = c.some(16) as u8;
                // SAFETY: a union of a number and its bits.
                unsafe { p.pic_fields.bits.set_chroma_format_idc(1) };
                let depth = if k == 4 { 2 } else { 0 };
                (p.bit_depth_luma_minus8, p.bit_depth_chroma_minus8) = (depth, depth);
                write(data, &p);
            }
            VAProfileVP9Profile0 | VAProfileVP9Profile2 => {
                let mut p: VADecPictureParameterBufferVP9 = read(data).unwrap();
                p.reference_frames = std::array::from_fn(|_| c.either(surface));
                (p.frame_width, p.frame_height) = (256, 256);
                // SAFETY: as above.
                unsafe {
                    p.pic_fields.bits.set_subsampling_x(1);
                    p.pic_fields.bits.set_subsampling_y(1);
                }
                p.log2_tile_columns = c.some(7) as u8;
                p.log2_tile_rows = c.some(3) as u8;
                p.bit_depth = if k == 6 { 10 } else { 8 };
                write(data, &p);
            }
            VAProfileAV1Profile0 => {
                let mut p: VADecPictureParameterBufferAV1 = read(data).unwrap();
                p.current_frame = surface;
                p.current_display_picture = VA_INVALID_ID;
                p.ref_frame_map = std::array::from_fn(|_| c.either(surface));
                p.ref_frame_idx = std::array::from_fn(|_| c.some(8) as u8);
                (p.frame_width_minus1, p.frame_height_minus1) = (255, 255);
                // Up to four, as more don't fit; now and then any number.
                let most = if c.some(10) == 0 { 63 } else { 4 };
                (p.tile_cols, p.tile_rows) = (1 + c.some(most) as u8, 1 + c.some(most) as u8);
                p.primary_ref_frame = c.some(8) as u8;
                p.superres_scale_denominator = 8 + c.some(9) as u8;
                p.context_update_tile_id = c.some(u32::from(p.tile_cols) * u32::from(p.tile_rows)) as u16;
                p.bit_depth_idx = 0;
                // SAFETY: as above.
                unsafe {
                    p.seq_info_fields.fields.set_mono_chrome(0);
                    if c.some(4) > 0 {
                        p.pic_info_fields.bits.set_uniform_tile_spacing_flag(1);
                    }
                }
                write(data, &p);
            }
            _ => {
                let mut p: VAPictureParameterBufferH264 = read(data).unwrap();
                p.CurrPic.picture_id = surface;
                for r in &mut p.ReferenceFrames {
                    r.picture_id = c.either(surface);
                }
                (p.picture_width_in_mbs_minus1, p.picture_height_in_mbs_minus1) = (15, 15);
                p.num_ref_frames = c.some(17) as u8;
                // SAFETY: as above.
                unsafe { p.seq_fields.bits.set_chroma_format_idc(1) };
                (p.bit_depth_luma_minus8, p.bit_depth_chroma_minus8) = (0, 0);
                write(data, &p);
            }
        }
    }

    /// Mostly the right shape, filled with nonsense.
    fn picture(c: &mut Chance, k: usize, surface: u32) -> Vec<u8> {
        let codec = &CODECS[k];
        let (size, slices) = (64 + c.some(3000), 1 + c.some(3));
        let mut all = Vec::new();
        for (kind, each, count) in [
            (VAPictureParameterBufferType, codec.picture as u32, 1),
            (VAIQMatrixBufferType, codec.matrix as u32, 1),
            (VASliceParameterBufferType, codec.slice as u32, slices),
            (VASliceDataBufferType, size, 1),
        ] {
            if each == 0 || c.some(60) == 0 {
                continue;
            }
            let mut part = [kind, each, count, u32::from(kind != VASliceParameterBufferType)];
            if c.some(60) == 0 {
                part[c.some(4) as usize] = c.any();
            }
            all.extend(bytes(&part));
            let mut data: Vec<u8> = (0..each * count)
                .map(|_| if c.some(4) > 0 { 0 } else { c.any() as u8 })
                .collect();
            if kind == VAPictureParameterBufferType && c.some(20) > 0 {
                look_fine(c, k, surface, &mut data); // so that it gets further
            }
            if kind == VASliceParameterBufferType {
                for slice in data.chunks_exact_mut(each as usize) {
                    if c.some(30) == 0 {
                        break;
                    }
                    let place = [c.some(size / 2), c.some(size / 2), 0];
                    slice[..12].copy_from_slice(bytes(&place));
                    if k == 3 || k == 4 {
                        let mut h: VASliceParameterBufferHEVC = read(slice).unwrap();
                        for r in h.RefPicList.iter_mut().flatten() {
                            *r = if c.some(40) > 0 { 0xff } else { c.some(15) as u8 };
                        }
                        h.num_ref_idx_l0_active_minus1 = c.some(15) as u8;
                        h.num_ref_idx_l1_active_minus1 = c.some(15) as u8;
                        write(slice, &h);
                    } else if k == 7 {
                        let mut a: VASliceParameterBufferAV1 = read(slice).unwrap();
                        (a.tile_row, a.tile_column) = (0, 0);
                        write(slice, &a);
                    }
                }
            }
            all.extend(data);
            all.resize(padded(all.len() as u64) as usize, 0);
        }
        if c.some(60) == 0 {
            all.truncate(c.some(all.len() as u32) as usize);
        }
        all
    }

    pub fn requests(count: u32) -> bool {
        let at = address().unwrap();
        // To repeat a run, give it the seed that one printed.
        let seed = std::env::var("SEED")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(|| {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
                now.unwrap().as_nanos() as u64 | 1
            });
        println!("  seed {seed}");
        let c = &mut Chance(seed);
        let (mut hung_up, mut accepted, mut pictures) = (0, 0, 0);
        let mut line: Option<UnixStream> = None;
        // Config, surface and context for each codec.
        let mut ids = [[0u32; 3]; 8];
        for i in 0..count {
            let s = line.take().unwrap_or_else(|| {
                let s = UnixStream::connect(&at).expect("nobody answers");
                for (k, ids) in ids.iter_mut().enumerate() {
                    let fourcc = if k == 4 || k == 6 {
                        VA_FOURCC_P010
                    } else {
                        VA_FOURCC_NV12
                    };
                    let make = |op, arg| {
                        let (status, id) = request(&s, Head { op, size: 0, arg }, &[]).expect("hung up");
                        assert_eq!(status, 0, "can't prepare {k}");
                        id
                    };
                    let config = make(
                        op::CREATE_CONFIG,
                        [CODECS[k].profile as u32, VAEntrypointVLD, 0, 0, 0, 0],
                    );
                    let surface = make(op::CREATE_SURFACES, [256, 256, 1, fourcc, 0, 0]);
                    let context = make(op::CREATE_CONTEXT, [config, 256, 256, 1, 0, 0]);
                    *ids = [config, surface, context];
                }
                s
            });
            let k = c.some(8) as usize;
            let mut head = Head {
                op: if c.some(20) > 0 {
                    c.some(op::EXPORT + 1)
                } else {
                    c.any()
                },
                size: 0,
                arg: std::array::from_fn(|_| match c.some(6) {
                    0 => c.any(),
                    1 => 0u32.wrapping_sub(c.some(3)),
                    n @ 2..=4 => ids[c.some(8) as usize][n as usize - 2],
                    _ => c.some(300),
                }),
            };
            let destroys = [op::DESTROY_CONTEXT, op::DESTROY_SURFACES, op::DESTROY_CONFIG];
            if destroys.contains(&head.op) && c.some(8) > 0 {
                head.op = op::PICTURE; // else nothing is left to try
            }
            let data = if head.op == op::PICTURE {
                (head.arg[0], head.arg[1]) = (ids[k][2], ids[k][1]);
                picture(c, k, ids[k][1])
            } else {
                let size = if c.some(4) > 0 { c.some(600) * 4 } else { c.some(3000) };
                let words = (0..size.div_ceil(4)).map(|_| match c.some(6) {
                    0 | 1 => c.any(),
                    2 | 3 => c.some(4),
                    _ => c.some(70000),
                });
                bytes(&words.collect::<Vec<_>>())[..size as usize].to_vec()
            };
            if c.some(3000) == 0 {
                head.size = c.any(); // promises more than it sends
                let _ = send_all(s.as_raw_fd(), bytes(&[head]));
                let _ = s.shutdown(Shutdown::Write);
                continue;
            }
            match request(&s, head, &data) {
                Some((status, _)) => {
                    accepted += u32::from(status == 0);
                    pictures += u32::from(status == 0 && head.op == op::PICTURE);
                    line = Some(s);
                }
                None => {
                    hung_up += 1;
                    println!("  hung up at {i}: op {}, codec {k}", head.op);
                    if hung_up > 5 {
                        return true;
                    }
                }
            }
        }
        println!("  {count} requests: {accepted} accepted, {pictures} of them pictures, hung up {hung_up} times");
        hung_up > 0
    }
}
