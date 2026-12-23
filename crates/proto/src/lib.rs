//! What the Linux agent and the Windows host say to each other.
//!
//! Every message is a little-endian `u32` length, a kind byte and a payload.
//! The host treats the agent as untrusted: lengths are checked before
//! anything is allocated, and a malformed message is an error, not a panic.
//! All of it goes through the encryption in `secure`.

pub mod layouts;
pub mod paths;
pub mod secure;

use std::io::{self, Read, Write};

pub const VERSION: u32 = 8;
pub const DEFAULT_PORT: u16 = 47800;
/// The largest message accepted. A 4K key frame is far below this.
pub const MAX_MESSAGE: usize = 32 << 20;
/// The longest text the clipboards share, in bytes.
pub const MAX_TEXT: usize = 4 << 20;
/// The largest image they share, as a PNG file's bytes.
pub const MAX_IMAGE: usize = 24 << 20;
/// The most files and folders at once, their paths together below `MAX_TEXT`.
pub const MAX_FILES: usize = 10_000;
/// Sound is 48 kHz stereo, each sample a little-endian `i16`.
pub const SOUND_RATE: u32 = 48_000;
pub const SOUND_FRAME: usize = 4;
/// The microphone's is the same with one channel.
pub const VOICE_FRAME: usize = 2;
/// The most sound in one message, in bytes: a third of a second.
pub const MAX_SOUND: usize = 64 << 10;
/// The largest picture side accepted.
pub const MAX_SIDE: u32 = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
}

/// What was copied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Clip {
    /// With `\n` between lines.
    Text(String),
    /// A PNG file's bytes, which the receiver has to doubt.
    Image(Vec<u8>),
    /// Where files are, as `paths` describes. They themselves stay there.
    Files(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// First from the agent: the stream that follows.
    Hello {
        version: u32,
        codec: Codec,
        width: u32,
        height: u32,
        fps: u32,
        /// A desktop that takes input, not a test picture.
        desktop: bool,
    },
    /// One encoded picture. Times are the agent's clock, in nanoseconds.
    Video {
        seq: u64,
        drawn_ns: u64,
        encoded_ns: u64,
        key: bool,
        data: Vec<u8>,
    },
    /// From the host, with its clock; answered by `Pong`.
    Ping { host_ns: u64 },
    /// The host's time returned with the agent's, to relate the two clocks.
    Pong { host_ns: u64, agent_ns: u64 },
    /// From the host: where the mouse is, in the stream's pixels.
    Pointer { x: u32, y: u32 },
    /// Left, right, middle, back and forward are 0 to 4.
    Button { button: u8, down: bool },
    /// Wheel movement in 120ths of a notch; down and right are positive.
    Wheel { x: i32, y: i32 },
    /// A key by its Linux input event code, which names a place on the
    /// keyboard and not a letter.
    Key { code: u16, down: bool },
    /// From the host: the keyboard layout it has now, by Windows' number,
    /// which `layouts` knows. The keys that follow are meant in this one.
    Layout { windows: u32 },
    /// Either way: what was just copied.
    Clipboard(Clip),
    /// From the agent: what the desktop plays. None is sent during silence.
    Sound { data: Vec<u8> },
    /// From the agent: whether a program there is using the microphone.
    Listen { on: bool },
    /// From the host, and only while it was asked to listen.
    Voice { data: Vec<u8> },
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

/// Reads fixed-size fields from the front of a payload.
struct Fields<'a>(&'a [u8]);

impl Fields<'_> {
    fn take<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let (head, rest) = self
            .0
            .split_first_chunk::<N>()
            .ok_or_else(|| bad("message too short"))?;
        self.0 = rest;
        Ok(*head)
    }
    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take::<1>()?[0])
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.take()?))
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.take()?))
    }
    /// All that is left, as sound in frames of this size.
    fn sound(&mut self, frame: usize) -> io::Result<Vec<u8>> {
        let data = std::mem::take(&mut self.0);
        if data.len() > MAX_SOUND || !data.len().is_multiple_of(frame) {
            return Err(bad("sound of a wrong length"));
        }
        Ok(data.to_vec())
    }
}

