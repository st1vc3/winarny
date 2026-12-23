//! What programs ask for may come from a hostile web page, so all of it is
//! checked before Mesa, which mostly doesn't, gets to see it.

use crate::protocol::{Part, padded, read, write};
use std::mem::size_of;
use std::ops::Range;
use winarny_sys::va::*;

/// What the buffers of a codec look like.
pub struct Codec {
    pub profile: VAProfile,
    pub picture: usize,
    /// 0 for none.
    pub matrix: usize,
    pub slice: usize,
    pub most_slices: u32,
}

const fn codec<P, M, S>(profile: VAProfile, most_slices: u32) -> Codec {
    Codec {
        profile,
        picture: size_of::<P>(),
        matrix: size_of::<M>(),
        slice: size_of::<S>(),
        most_slices,
    }
}
const fn h264(profile: VAProfile) -> Codec {
    codec::<VAPictureParameterBufferH264, VAIQMatrixBufferH264, VASliceParameterBufferH264>(profile, 128)
}
const fn hevc(profile: VAProfile) -> Codec {
    codec::<VAPictureParameterBufferHEVC, VAIQMatrixBufferHEVC, VASliceParameterBufferHEVC>(profile, 600)
}
const fn vp9(profile: VAProfile) -> Codec {
    codec::<VADecPictureParameterBufferVP9, (), VASliceParameterBufferVP9>(profile, 1)
}

pub const CODECS: [Codec; 8] = [
    h264(VAProfileH264ConstrainedBaseline),
    h264(VAProfileH264Main),
    h264(VAProfileH264High),
    hevc(VAProfileHEVCMain),
    hevc(VAProfileHEVCMain10),
    vp9(VAProfileVP9Profile0),
    vp9(VAProfileVP9Profile2),
    codec::<VADecPictureParameterBufferAV1, (), VASliceParameterBufferAV1>(VAProfileAV1Profile0, 256),
];

pub fn find_codec(profile: u32) -> Option<&'static Codec> {
    CODECS.iter().find(|c| c.profile as u32 == profile)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

/// What a surface is, as far as pictures care.
#[derive(Clone, Copy)]
pub struct Kind {
    pub size: Size,
    pub fourcc: u32,
}

/// A picture to be decoded: into which surface, and what the others are.
pub struct Job<'a> {
    pub profile: VAProfile,
    pub context: Size,
    pub target: VASurfaceID,
    pub surfaces: &'a dyn Fn(VASurfaceID) -> Option<Kind>,
}

/// One buffer for the driver.
pub struct Checked {
    pub part: Part,
    pub data: Range<usize>,
}

