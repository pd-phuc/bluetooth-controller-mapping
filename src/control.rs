//! Lets commands such as `anypad map` talk to a running AnyPad, without root.
//!
//! The client sends one line. `restart <address>` applies changed settings, `call` looks for
//! controllers right away, and `lend <address or ->` turns the connection into a stream of raw
//! input from a controller.

use std::{
    collections::BTreeMap,
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{PermissionsExt, chown},
            net::{UnixListener, UnixStream},
        },
    },
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use evdev::{EventType, InputEvent};

use crate::{
    mapping::Capabilities,
    pad::Input,
    session::{End, TICK},
};

const DIR: &str = "/run/anypad";
const SOCKET: &str = "/run/anypad/control.sock";

pub enum Request {
    Restart(String),
    Call,
    /// `None` accepts any controller.
    Lend(Option<String>, UnixStream),
}

pub struct Server(UnixListener);

impl Server {
    /// Only root and the given user may connect.
    pub fn start(owner: Option<(u32, u32)>) -> Result<Self> {
        if running() {
            bail!("AnyPad is already running");
        }
        fs::create_dir_all(DIR)?;
        // Left over from a process that was killed.
        let _ = fs::remove_file(SOCKET);
        let listener = UnixListener::bind(SOCKET).context("could not create the control socket")?;
        fs::set_permissions(SOCKET, fs::Permissions::from_mode(0o600))?;
        if let Some((uid, gid)) = owner {
            chown(SOCKET, Some(uid), Some(gid))?;
        }
        listener.set_nonblocking(true)?;
        Ok(Self(listener))
    }

    /// The next waiting request, if any.
    pub fn poll(&self) -> Option<Request> {
        let (stream, _) = self.0.accept().ok()?;
        read_request(stream).ok().flatten()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(SOCKET);
    }
}

fn read_request(stream: UnixStream) -> io::Result<Option<Request>> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_millis(500)))?;
    // A slow client must not hold up the game.
    stream.set_write_timeout(Some(Duration::from_millis(500)))?;
    let mut line = String::new();
    BufReader::new((&stream).take(100)).read_line(&mut line)?;
    Ok(match line.trim().split_once(' ') {
        None if line.trim() == "call" => Some(Request::Call),
        Some(("restart", address)) => Some(Request::Restart(address.to_owned())),
        Some(("lend", "-")) => Some(Request::Lend(None, stream)),
        Some(("lend", address)) => Some(Request::Lend(Some(address.to_owned()), stream)),
        _ => None,
    })
}

/// Whether an AnyPad is running, even if this user may not talk to it.
pub fn running() -> bool {
    match UnixStream::connect(SOCKET) {
        Ok(_) => true,
        Err(e) => e.kind() == io::ErrorKind::PermissionDenied && Path::new(SOCKET).exists(),
    }
}

/// `false` if no AnyPad is running.
pub fn notify(request: &str) -> bool {
    UnixStream::connect(SOCKET).is_ok_and(|mut s| writeln!(s, "{request}").is_ok())
}

fn write_event(out: &mut String, event: &InputEvent) {
    let kind = event.event_type().0;
    out.push_str(&format!("{kind} {} {}\n", event.code(), event.value()));
}

/// First lines of a lent stream: identity, then what the controller offers and its state.
pub fn introduce(mut client: &UnixStream, address: &str, name: &str) -> io::Result<()> {
    writeln!(client, "{address} {}", name.replace('\n', " "))
}

/// Forwards raw input to a setup command until it hangs up.
pub fn lend(input: &mut impl Input, client: UnixStream, stop: &AtomicBool) -> End {
    match try_lend(input, client, stop) {
        Ok(end) => end,
        // The client is gone.
        Err(_) => End::Restart,
    }
}

fn try_lend(input: &mut impl Input, mut client: UnixStream, stop: &AtomicBool) -> io::Result<End> {
    let device = input.capabilities();
    let keys: Vec<_> = device.keys.iter().map(u16::to_string).collect();
    let axes = device.axes.iter();
    let axes: Vec<_> = axes
        .map(|(axis, (min, max))| format!("{axis}:{min}:{max}"))
        .collect();
    let mut text = format!("{}\n{}\n", keys.join(" "), axes.join(" "));
    for event in input.state().unwrap_or_default() {
        write_event(&mut text, &event);
    }
    client.write_all(text.as_bytes())?;
    client.set_nonblocking(true)?;
    while !stop.load(Ordering::Relaxed) {
        // The client never sends anything more, so this only notices when it hangs up.
        match client.read(&mut [0; 16]) {
            Ok(0) => return Ok(End::Restart),
            Err(e) if e.kind() != io::ErrorKind::WouldBlock => return Err(e),
            _ => {}
        }
        let Ok(events) = input.read(TICK) else {
            return Ok(End::Lost);
        };
        let mut text = String::new();
        for event in &events {
            write_event(&mut text, event);
        }
        client.write_all(text.as_bytes())?;
    }
    Ok(End::Stopped)
}

/// A controller lent by the running AnyPad.
pub struct RemotePad {
    stream: UnixStream,
    buffer: Vec<u8>,
    capabilities: Capabilities,
    state: BTreeMap<(u16, u16), i32>,
    pub address: String,
    pub name: String,
}

