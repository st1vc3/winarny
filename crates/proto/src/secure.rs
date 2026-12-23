//! The connection's lock. Both sides hold the same key, new for every start;
//! each proves that to the other before anything is said, and all that follows
//! is encrypted and can't be changed, repeated or reordered unnoticed.
//!
//! This is the Noise protocol, pattern NNpsk0: a fresh exchange each time,
//! mixed with the key, so a recording stays unreadable even if the key leaks
//! later. Every record is a little-endian `u16` length and its ciphertext.

use snow::{Builder, HandshakeState, StatelessTransportState};
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

const PATTERN: &str = "Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s";
const TAG: usize = 16;
/// The most that fits in one record, by Noise's rules.
const MOST: usize = u16::MAX as usize - TAG;
/// What the handshake's messages stay well below.
const MOST_GREETING: usize = 256;
const PATIENCE: Duration = Duration::from_secs(3);

/// The secret both sides are started with.
#[derive(Clone)]
pub struct Key([u8; 32]);

impl Key {
    /// From 64 hexadecimal digits. Nothing shorter is taken: a word could be
    /// guessed.
    pub fn parse(text: &str) -> io::Result<Key> {
        // Windows' own PowerShell puts a byte order mark before what it pipes.
        let text = text.trim_start_matches('\u{feff}').trim().as_bytes();
        let mut key = [0; 32];
        if text.len() != 64 {
            return Err(refused("the key must be 64 hexadecimal digits"));
        }
        for (byte, pair) in key.iter_mut().zip(text.as_chunks::<2>().0) {
            for &digit in pair {
                let digit = char::from(digit)
                    .to_digit(16)
                    .ok_or_else(|| refused("the key must be 64 hexadecimal digits"))?;
                *byte = *byte << 4 | digit as u8;
            }
        }
        Ok(Key(key))
    }
}

fn refused(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, what)
}

fn broken(_: snow::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "the connection was tampered with")
}

pub type Halves = (Reader<TcpStream>, Writer<TcpStream>);

/// The host's side of the handshake. Sets the connection's time limits, which
/// the caller may change afterwards.
pub fn connect(conn: &TcpStream, key: &Key) -> io::Result<Halves> {
    let stranger = |_| refused("what answered is not the agent this was started with");
    let mut noise = begin(conn, key, true)?;
    greet(conn, &mut noise)?;
    hear(conn, &mut noise).map_err(stranger)?;
    let (reader, mut writer) = halves(conn, noise)?;
    // Only now can the agent tell this from a repeat of an earlier greeting.
    writer.write_all(b"!")?;
    writer.flush()?;
    Ok((reader, writer))
}

/// The agent's side.
pub fn accept(conn: &TcpStream, key: &Key) -> io::Result<Halves> {
    let stranger = |_| refused("it does not have the key");
    let mut noise = begin(conn, key, false)?;
    hear(conn, &mut noise).map_err(stranger)?;
    greet(conn, &mut noise)?;
    let (mut reader, writer) = halves(conn, noise)?;
    let mut last = [0];
    reader.read_exact(&mut last).map_err(stranger)?;
    Ok((reader, writer))
}

fn begin(conn: &TcpStream, key: &Key, host: bool) -> io::Result<HandshakeState> {
    conn.set_nodelay(true)?;
    conn.set_read_timeout(Some(PATIENCE))?;
    conn.set_write_timeout(Some(PATIENCE))?;
    let params = PATTERN.parse().expect("a known pattern");
    let make = || {
        let builder = Builder::new(params).prologue(b"winarny")?.psk(0, &key.0)?;
        if host {
            builder.build_initiator()
        } else {
            builder.build_responder()
        }
    };
    make().map_err(|e| io::Error::other(e.to_string()))
}

fn greet(mut conn: &TcpStream, noise: &mut HandshakeState) -> io::Result<()> {
    let mut out = [0; 2 + MOST_GREETING];
    let n = noise.write_message(&[], &mut out[2..]).map_err(broken)?;
    out[..2].copy_from_slice(&(n as u16).to_le_bytes());
    conn.write_all(&out[..2 + n])
}

fn hear(mut conn: &TcpStream, noise: &mut HandshakeState) -> io::Result<()> {
    let (mut len, mut message) = ([0; 2], [0; MOST_GREETING]);
    conn.read_exact(&mut len)?;
    let message = message
        .get_mut(..usize::from(u16::from_le_bytes(len)))
        .ok_or_else(|| refused("not a greeting"))?;
    conn.read_exact(message)?;
    noise
        .read_message(message, &mut [0; MOST_GREETING])
        .map(|_| ())
        .map_err(broken)
}