impl Message {
    /// Writes the message and flushes, so that it leaves at once.
    pub fn write(&self, out: &mut impl Write) -> io::Result<()> {
        let mut head = vec![0u8; 4];
        let mut body: &[u8] = &[];
        let list;
        match self {
            Message::Hello {
                version,
                codec,
                width,
                height,
                fps,
                desktop,
            } => {
                head.push(1);
                head.extend(version.to_le_bytes());
                head.push(match codec {
                    Codec::H264 => 0,
                    Codec::Hevc => 1,
                });
                for v in [width, height, fps] {
                    head.extend(v.to_le_bytes());
                }
                head.push(u8::from(*desktop));
            }
            Message::Video {
                seq,
                drawn_ns,
                encoded_ns,
                key,
                data,
            } => {
                head.push(2);
                for v in [seq, drawn_ns, encoded_ns] {
                    head.extend(v.to_le_bytes());
                }
                head.push(u8::from(*key));
                body = data;
            }
            Message::Ping { host_ns } => {
                head.push(3);
                head.extend(host_ns.to_le_bytes());
            }
            Message::Pong { host_ns, agent_ns } => {
                head.push(4);
                head.extend(host_ns.to_le_bytes());
                head.extend(agent_ns.to_le_bytes());
            }
            Message::Pointer { x, y } => {
                head.push(5);
                head.extend(x.to_le_bytes());
                head.extend(y.to_le_bytes());
            }
            Message::Button { button, down } => {
                head.extend([6, *button, u8::from(*down)]);
            }
            Message::Wheel { x, y } => {
                head.push(7);
                head.extend(x.to_le_bytes());
                head.extend(y.to_le_bytes());
            }
            Message::Key { code, down } => {
                head.push(8);
                head.extend(code.to_le_bytes());
                head.push(u8::from(*down));
            }
            Message::Clipboard(Clip::Image(png)) => {
                if png.len() > MAX_IMAGE {
                    return Err(bad("image too large"));
                }
                head.push(11);
                body = png;
            }
            Message::Clipboard(Clip::Files(paths)) => {
                list = paths.join("\0");
                if paths.is_empty() || paths.len() > MAX_FILES || list.len() > MAX_TEXT {
                    return Err(bad("no files, or too many"));
                }
                head.push(12);
                body = list.as_bytes();
            }
            Message::Clipboard(Clip::Text(text)) => {
                if text.len() > MAX_TEXT {
                    return Err(bad("text too long"));
                }
                head.push(9);
                body = text.as_bytes();
            }
            Message::Sound { data } => {
                head.push(10);
                body = data;
            }
            Message::Layout { windows } => {
                head.push(15);
                head.extend(windows.to_le_bytes());
            }
            Message::Listen { on } => head.extend([13, u8::from(*on)]),
            Message::Voice { data } => {
                head.push(14);
                body = data;
            }
        }
        let len = head.len() - 4 + body.len();
        if len > MAX_MESSAGE {
            return Err(bad("message too large"));
        }
        head[..4].copy_from_slice(&(len as u32).to_le_bytes());
        out.write_all(&head)?;
        out.write_all(body)?;
        out.flush()
    }

