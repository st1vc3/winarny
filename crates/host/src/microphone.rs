//! Windows' default microphone for the desktop's programs. It is open only
//! while one of them records, which Windows shows beside the clock.

use crate::sound::{Event, default_device, format};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use winarny_proto::{Message, SOUND_RATE, VOICE_FRAME};
use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::{AvSetMmThreadCharacteristicsW, CreateEventW, WaitForSingleObject};
use windows::core::{Result, w};

/// The switch that the agent's requests work.
#[derive(Clone, Default)]
pub struct Switch(Arc<(Mutex<bool>, Condvar, AtomicBool)>);

impl Switch {
    pub fn set(&self, on: bool) {
        let (state, changed, quick) = &*self.0;
        *state.lock().unwrap() = on;
        quick.store(on, Ordering::Relaxed);
        changed.notify_all();
    }
    fn is_on(&self) -> bool {
        self.0.2.load(Ordering::Relaxed)
    }
    fn wait(&self) {
        let (state, changed, _) = &*self.0;
        drop(changed.wait_while(state.lock().unwrap(), |on| !*on).unwrap());
    }
}

/// Sends what the microphone hears to `heard` whenever the switch is on. For
/// tests, `tone` is sent in its place and no microphone is opened.
pub fn start(heard: Sender<Message>, tone: Option<f64>) -> Switch {
    let switch = Switch::default();
    let on = switch.clone();
    std::thread::spawn(move || {
        // SAFETY: this thread's own set-up. Without the second, recording only
        // gets less reliable under load.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut 0);
        }
        let send = |data| heard.send(Message::Voice { data }).is_ok();
        let mut told = false;
        loop {
            on.wait();
            println!("microphone: on");
            while on.is_on() {
                // Ends when the switch is turned off, or the microphone
                // changes or goes; then there may be another.
                let result = match tone {
                    Some(speed) => hum(&on, speed, send),
                    None => listen(&on, send),
                };
                if let Err(e) = result {
                    if !std::mem::replace(&mut told, true) {
                        eprintln!("microphone: {e}; trying again");
                    }
                    std::thread::sleep(Duration::from_millis(300));
                }
            }
            println!("microphone: off");
        }
    });
    switch
}

fn listen(on: &Switch, send: impl Fn(Vec<u8>) -> bool) -> Result<()> {
    // SAFETY: plain calls on objects that live until the end of this function.
    // The event outlives the client, as it was made first.
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let (device, name) = default_device(&all, eCapture)?;
        let event = Event(CreateEventW(None, false, false, None)?);
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            0,
            0,
            &format(WAVE_FORMAT_PCM as u16, 1, 16),
            None,
        )?;
        client.SetEventHandle(event.0)?;
        let from: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        let mut turns = 0u32;
        while on.is_on() && WaitForSingleObject(event.0, 1000) == WAIT_OBJECT_0 {
            while from.GetNextPacketSize()? > 0 {
                let (mut at, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                from.GetBuffer(&mut at, &mut frames, &mut flags, None, None)?;
                let size = frames as usize * VOICE_FRAME;
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                let data = if silent || at.is_null() {
                    vec![0; size]
                } else {
                    // SAFETY: Windows lends this many frames until they are
                    // given back.
                    std::slice::from_raw_parts(at, size).to_vec()
                };
                from.ReleaseBuffer(frames)?;
                if !send(data) {
                    return Ok(());
                }
            }
            turns += 1;
            if turns.is_multiple_of(100) && default_device(&all, eCapture)?.1 != name {
                break;
            }
        }
        client.Stop()
    }
}

/// 440 Hz at a quarter of full loudness, in pieces of 10 ms.
fn hum(on: &Switch, speed: f64, send: impl Fn(Vec<u8>) -> bool) -> Result<()> {
    let (begin, mut sent) = (Instant::now(), 0u32);
    while on.is_on() {
        let due = f64::from(sent + 480) / f64::from(SOUND_RATE) / speed;
        let due = begin + Duration::from_secs_f64(due);
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        let part = (sent..sent + 480).flat_map(|i| {
            let turn = f64::from(i) * 440.0 / f64::from(SOUND_RATE) * std::f64::consts::TAU;
            ((turn.sin() * 8192.0) as i16).to_le_bytes()
        });
        if !send(part.collect()) {
            break;
        }
        sent += 480;
    }
    Ok(())
}
