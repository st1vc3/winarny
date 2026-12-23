//! Plays the desktop's sound on Windows' default output, and follows when
//! that changes.

use crate::playout::{Frame, Playout};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use winarny_proto::SOUND_RATE;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::{AvSetMmThreadCharacteristicsW, CreateEventW, WaitForSingleObject};
use windows::core::{Result, w};

/// Plays what is put in, for as long as the process runs.
pub fn start(record: bool) -> Arc<Mutex<Playout>> {
    let mut playout = Playout::default();
    playout.record = record.then(Vec::new);
    let playout = Arc::new(Mutex::new(playout));
    let from = playout.clone();
    std::thread::spawn(move || {
        // SAFETY: this thread's own set-up. Without the second, playing only
        // gets less reliable under load.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut 0);
        }
        let mut told = false;
        loop {
            // Ends when the output changes or goes, such as headphones that
            // are unplugged; then there may be another, now or later.
            if let Err(e) = play(&from)
                && !std::mem::replace(&mut told, true)
            {
                eprintln!("sound: {e}; trying again");
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    });
    playout
}

pub struct Event(pub HANDLE);
impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: made for this, and used by nothing after it.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// The default output or microphone, and its name, which changes with it.
pub fn default_device(all: &IMMDeviceEnumerator, which: EDataFlow) -> Result<(IMMDevice, Vec<u16>)> {
    // SAFETY: the string is copied before it is given back.
    unsafe {
        let device = all.GetDefaultAudioEndpoint(which, eConsole)?;
        let id = device.GetId()?;
        let name = id.as_wide().to_vec();
        CoTaskMemFree(Some(id.0.cast()));
        Ok((device, name))
    }
}

/// At the protocol's rate. The kind is 1 for whole numbers, 3 for floating point.
pub fn format(kind: u16, channels: u16, bits: u16) -> WAVEFORMATEX {
    let frame = channels * bits / 8;
    WAVEFORMATEX {
        wFormatTag: kind,
        nChannels: channels,
        nSamplesPerSec: SOUND_RATE,
        nAvgBytesPerSec: SOUND_RATE * u32::from(frame),
        nBlockAlign: frame,
        wBitsPerSample: bits,
        cbSize: 0,
    }
}

fn play(from: &Mutex<Playout>) -> Result<()> {
    // SAFETY: plain calls on objects that live until the end of this function.
    // The event outlives the client, as it was made first.
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let (device, name) = default_device(&all, eRender)?;
        let event = Event(CreateEventW(None, false, false, None)?);
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            0,
            0,
            &format(3, 2, 32),
            None,
        )?;
        client.SetEventHandle(event.0)?;
        let size = client.GetBufferSize()?;
        let out: IAudioRenderClient = client.GetService()?;
        client.Start()?;
        let mut turns = 0u32;
        while WaitForSingleObject(event.0, 1000) == WAIT_OBJECT_0 {
            let room = size - client.GetCurrentPadding()?;
            if room > 0 {
                let to = out.GetBuffer(room)?;
                // SAFETY: Windows lends room for this many frames, aligned as
                // the format needs, until they are given back.
                let frames = std::slice::from_raw_parts_mut(to.cast::<Frame>(), room as usize);
                from.lock().unwrap().fill(frames);
                out.ReleaseBuffer(room, 0)?;
            }
            turns += 1;
            if turns.is_multiple_of(100) && default_device(&all, eRender)?.1 != name {
                break;
            }
        }
        Ok(())
    }
}
