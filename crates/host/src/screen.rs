//! The window and what puts decoded pictures in it: the GPU's video
//! processor converts and scales, a flip-model swap chain shows the result.

use crate::app::qpc_ns;
use crate::decode::Picture;
use crate::input;
use anyhow::{Context, Result};
use std::mem::ManuallyDrop;
use windows::Win32::Foundation::{HANDLE, HMODULE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, w};

pub struct Screen {
    pub device: ID3D11Device,
    pub adapter: String,
    pub width: u32,
    pub height: u32,
    context: ID3D11DeviceContext,
    video_device: ID3D11VideoDevice,
    video: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    target: ID3D11VideoProcessorOutputView,
    chain: IDXGISwapChain2,
    /// Signalled whenever the screen can take another frame.
    pub slot: HANDLE,
    corner: ID3D11Texture2D,
    checking: Option<u32>,
}

/// The frame number's 32 squares in the picture's corner.
const SQUARE: u32 = 16;

extern "system" fn on_message(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_DESTROY => {
            // SAFETY: ends this thread's message loop.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        // SAFETY: passes on what Windows gave us.
        WM_KEYDOWN if w.0 == usize::from(VK_ESCAPE.0) => unsafe {
            let _ = DestroyWindow(window);
            LRESULT(0)
        },
        // SAFETY: as above.
        _ => match input::on_message(message, w, l) {
            Some(answer) => answer,
            None => unsafe { DefWindowProcW(window, message, w, l) },
        },
    }
}