fn halves(conn: &TcpStream, noise: HandshakeState) -> io::Result<Halves> {
    let state = Arc::new(noise.into_stateless_transport_mode().map_err(broken)?);
    Ok((
        Reader::new(conn.try_clone()?, state.clone()),
        Writer::new(conn.try_clone()?, state),
    ))
}

/// Encrypts what is written to it. Nothing leaves before a flush.
pub struct Writer<W> {
    to: W,
    state: Arc<StatelessTransportState>,
    /// How many records there were: each is sealed with its own number.
    count: u64,
    plain: Vec<u8>,
    sealed: Vec<u8>,
}

impl<W: Write> Writer<W> {
    fn new(to: W, state: Arc<StatelessTransportState>) -> Self {
        Writer {
            to,
            state,
            count: 0,
            plain: Vec::with_capacity(MOST),
            sealed: Vec::new(),
        }
    }

    fn seal(&mut self) -> io::Result<()> {
        let start = self.sealed.len();
        self.sealed.resize(start + 2 + self.plain.len() + TAG, 0);
        let n = self
            .state
            .write_message(self.count, &self.plain, &mut self.sealed[start + 2..])
            .map_err(broken)?;
        self.sealed[start..start + 2].copy_from_slice(&(n as u16).to_le_bytes());
        self.count += 1;
        self.plain.clear();
        Ok(())
    }
}

impl<W: Write> Write for Writer<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.plain.len() == MOST {
            self.seal()?;
        }
        let n = data.len().min(MOST - self.plain.len());
        self.plain.extend_from_slice(&data[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.plain.is_empty() {
            self.seal()?;
        }
        // Also cleared after a failure, which nothing can follow anyway: the
        // other side would miss a record.
        let result = self.to.write_all(&self.sealed);
        self.sealed.clear();
        result?;
        self.to.flush()
    }
}

/// Decrypts what it reads, and passes on only what is genuine.
pub struct Reader<R> {
    from: R,
    state: Arc<StatelessTransportState>,
    count: u64,
    sealed: Vec<u8>,
    plain: Vec<u8>,
    /// How much of `plain` was given out.
    at: usize,
}

impl<R: Read> Reader<R> {
    fn new(from: R, state: Arc<StatelessTransportState>) -> Self {
        Reader {
            from,
            state,
            count: 0,
            sealed: Vec::new(),
            plain: Vec::new(),
            at: 0,
        }
    }