    /// Reads one message; `None` when the stream ends between messages.
    pub fn read(from: &mut impl Read) -> io::Result<Option<Message>> {
        let mut len = [0u8; 4];
        let mut got = 0;
        while got < 4 {
            match from.read(&mut len[got..]) {
                Ok(0) if got == 0 => return Ok(None),
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => got += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        let len = u32::from_le_bytes(len) as usize;
        if len == 0 || len > MAX_MESSAGE {
            return Err(bad("message length out of range"));
        }
        let mut payload = vec![0u8; len];
        from.read_exact(&mut payload)?;
        Self::parse(&payload).map(Some)
    }

    fn parse(payload: &[u8]) -> io::Result<Message> {
        let mut f = Fields(payload);
        let message = match f.u8()? {
            1 => {
                let version = f.u32()?;
                let codec = match f.u8()? {
                    0 => Codec::H264,
                    1 => Codec::Hevc,
                    _ => return Err(bad("unknown codec")),
                };
                let (width, height, fps) = (f.u32()?, f.u32()?, f.u32()?);
                let side = 16..=MAX_SIDE;
                if !side.contains(&width) || !side.contains(&height) || !(1..=1000).contains(&fps) {
                    return Err(bad("stream size or rate out of range"));
                }
                Message::Hello {
                    version,
                    codec,
                    width,
                    height,
                    fps,
                    desktop: f.u8()? != 0,
                }
            }
            2 => {
                let (seq, drawn_ns, encoded_ns) = (f.u64()?, f.u64()?, f.u64()?);
                let key = f.u8()? != 0;
                let data = std::mem::take(&mut f.0).to_vec();
                Message::Video {
                    seq,
                    drawn_ns,
                    encoded_ns,
                    key,
                    data,
                }
            }
            3 => Message::Ping { host_ns: f.u64()? },
            4 => Message::Pong {
                host_ns: f.u64()?,
                agent_ns: f.u64()?,
            },
            5 => Message::Pointer {
                x: f.u32()?,
                y: f.u32()?,
            },
            6 => Message::Button {
                button: f.u8()?,
                down: f.u8()? != 0,
            },
            7 => Message::Wheel {
                x: i32::from_le_bytes(f.take()?),
                y: i32::from_le_bytes(f.take()?),
            },
            8 => Message::Key {
                code: u16::from_le_bytes(f.take()?),
                down: f.u8()? != 0,
            },
            9 => {
                let text = std::mem::take(&mut f.0);
                if text.len() > MAX_TEXT {
                    return Err(bad("text too long"));
                }
                let text = std::str::from_utf8(text).map_err(|_| bad("text is not UTF-8"))?;
                Message::Clipboard(Clip::Text(text.into()))
            }
            11 => {
                let png = std::mem::take(&mut f.0);
                if png.len() > MAX_IMAGE {
                    return Err(bad("image too large"));
                }
                Message::Clipboard(Clip::Image(png.to_vec()))
            }
            12 => {
                let list = std::mem::take(&mut f.0);
                if list.len() > MAX_TEXT {
                    return Err(bad("too many files"));
                }
                let list = std::str::from_utf8(list).map_err(|_| bad("path is not UTF-8"))?;
                let paths: Vec<_> = list.split('\0').map(str::to_owned).collect();
                if paths.len() > MAX_FILES || paths.iter().any(String::is_empty) {
                    return Err(bad("too many files, or an empty path"));
                }
                Message::Clipboard(Clip::Files(paths))
            }
            10 => Message::Sound {
                data: f.sound(SOUND_FRAME)?,
            },
            13 => Message::Listen { on: f.u8()? != 0 },
            14 => Message::Voice {
                data: f.sound(VOICE_FRAME)?,
            },
            15 => Message::Layout { windows: f.u32()? },
            _ => return Err(bad("unknown message")),
        };
        if !f.0.is_empty() {
            return Err(bad("message too long"));
        }
        Ok(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples() -> Vec<Message> {
        vec![
            Message::Hello {
                version: VERSION,
                codec: Codec::Hevc,
                width: 3840,
                height: 2160,
                fps: 120,
                desktop: true,
            },
            Message::Video {
                seq: 7,
                drawn_ns: 1,
                encoded_ns: 2,
                key: true,
                data: vec![1, 2, 3],
            },
            Message::Ping { host_ns: 5 },
            Message::Pong {
                host_ns: 5,
                agent_ns: 9,
            },
            Message::Pointer { x: 3839, y: 0 },
            Message::Button { button: 4, down: true },
            Message::Wheel { x: -120, y: 30 },
            Message::Key { code: 125, down: false },
            Message::Layout { windows: 0x0002_0409 },
            Message::Clipboard(Clip::Text("Grüße\n✓".into())),
            Message::Clipboard(Clip::Image(vec![0x89, b'P'])),
            Message::Clipboard(Clip::Files(vec!["/tmp/ü".into(), r"C:\x".into()])),
            Message::Sound { data: vec![1, 2, 3, 4] },
            Message::Listen { on: true },
            Message::Voice { data: vec![1, 2] },
        ]
    }

    #[test]
    fn messages_survive_the_wire() {
        let mut wire = Vec::new();
        for m in samples() {
            m.write(&mut wire).unwrap();
        }
        let mut from = wire.as_slice();
        for m in samples() {
            assert_eq!(Message::read(&mut from).unwrap(), Some(m));
        }
        assert_eq!(Message::read(&mut from).unwrap(), None);
    }

    #[test]
    fn every_truncation_is_an_error() {
        for m in samples() {
            let mut wire = Vec::new();
            m.write(&mut wire).unwrap();
            // The length in front catches these, whatever the message.
            for cut in 1..wire.len() {
                assert!(Message::read(&mut &wire[..cut]).is_err(), "{m:?} cut at {cut}");
            }
        }
    }

    #[test]
    fn hostile_lengths_and_sizes_are_refused() {
        assert!(Message::read(&mut [0xff; 8].as_slice()).is_err());
        assert!(Message::read(&mut [0; 8].as_slice()).is_err());
        let huge = Message::Hello {
            version: 1,
            codec: Codec::H264,
            width: 100_000,
            height: 1080,
            fps: 60,
            desktop: false,
        };
        let mut wire = Vec::new();
        huge.write(&mut wire).unwrap();
        assert!(Message::read(&mut wire.as_slice()).is_err());
        for payload in [
            &[9, 0xff][..],
            &[10, 1, 2, 3],
            &[12],
            &[12, 65, 0],
            &[12, 0xff],
            &[14, 1],
        ] {
            assert!(Message::parse(payload).is_err(), "{payload:?}");
        }
        assert!(Message::parse(&vec![9; MAX_TEXT + 2]).is_err());
        assert!(Message::parse(&vec![10; MAX_SOUND + 5]).is_err());
        assert!(Message::parse(&vec![11; MAX_IMAGE + 2]).is_err());
        let many = [&[12][..], &b"a\0".repeat(MAX_FILES), b"a"].concat();
        assert!(Message::parse(&many).is_err());
    }
}