impl Screen {
    /// `ahead` is how many presents may be unfinished at once. A desktop
    /// also gets this window's mouse and keyboard.
    pub fn new(stream_width: u32, stream_height: u32, fullscreen: bool, ahead: u32, desktop: bool) -> Result<Screen> {
        // SAFETY: Win32 and COM calls whose arguments live across them; the
        // window procedure is a plain function.
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let instance = GetModuleHandleW(None)?.into();
            let class = WNDCLASSW {
                lpfnWndProc: Some(on_message),
                hInstance: instance,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: w!("winarny"),
                ..Default::default()
            };
            anyhow::ensure!(RegisterClassW(&class) != 0, "could not register the window");
            let (style, x, y, w, h) = if fullscreen {
                (
                    WS_POPUP,
                    0,
                    0,
                    GetSystemMetrics(SM_CXSCREEN),
                    GetSystemMetrics(SM_CYSCREEN),
                )
            } else {
                (
                    WS_OVERLAPPEDWINDOW & !WS_THICKFRAME & !WS_MAXIMIZEBOX,
                    CW_USEDEFAULT,
                    CW_USEDEFAULT,
                    1600,
                    940,
                )
            };
            let window = CreateWindowExW(
                Default::default(),
                class.lpszClassName,
                w!("Winarny"),
                style,
                x,
                y,
                w,
                h,
                None,
                None,
                Some(instance),
                None,
            )?;
            let _ = ShowWindow(window, SW_SHOW);
            let mut inside = RECT::default();
            GetClientRect(window, &mut inside)?;
            let (width, height) = (inside.right as u32, inside.bottom as u32);
            if desktop {
                input::start(window, (stream_width, stream_height), (width, height))?;
            }

            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .context("starting Direct3D 11")?;
            let device: ID3D11Device = device.context("no device")?;
            let context: ID3D11DeviceContext = context.context("no context")?;
            // The decoder works on it from threads of its own.
            let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            let dxgi: IDXGIDevice1 = device.cast()?;
            let adapter = dxgi.GetAdapter()?;
            let factory: IDXGIFactory2 = adapter.GetParent()?;
            let name = adapter.GetDesc()?.Description;
            let name = String::from_utf16_lossy(&name[..name.iter().position(|&c| c == 0).unwrap_or(name.len())]);

            let chain = factory.CreateSwapChainForHwnd(
                &device,
                window,
                &DXGI_SWAP_CHAIN_DESC1 {
                    Width: width,
                    Height: height,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: ahead + 2,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                    Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
                    ..Default::default()
                },
                None,
                None,
            )?;
            let chain: IDXGISwapChain2 = chain.cast()?;
            chain.SetMaximumFrameLatency(ahead)?;
            let slot = chain.GetFrameLatencyWaitableObject();

            let video_device: ID3D11VideoDevice = device.cast()?;
            let video: ID3D11VideoContext = context.cast()?;
            let rate = DXGI_RATIONAL {
                Numerator: 120,
                Denominator: 1,
            };
            let enumerator = video_device.CreateVideoProcessorEnumerator(&D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: stream_width,
                InputHeight: stream_height,
                OutputFrameRate: rate,
                OutputWidth: width,
                OutputHeight: height,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            })?;
            let processor = video_device.CreateVideoProcessor(&enumerator, 0)?;
            // Bit fields: BT.709 (bit 2) in studio range (1 at bit 4) in, full-range RGB out.
            video.VideoProcessorSetStreamColorSpace(
                &processor,
                0,
                &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0x14 },
            );
            video.VideoProcessorSetOutputColorSpace(&processor, &D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 });
            video.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            // Decoded pictures are padded to whole blocks; show only the real part.
            let source = RECT {
                left: 0,
                top: 0,
                right: stream_width as i32,
                bottom: stream_height as i32,
            };
            video.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&source));
            let back: ID3D11Texture2D = chain.GetBuffer(0)?;
            let mut target = None;
            video_device.CreateVideoProcessorOutputView(
                &back,
                &enumerator,
                &D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    ..Default::default()
                },
                Some(&mut target),
            )?;

            let mut corner = None;
            device.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: 32 * SQUARE,
                    Height: SQUARE,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_NV12,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_STAGING,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut corner),
            )?;
            Ok(Screen {
                adapter: name,
                width,
                height,
                context,
                video_device,
                video,
                enumerator,
                processor,
                target: target.context("no output view")?,
                chain,
                slot,
                corner: corner.context("no staging texture")?,
                checking: None,
                device,
            })
        }
    }

    /// Handles waiting window messages; false once the window has closed.
    pub fn pump(&mut self) -> bool {
        let mut m = MSG::default();
        // SAFETY: m is ours and valid throughout.
        unsafe {
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                if m.message == WM_QUIT {
                    return false;
                }
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        true
    }

    /// Shows a picture at the next refresh; returns the present's number.
    pub fn present(&mut self, picture: &Picture) -> Result<u32> {
        // SAFETY: COM calls on live objects. The stream holds its own
        // reference to the view, which is released after the blit.
        unsafe {
            let mut view = None;
            self.video_device.CreateVideoProcessorInputView(
                &picture.texture,
                &self.enumerator,
                &D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPIV {
                            MipSlice: 0,
                            ArraySlice: picture.slice,
                        },
                    },
                },
                Some(&mut view),
            )?;
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(view),
                ..Default::default()
            };
            let done = self
                .video
                .VideoProcessorBlt(&self.processor, &self.target, 0, std::slice::from_ref(&stream));
            ManuallyDrop::drop(&mut stream.pInputSurface);
            done.context("converting the picture")?;
            self.chain.Present(1, DXGI_PRESENT(0)).ok().context("presenting")?;
            Ok(self.chain.GetLastPresentCount()?)
        }
    }

    /// The last present known to be on screen, and its refresh's time. An
    /// error is Windows having no answer, which says nothing of the frames.
    pub fn on_screen(&self) -> windows::core::Result<(u32, u64)> {
        let mut s = DXGI_FRAME_STATISTICS::default();
        // SAFETY: writes one struct.
        unsafe { self.chain.GetFrameStatistics(&mut s) }?;
        Ok((s.PresentCount, qpc_ns(s.SyncQPCTime)))
    }

    /// Starts reading back the frame number drawn into the picture itself,
    /// unless an earlier one is still on its way.
    pub fn start_check(&mut self, picture: &Picture) {
        if self.checking.is_some() {
            return;
        }
        let area = D3D11_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: 32 * SQUARE,
            bottom: SQUARE,
            back: 1,
        };
        // SAFETY: both textures are live and the area lies inside them.
        unsafe {
            self.context
                .CopySubresourceRegion(&self.corner, 0, 0, 0, 0, &picture.texture, picture.slice, Some(&area));
        }
        self.checking = Some(picture.seq as u32);
    }

    /// The number expected and the number found, once the GPU has it. Never
    /// waits, as that would hold up the frames behind it.
    pub fn finish_check(&mut self) -> Result<Option<(u32, u32)>> {
        let Some(expected) = self.checking else {
            return Ok(None);
        };
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: the staging texture stays mapped while the rows of its
        // brightness plane are read, all inside its size.
        unsafe {
            let flags = D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32;
            match self.context.Map(&self.corner, 0, D3D11_MAP_READ, flags, Some(&mut map)) {
                Err(e) if e.code() == DXGI_ERROR_WAS_STILL_DRAWING => return Ok(None),
                other => other.context("reading a picture back")?,
            }
            let row = map.pData.cast::<u8>().add((SQUARE / 2 * map.RowPitch) as usize);
            let number = (0..32)
                .filter(|bit| *row.add((bit * SQUARE + SQUARE / 2) as usize) > 128)
                .fold(0, |n, bit| n | 1 << bit);
            self.context.Unmap(&self.corner, 0);
            self.checking = None;
            Ok(Some((expected, number)))
        }
    }
}