impl RemotePad {
    /// Waits until a controller is connected. `None` if no AnyPad is running.
    pub fn borrow(mac: Option<&str>, stop: &AtomicBool) -> Result<Option<Self>> {
        let mut stream = match UnixStream::connect(SOCKET) {
            Ok(stream) => stream,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                bail!("AnyPad is running for another user")
            }
            Err(_) => return Ok(None),
        };
        writeln!(stream, "lend {}", mac.unwrap_or("-"))?;
        Self::receive(stream, stop).map(Some)
    }

    fn receive(stream: UnixStream, stop: &AtomicBool) -> Result<Self> {
        stream.set_nonblocking(true)?;
        let mut pad = Self {
            stream,
            buffer: Vec::new(),
            capabilities: Capabilities::default(),
            state: BTreeMap::new(),
            address: String::new(),
            name: String::new(),
        };
        let mut lines = Vec::new();
        while lines.len() < 3 {
            if stop.load(Ordering::Relaxed) {
                bail!("stopped, nothing was saved");
            }
            pad.fill(TICK).context("AnyPad closed the connection")?;
            while lines.len() < 3
                && let Some(line) = pad.next_line()
            {
                lines.push(line);
            }
        }
        let (address, name) = lines[0].split_once(' ').context("unexpected answer")?;
        pad.address = address.to_owned();
        pad.name = name.to_owned();
        pad.capabilities.keys = lines[1]
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<_, _>>()?;
        for axis in lines[2].split_whitespace() {
            let mut parts = axis.split(':');
            let mut next = || parts.next().context("unexpected answer");
            let (code, min, max) = (next()?.parse()?, next()?.parse()?, next()?.parse()?);
            pad.capabilities.axes.insert(code, (min, max));
        }
        Ok(pad)
    }

    /// Reads what is available, waiting for up to `timeout`.
    fn fill(&mut self, timeout: Duration) -> io::Result<()> {
        let mut poll = libc::pollfd {
            fd: self.stream.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        if unsafe { libc::poll(&mut poll, 1, timeout.as_millis() as libc::c_int) } <= 0 {
            return Ok(());
        }
        let mut chunk = [0; 4096];
        match self.stream.read(&mut chunk) {
            Ok(0) => Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                self.buffer.extend_from_slice(&chunk[..n]);
                Ok(())
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn next_line(&mut self) -> Option<String> {
        let end = self.buffer.iter().position(|b| *b == b'\n')?;
        let line: Vec<u8> = self.buffer.drain(..=end).collect();
        Some(String::from_utf8_lossy(&line).trim().to_owned())
    }
}

impl Input for RemotePad {
    fn read(&mut self, timeout: Duration) -> io::Result<Vec<InputEvent>> {
        if !self.buffer.contains(&b'\n') {
            self.fill(timeout)?;
        }
        let mut events = Vec::new();
        while let Some(line) = self.next_line() {
            let mut numbers = line.split(' ').map(str::parse::<i32>);
            let (Some(Ok(kind)), Some(Ok(code)), Some(Ok(value))) =
                (numbers.next(), numbers.next(), numbers.next())
            else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            let event = InputEvent::new(kind as u16, code as u16, value);
            self.state.insert((kind as u16, code as u16), value);
            events.push(event);
        }
        Ok(events)
    }

    fn state(&self) -> io::Result<Vec<InputEvent>> {
        let known = self.state.iter();
        Ok(known
            .filter(|((kind, _), _)| *kind != EventType::SYNCHRONIZATION.0)
            .map(|((kind, code), value)| InputEvent::new(*kind, *code, *value))
            .collect())
    }

    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;
    use crate::{mapping::tests::android_pad, session::tests::SimulatedPad};

    static GO: AtomicBool = AtomicBool::new(false);

    #[test]
    fn lent_input_arrives_and_hanging_up_gives_it_back() {
        let (server, client) = UnixStream::pair().unwrap();
        let mut pad = SimulatedPad {
            reports: [vec![InputEvent::new(1, 0x130, 1)]].into(),
            held: vec![InputEvent::new(3, 1, 200)],
            stay_connected: true,
            capabilities: android_pad(),
        };
        let lender = thread::spawn(move || {
            introduce(&server, "AA:BB", "Some Pad").unwrap();
            lend(&mut pad, server, &GO)
        });
        let mut remote = RemotePad::receive(client, &GO).unwrap();
        assert_eq!((&*remote.address, &*remote.name), ("AA:BB", "Some Pad"));
        assert_eq!(remote.capabilities().axes, android_pad().axes);
        assert_eq!(remote.capabilities().keys, android_pad().keys);

        let mut seen = Vec::new();
        while !seen.contains(&(1, 0x130, 1)) {
            let events = remote.read(TICK).unwrap();
            seen.extend(
                events
                    .iter()
                    .map(|e| (e.event_type().0, e.code(), e.value())),
            );
        }
        let state = remote.state().unwrap();
        assert!(state.iter().any(|e| e.code() == 1 && e.value() == 200));
        drop(remote);
        assert_eq!(lender.join().unwrap(), End::Restart);
    }

    #[test]
    fn requests_are_understood() {
        let ask = |text: &str| {
            let (server, mut client) = UnixStream::pair().unwrap();
            client.write_all(text.as_bytes()).unwrap();
            drop(client);
            read_request(server).unwrap()
        };
        assert!(matches!(ask("call\n"), Some(Request::Call)));
        assert!(matches!(ask("restart AA:BB\n"), Some(Request::Restart(a)) if a == "AA:BB"));
        assert!(matches!(ask("lend -\n"), Some(Request::Lend(None, _))));
        assert!(matches!(ask("lend AA\n"), Some(Request::Lend(Some(_), _))));
        assert!(ask("shutdown now\n").is_none());
        assert!(ask("").is_none());
    }
}