    /// Gets the next record; false when the stream ended before it.
    fn open(&mut self) -> io::Result<bool> {
        let mut len = [0; 2];
        loop {
            match self.from.read(&mut len[..1]) {
                Ok(0) => return Ok(false),
                Ok(_) => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        self.from.read_exact(&mut len[1..])?;
        let len = usize::from(u16::from_le_bytes(len));
        self.at = 0;
        self.plain.clear();
        if len <= TAG {
            return Err(broken(snow::Error::Decrypt));
        }
        self.sealed.resize(len, 0);
        self.from.read_exact(&mut self.sealed)?;
        self.plain.resize(len, 0);
        let opened = self.state.read_message(self.count, &self.sealed, &mut self.plain);
        self.plain.truncate(*opened.as_ref().unwrap_or(&0));
        opened.map_err(broken)?;
        self.count += 1;
        Ok(true)
    }
}

impl<R: Read> Read for Reader<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() || self.at == self.plain.len() && !self.open()? {
            return Ok(0);
        }
        let n = out.len().min(self.plain.len() - self.at);
        out[..n].copy_from_slice(&self.plain[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Clip, Message};
    use std::net::{Shutdown, TcpListener};

    fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let near = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        (near, listener.accept().unwrap().0)
    }

    fn key(byte: u8) -> Key {
        Key([byte; 32])
    }

    /// Both sides' results: the host's, then the agent's.
    fn meet(host: Key, agent: Key) -> (io::Result<Halves>, io::Result<Halves>) {
        let (near, far) = pair();
        let there = std::thread::spawn(move || accept(&far, &agent));
        (connect(&near, &host), there.join().unwrap())
    }

    /// Two ends that share keys but write to memory, to meddle with.
    fn wires() -> (Writer<Vec<u8>>, Arc<StatelessTransportState>) {
        let (host, agent) = meet(key(1), key(1));
        let state = host.unwrap().1.state.clone();
        (Writer::new(Vec::new(), state), agent.unwrap().0.state)
    }

    fn text(text: &str) -> Message {
        Message::Clipboard(Clip::Text(text.into()))
    }

    #[test]
    fn messages_of_any_size_get_through_both_ways() {
        let (host, agent) = meet(key(1), key(1));
        let ((mut from_agent, mut to_agent), (mut from_host, mut to_host)) = (host.unwrap(), agent.unwrap());
        for size in [0, 1, MOST - 6, MOST - 5, MOST - 4, 3 * MOST, 4_000_000] {
            let message = text(&"x".repeat(size));
            let copy = message.clone();
            let sent = std::thread::spawn(move || {
                copy.write(&mut to_agent).unwrap();
                to_agent
            });
            assert_eq!(Message::read(&mut from_host).unwrap(), Some(message));
            to_agent = sent.join().unwrap();
            let pong = Message::Ping { host_ns: 1 };
            pong.write(&mut to_host).unwrap();
            assert_eq!(Message::read(&mut from_agent).unwrap(), Some(pong));
        }
        to_agent.to.shutdown(Shutdown::Both).unwrap();
        assert_eq!(Message::read(&mut from_host).unwrap(), None);
    }

    #[test]
    fn a_wrong_key_is_refused_by_both() {
        let (host, agent) = meet(key(1), key(2));
        assert!(host.is_err() && agent.is_err());
    }

    #[test]
    fn strangers_are_refused() {
        let greetings: [&[u8]; 5] = [
            b"",
            b"GET / HTTP/1.1\r\n\r\n",
            &[9, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0], // the old, open protocol
            &[0xff; 600],
            &[0; 600],
        ];
        for greeting in greetings {
            let (mut near, far) = pair();
            near.write_all(greeting).unwrap();
            near.shutdown(Shutdown::Write).unwrap();
            assert!(accept(&far, &key(1)).is_err(), "{greeting:?}");
        }
    }

    #[test]
    fn a_recorded_greeting_does_not_open_it_again() {
        // A host's genuine first message, sent by someone without the key.
        let (near, mut seen) = pair();
        greet(&near, &mut begin(&near, &key(1), true).unwrap()).unwrap();
        near.shutdown(Shutdown::Write).unwrap();
        let mut greeting = Vec::new();
        seen.read_to_end(&mut greeting).unwrap();
        let (mut near, far) = pair();
        near.write_all(&greeting).unwrap();
        near.write_all(&[17, 0]).unwrap();
        near.write_all(&[0; 17]).unwrap();
        assert!(accept(&far, &key(1)).is_err());
    }

    #[test]
    fn meddling_is_noticed() {
        let (mut writer, state) = wires();
        let mut ends = vec![0];
        for word in ["first secret", "second secret"] {
            text(word).write(&mut writer).unwrap();
            ends.push(writer.to.len());
        }
        let wire = writer.to;
        assert!(!wire.windows(6).any(|w| w == b"secret"));
        let read = |wire: &[u8]| Message::read(&mut Reader::new(wire, state.clone()));
        assert_eq!(read(&wire).unwrap(), Some(text("first secret")));
        for at in 0..ends[1] {
            let mut changed = wire.clone();
            changed[at] ^= 1;
            assert!(read(&changed).is_err(), "byte {at}");
        }
        for cut in 1..ends[1] {
            assert!(read(&wire[..cut]).is_err(), "cut at {cut}");
        }
        assert!(read(&wire[ends[1]..]).is_err(), "one left out");
        let twice = [&wire[..ends[1]], &wire[..ends[1]]].concat();
        let mut reader = Reader::new(twice.as_slice(), state.clone());
        assert!(Message::read(&mut reader).is_ok());
        assert!(Message::read(&mut reader).is_err(), "one repeated");
        // Nor can a side be sent its own words.
        let mut mirror = Reader::new(wire.as_slice(), writer.state.clone());
        assert!(Message::read(&mut mirror).is_err());
    }

    #[test]
    fn keys_have_to_be_whole() {
        assert_eq!(Key::parse(&format!("{}\r\n", "0f".repeat(32))).unwrap().0, [15; 32]);
        assert!(Key::parse(&format!("\u{feff}{}\r\n", "0f".repeat(32))).is_ok());
        for text in ["", "password", &"0".repeat(63), &"g".repeat(64), &"é".repeat(32)] {
            assert!(Key::parse(text).is_err(), "{text}");
        }
    }
}
