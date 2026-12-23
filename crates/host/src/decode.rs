//! Video to GPU textures with Windows' own H.264 and HEVC decoders, which
//! use the graphics card's video engine whoever made it.

use anyhow::{Context, Result, bail};
use std::mem::ManuallyDrop;
use winarny_proto::Codec;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::core::{GUID, Interface};

pub struct Decoder {
    mft: IMFTransform,
    // The decoder uses it for as long as it lives.
    _manager: IMFDXGIDeviceManager,
}

/// A decoded picture: one slice of a texture array the decoder owns. The
/// sample is held because letting go of it lets the decoder reuse the slice.
pub struct Picture {
    pub seq: u64,
    pub texture: ID3D11Texture2D,
    pub slice: u32,
    _sample: IMFSample,
}

/// Sample times carry the frame number through the decoder.
const UNITS: i64 = 1000;

/// Windows' own decoder for a codec. HEVC's comes as a Store extension that
/// not every PC has.
fn find(subtype: GUID) -> Result<IMFTransform> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype,
    };
    let (mut list, mut count) = (std::ptr::null_mut(), 0);
    // SAFETY: MFTEnumEx allocates `count` interface pointers at `list`; each
    // is taken exactly once and the array is then freed.
    unsafe {
        let flags = MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER;
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_DECODER,
            flags,
            Some(&input),
            None,
            &mut list,
            &mut count,
        )?;
        let found: Vec<IMFActivate> = (0..count as usize).filter_map(|i| list.add(i).read()).collect();
        CoTaskMemFree(Some(list as *const _));
        let first = found.first().context(
            "Windows has no decoder for this codec; for HEVC, install its video extension or run the agent with --h264",
        )?;
        Ok(first.ActivateObject()?)
    }
}

impl Decoder {
    pub fn new(device: &ID3D11Device, codec: Codec, width: u32, height: u32, fps: u32) -> Result<Decoder> {
        // SAFETY: plain COM calls on objects created here, with arguments
        // that outlive them.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
            let subtype = match codec {
                Codec::H264 => MFVideoFormat_H264,
                Codec::Hevc => MFVideoFormat_HEVC,
            };
            let mft = find(subtype)?;
            let attributes = mft.GetAttributes()?;
            if attributes.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) == 0 {
                bail!("Windows' decoder cannot use the GPU here");
            }
            attributes.SetUINT32(&MF_LOW_LATENCY, 1)?;

            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager: IMFDXGIDeviceManager = manager.context("no device manager")?;
            manager.ResetDevice(device, token)?;
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
                .context("giving the decoder the GPU")?;

            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
            input.SetUINT64(&MF_MT_FRAME_SIZE, u64::from(width) << 32 | u64::from(height))?;
            input.SetUINT64(&MF_MT_FRAME_RATE, u64::from(fps) << 32 | 1)?;
            input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            mft.SetInputType(0, &input, 0).context("this codec at this size")?;
            let decoder = Decoder { mft, _manager: manager };
            decoder.choose_output()?;
            decoder.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            decoder.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(decoder)
        }
    }

    fn choose_output(&self) -> Result<()> {
        for i in 0.. {
            // SAFETY: COM calls on a live decoder.
            unsafe {
                let kind = self
                    .mft
                    .GetOutputAvailableType(0, i)
                    .context("the decoder offers no NV12")?;
                if kind.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                    self.mft.SetOutputType(0, &kind, 0)?;
                    return Ok(());
                }
            }
        }
        unreachable!()
    }

    /// Feeds one encoded frame and returns the pictures that are ready,
    /// normally that same frame.
    pub fn decode(&mut self, seq: u64, data: &[u8]) -> Result<Vec<Picture>> {
        // SAFETY: the locked buffer is writable for the size it was made
        // with, and is unlocked before use.
        let sample = unsafe {
            let buffer = MFCreateMemoryBuffer(data.len() as u32)?;
            let mut at = std::ptr::null_mut();
            buffer.Lock(&mut at, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), at, data.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(data.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(seq as i64 * UNITS)?;
            sample.SetSampleDuration(UNITS)?;
            sample
        };
        let mut pictures = Vec::new();
        // SAFETY: COM calls on live objects.
        match unsafe { self.mft.ProcessInput(0, &sample, 0) } {
            Err(e) if e.code() == MF_E_NOTACCEPTING => {
                self.collect(&mut pictures)?;
                unsafe { self.mft.ProcessInput(0, &sample, 0) }.context("the decoder is stuck")?;
            }
            other => other.context("decoding")?,
        }
        self.collect(&mut pictures)?;
        Ok(pictures)
    }

    fn collect(&self, pictures: &mut Vec<Picture>) -> Result<()> {
        loop {
            let mut out = [MFT_OUTPUT_DATA_BUFFER::default()];
            let mut status = 0;
            // SAFETY: with a GPU attached the decoder supplies the samples,
            // so pSample starts empty; both fields it fills are taken here.
            let (result, sample) = unsafe {
                let result = self.mft.ProcessOutput(0, &mut out, &mut status);
                let [mut out] = out;
                drop(ManuallyDrop::take(&mut out.pEvents));
                (result, ManuallyDrop::take(&mut out.pSample))
            };
            match result {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    self.choose_output()?;
                    continue;
                }
                Err(e) => return Err(e).context("reading decoded pictures"),
            }
            let sample = sample.context("the decoder returned no picture")?;
            // SAFETY: COM calls on the sample just received; GetResource
            // writes one interface pointer of the type its IID names.
            unsafe {
                let buffer: IMFDXGIBuffer = sample
                    .GetBufferByIndex(0)?
                    .cast()
                    .context("the picture is not on the GPU")?;
                let mut texture: Option<ID3D11Texture2D> = None;
                buffer.GetResource(&ID3D11Texture2D::IID, &mut texture as *mut _ as *mut _)?;
                let seq = ((sample.GetSampleTime()? + UNITS / 2) / UNITS) as u64;
                pictures.push(Picture {
                    seq,
                    texture: texture.context("no texture")?,
                    slice: buffer.GetSubresourceIndex()?,
                    _sample: sample,
                });
            }
        }
    }
}