impl Job<'_> {
    /// Takes a request apart. Changes what Mesa would misunderstand. None if
    /// anything is wrong with it.
    pub fn check(&self, data: &mut [u8]) -> Option<Vec<Checked>> {
        const MOST_PARTS: usize = 2048;
        let codec = find_codec(self.profile as u32)?;
        let target = (self.surfaces)(self.target)?;
        let mut parts = Vec::new();
        let mut picture: Option<Range<usize>> = None;
        let mut waiting: Option<Range<usize>> = None; // slices whose data is next
        let (mut at, mut slices) = (0, 0u32);
        while at < data.len() {
            let part: Part = read(&data[at..])?;
            at += size_of::<Part>();
            let bytes = u64::from(part.size) * u64::from(part.count);
            if bytes == 0 || padded(bytes) > (data.len() - at) as u64 || parts.len() == MOST_PARTS {
                return None;
            }
            let here = at..at + bytes as usize;
            let (size, one) = (part.size as usize, part.count == 1);
            let fine = match part.kind {
                VAPictureParameterBufferType => {
                    let first = picture.replace(here.clone()).is_none();
                    first && one && size == codec.picture && self.picture_fine(target, &mut data[here.clone()])?
                }
                VAIQMatrixBufferType => one && size == codec.matrix,
                VASliceParameterBufferType => {
                    let picture = &data[picture.clone()?];
                    slices = slices.checked_add(part.count)?;
                    waiting.replace(here.clone()).is_none()
                        && size == codec.slice
                        && slices <= codec.most_slices
                        && data[here.clone()]
                            .chunks_exact(size)
                            .all(|slice| self.slice_fine(picture, slice) == Some(true))
                }
                VASliceDataBufferType => {
                    data[waiting.take()?].chunks_exact(codec.slice).all(|slice| {
                        // Each codec's begin with size and offset.
                        read::<u32>(slice)
                            .zip(read::<u32>(&slice[4..]))
                            .is_some_and(|(size, offset)| u64::from(size) + u64::from(offset) <= bytes)
                    })
                }
                _ => false,
            };
            if !fine {
                return None;
            }
            parts.push(Checked { part, data: here });
            at += padded(bytes) as usize;
        }
        (picture.is_some() && waiting.is_none() && slices > 0).then_some(parts)
    }

    fn exists(&self, id: VASurfaceID) -> bool {
        id == VA_INVALID_ID || (self.surfaces)(id).is_some()
    }

    /// Whether a picture it refers to exists, of the same kind and size.
    fn alike(&self, id: VASurfaceID, target: Kind) -> bool {
        id == VA_INVALID_ID
            || (self.surfaces)(id).is_some_and(|s| {
                s.fourcc == target.fourcc && s.size.width >= target.size.width && s.size.height >= target.size.height
            })
    }

    /// Checks what a picture says about itself. Mesa relies on it.
    fn picture_fine(&self, target: Kind, data: &mut [u8]) -> Option<bool> {
        let ten = target.fourcc == VA_FOURCC_P010;
        let (size, fine) = match self.profile {
            VAProfileHEVCMain | VAProfileHEVCMain10 => {
                let mut p: VAPictureParameterBufferHEVC = read(data)?;
                let mut fine = true;
                let mut lists = [0; 3];
                for r in &mut p.ReferenceFrames {
                    fine &= self.alike(r.picture_id, target);
                    if r.picture_id == VA_INVALID_ID {
                        r.flags = VA_PICTURE_HEVC_INVALID; // and in none of the lists
                    }
                    let kinds = [
                        VA_PICTURE_HEVC_RPS_ST_CURR_BEFORE,
                        VA_PICTURE_HEVC_RPS_ST_CURR_AFTER,
                        VA_PICTURE_HEVC_RPS_LT_CURR,
                    ];
                    for (count, kind) in lists.iter_mut().zip(kinds) {
                        *count += u32::from(r.flags & kind != 0);
                    }
                }
                write(data, &p);
                let block = u32::from(p.log2_min_luma_coding_block_size_minus3)
                    + 3
                    + u32::from(p.log2_diff_max_min_luma_coding_block_size);
                // SAFETY: a union of a number and its bits.
                let chroma = unsafe { p.pic_fields.bits }.chroma_format_idc();
                fine &= lists.iter().all(|&n| n <= 8)
                    && p.CurrPic.picture_id == self.target
                    && p.num_tile_columns_minus1 < 20
                    && p.num_tile_rows_minus1 < 22
                    && (4..=6).contains(&block)
                    && p.sps_max_dec_pic_buffering_minus1 < 16
                    && chroma == 1
                    && p.bit_depth_luma_minus8 == p.bit_depth_chroma_minus8
                    && p.bit_depth_luma_minus8 == if ten { 2 } else { 0 };
                let size = Size {
                    width: p.pic_width_in_luma_samples.into(),
                    height: p.pic_height_in_luma_samples.into(),
                };
                (size, fine)
            }
            VAProfileVP9Profile0 | VAProfileVP9Profile2 => {
                let p: VADecPictureParameterBufferVP9 = read(data)?;
                // SAFETY: a union of a number and its bits.
                let bits = unsafe { p.pic_fields.bits };
                // Those it refers to may be of another size.
                let fine = p.reference_frames.iter().all(|&id| self.exists(id))
                    && bits.subsampling_x() == 1
                    && bits.subsampling_y() == 1
                    && p.log2_tile_columns < 7
                    && p.log2_tile_rows < 3
                    && p.bit_depth == if ten { 10 } else { 8 };
                let size = Size {
                    width: p.frame_width.into(),
                    height: p.frame_height.into(),
                };
                (size, fine)
            }
            VAProfileAV1Profile0 => {
                let mut p: VADecPictureParameterBufferAV1 = read(data)?;
                let size = Size {
                    width: u32::from(p.frame_width_minus1) + 1,
                    height: u32::from(p.frame_height_minus1) + 1,
                };
                // SAFETY: unions of a number and its bits.
                let (sequence, picture) = unsafe { (p.seq_info_fields.fields, p.pic_info_fields.bits) };
                let scale = u32::from(p.superres_scale_denominator);
                let fine = p.ref_frame_map.iter().all(|&id| self.exists(id))
                    && p.ref_frame_idx.iter().all(|&i| i < 8)
                    && p.current_frame == self.target
                    && self.exists(p.current_display_picture)
                    && (1..=63).contains(&p.tile_cols)
                    && (1..=63).contains(&p.tile_rows)
                    && p.primary_ref_frame < 8
                    && (8..=16).contains(&scale)
                    && u32::from(p.context_update_tile_id) < u32::from(p.tile_cols) * u32::from(p.tile_rows)
                    && p.bit_depth_idx == u8::from(ten)
                    && sequence.mono_chrome() == 0;
                // Mesa works out the height of the last row of equal tiles from
                // the width of the picture. It takes sizes that are given as
                // they are.
                let coded = Size {
                    width: if fine && picture.use_superres() != 0 {
                        (size.width * 8 + scale / 2) / scale
                    } else {
                        size.width
                    },
                    height: size.height,
                };
                let fine = fine && tiles_fine(&mut p, coded);
                p.anchor_frames_num = 0;
                p.anchor_frames_list = std::ptr::null_mut(); // an address, and not one of ours
                write(data, &p);
                (size, fine)
            }
            _ => {
                let mut p: VAPictureParameterBufferH264 = read(data)?;
                let mut fine = true;
                for r in &mut p.ReferenceFrames {
                    fine &= self.alike(r.picture_id, target);
                    if r.picture_id == VA_INVALID_ID {
                        r.flags = VA_PICTURE_H264_INVALID;
                    }
                }
                write(data, &p);
                // SAFETY: a union of a number and its bits.
                let chroma = unsafe { p.seq_fields.bits }.chroma_format_idc();
                fine &= p.CurrPic.picture_id == self.target
                    && p.num_ref_frames <= 16
                    && chroma == 1
                    && p.bit_depth_luma_minus8 == 0
                    && p.bit_depth_chroma_minus8 == 0
                    && !ten;
                let size = Size {
                    width: (u32::from(p.picture_width_in_mbs_minus1) + 1) * 16,
                    height: (u32::from(p.picture_height_in_mbs_minus1) + 1) * 16,
                };
                (size, fine)
            }
        };
        // Whole blocks may go past the edge.
        let within = |size: Size, limit: Size| {
            size.width <= limit.width.next_multiple_of(64) && size.height <= limit.height.next_multiple_of(64)
        };
        Some(fine && size.width >= 16 && size.height >= 16 && within(size, self.context) && within(size, target.size))
    }

    /// The same for a slice, which may point into lists of the picture.
    fn slice_fine(&self, picture: &[u8], slice: &[u8]) -> Option<bool> {
        Some(match self.profile {
            VAProfileHEVCMain | VAProfileHEVCMain10 => {
                let s: VASliceParameterBufferHEVC = read(slice)?;
                let p: VAPictureParameterBufferHEVC = read(picture)?;
                s.num_ref_idx_l0_active_minus1 < 15
                    && s.num_ref_idx_l1_active_minus1 < 15
                    && s.RefPicList.iter().flatten().all(|&r| {
                        let frame = p.ReferenceFrames.get(usize::from(r));
                        r == 0xff || frame.is_some_and(|f| f.picture_id != VA_INVALID_ID)
                    })
            }
            VAProfileAV1Profile0 => {
                let s: VASliceParameterBufferAV1 = read(slice)?;
                let p: VADecPictureParameterBufferAV1 = read(picture)?;
                s.tile_row < p.tile_rows.into() && s.tile_column < p.tile_cols.into()
            }
            _ => true,
        })
    }
}

/// Whether the tiles cover the picture exactly. For equal tiles, writes down
/// the sizes they have, in superblocks less one.
fn tiles_fine(p: &mut VADecPictureParameterBufferAV1, size: Size) -> bool {
    // SAFETY: unions of a number and its bits.
    let (big, equal) = unsafe {
        (
            p.seq_info_fields.fields.use_128x128_superblock() != 0,
            p.pic_info_fields.bits.uniform_tile_spacing_flag() != 0,
        )
    };
    let block = if big { 128 } else { 64 };
    let ways = [
        (size.width, p.tile_cols, &mut p.width_in_sbs_minus_1),
        (size.height, p.tile_rows, &mut p.height_in_sbs_minus_1),
    ];
    for (length, tiles, sizes) in ways {
        let mut left = length.div_ceil(block);
        let each = left.div_ceil(u32::from(tiles).next_power_of_two());
        for size in &mut sizes[..usize::from(tiles)] {
            if equal {
                *size = left.min(each).saturating_sub(1) as u16;
            }
            let Some(rest) = left.checked_sub(u32::from(*size) + 1) else {
                return false;
            };
            left = rest;
        }
        if left != 0 {
            return false;
        }
    }
    // SAFETY: as above.
    unsafe { p.pic_info_fields.bits.set_uniform_tile_spacing_flag(0) };
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::zero;

    fn tiles(cols: u8, rows: u8, width: u32, height: u32) -> Option<(Vec<u16>, Vec<u16>)> {
        let mut p: VADecPictureParameterBufferAV1 = zero();
        (p.tile_cols, p.tile_rows) = (cols, rows);
        // SAFETY: a union of a number and its bits.
        unsafe { p.pic_info_fields.bits.set_uniform_tile_spacing_flag(1) };
        tiles_fine(&mut p, Size { width, height }).then(|| {
            (
                p.width_in_sbs_minus_1[..cols.into()].to_vec(),
                p.height_in_sbs_minus_1[..rows.into()].to_vec(),
            )
        })
    }

    #[test]
    fn equal_tiles_get_their_sizes() {
        // YouTube's 4K: the last row is what Mesa gets wrong.
        assert_eq!(tiles(4, 2, 3840, 2160), Some((vec![14; 4], vec![16, 16])));
        assert_eq!(tiles(2, 4, 2560, 1440), Some((vec![19; 2], vec![5, 5, 5, 4])));
        assert_eq!(tiles(1, 1, 640, 360), Some((vec![9], vec![5])));
        assert_eq!(tiles(63, 1, 640, 360), None); // more than there are blocks
    }

    #[test]
    fn requests_that_make_no_sense_are_refused() {
        let size = Size {
            width: 256,
            height: 256,
        };
        let there = |id| {
            (id == 7).then_some(Kind {
                size,
                fourcc: VA_FOURCC_NV12,
            })
        };
        let job = Job {
            profile: VAProfileH264Main,
            context: size,
            target: 7,
            surfaces: &there,
        };
        let part = |kind, data: &[u8], count: u32| {
            let size = data.len() as u32 / count;
            let head = Part {
                kind,
                size,
                count,
                last: 1,
            };
            let mut all = crate::protocol::bytes(&[head]).to_vec();
            all.extend(data);
            all.resize(padded(all.len() as u64) as usize, 0);
            all
        };
        let bytes = |p: &VAPictureParameterBufferH264| crate::protocol::bytes(std::slice::from_ref(p)).to_vec();
        let mut p: VAPictureParameterBufferH264 = zero();
        p.CurrPic.picture_id = 7;
        (p.picture_width_in_mbs_minus1, p.picture_height_in_mbs_minus1) = (15, 15);
        // SAFETY: a union of a number and its bits.
        unsafe { p.seq_fields.bits.set_chroma_format_idc(1) };
        p.ReferenceFrames.iter_mut().for_each(|r| r.picture_id = VA_INVALID_ID);
        let slice = |size: u32| {
            let mut s: VASliceParameterBufferH264 = zero();
            (s.slice_data_size, s.slice_data_offset) = (size, 4);
            crate::protocol::bytes(&[s]).to_vec()
        };
        let whole = |p: &VAPictureParameterBufferH264, size| {
            [
                part(VAPictureParameterBufferType, &bytes(p), 1),
                part(VASliceParameterBufferType, &slice(size), 1),
                part(VASliceDataBufferType, &[1; 20], 1),
            ]
        };
        let ok = |parts: &[Vec<u8>]| job.check(&mut parts.concat()).is_some();
        let good = whole(&p, 16);
        assert!(ok(&good));
        assert!(!ok(&good[..2]), "no data for the slice");
        assert!(!ok(&good[1..]), "no picture");
        assert!(!ok(&whole(&p, 17)), "a slice past the end");
        assert!(!ok(&[
            good[0].clone(),
            good[0].clone(),
            good[1].clone(),
            good[2].clone()
        ]));
        assert!(job.check(&mut good.concat()[..200]).is_none(), "cut short");
        p.ReferenceFrames[3].picture_id = 8;
        assert!(!ok(&whole(&p, 16)), "refers to nothing");
        p.ReferenceFrames[3].picture_id = 7;
        p.picture_width_in_mbs_minus1 = 16;
        assert!(!ok(&whole(&p, 16)), "larger than its surface");
    }
}
