//! Sockets for ureq that obey one exchange's deadline and cancellation.
//!
//! ureq can only shut down a whole agent, and rebuilds its TLS settings for every request that
//! carries its own timeouts. So the limits travel in a thread-local instead: ureq does all its
//! socket work on the calling thread, and [`Socket`] looks them up before each wait.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, Either, LazyBuffers, NextTimeout, Transport,
};
use ureq::{Error, Timeout};

use crate::CancelToken;

/// How long names are remembered. ureq resolves before every request, even on a kept connection.
const DNS_TTL: Duration = Duration::from_secs(60);
/// How long one address may take before the next is tried beside it.
const NEXT_ADDRESS_DELAY: Duration = Duration::from_millis(250);
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_ADDRESSES: usize = 16;

#[derive(Clone, Default)]
pub(crate) struct Limits {
    pub cancel: CancelToken,
    /// When the whole exchange must be over.
    pub deadline: Option<Instant>,
    /// How long the peer may stay silent.
    pub idle: Option<Duration>,
}

thread_local! { static CURRENT: RefCell<Limits> = RefCell::default(); }

/// Puts the previous limits back when dropped.
pub(crate) struct Entered(Option<Limits>);

impl Limits {
    pub fn enter(&self) -> Entered { Entered(Some(CURRENT.replace(self.clone()))) }

    fn current() -> Self { CURRENT.with_borrow(Clone::clone) }

    fn left(&self) -> Result<Option<Duration>, Error> {
        if self.cancel.is_canceled() { return Err(canceled()); }
        let left = self.deadline.map(|end| end.saturating_duration_since(Instant::now()));
        if left.is_some_and(|left| left.is_zero()) { return Err(Error::Timeout(Timeout::Global)); }
        Ok(match (left, self.idle) { (Some(a), Some(b)) => Some(a.min(b)), (a, b) => a.or(b) })
    }
}

impl Drop for Entered {
    fn drop(&mut self) { if let Some(previous) = self.0.take() { CURRENT.set(previous); } }
}

fn canceled() -> Error { Error::Io(io::Error::other("canceled")) }

enum Event<T> { Done(T), Canceled }

/// Remembers resolved names for a minute, and forgets one that could not be connected to.
#[derive(Clone, Debug, Default)]
pub(crate) struct Names(Arc<Mutex<HashMap<String, Resolved>>>);

type Resolved = (Instant, Vec<SocketAddr>);

fn host_and_port(uri: &Uri) -> Option<String> {
    let port = uri.port_u16().unwrap_or(if uri.scheme_str() == Some("https") { 443 } else { 80 });
    Some(format!("{}:{port}", uri.host()?))
}

impl Resolver for Names {
    fn resolve(&self, uri: &Uri, _: &Config, _: NextTimeout) -> Result<ResolvedSocketAddrs, Error> {
        let name = host_and_port(uri).ok_or(Error::HostNotFound)?;
        let limits = Limits::current();
        let known = match name.parse::<SocketAddr>() {
            Ok(address) => Some(vec![address]),
            Err(_) => self.0.lock().unwrap().get(&name).filter(|(at, _)| at.elapsed() < DNS_TTL).map(|(_, list)| list.clone()),
        };
        let found = match known {
            Some(list) => list,
            None => {
                let list = look_up(name.clone(), &limits)?;
                let mut names = self.0.lock().unwrap();
                names.retain(|_, (at, _)| at.elapsed() < DNS_TTL);
                names.insert(name, (Instant::now(), list.clone()));
                list
            }
        };
        let mut addresses = self.empty();
        for address in found.into_iter().take(MAX_ADDRESSES) { addresses.push(address); }
        Ok(addresses)
    }
}

/// `getaddrinfo` cannot be interrupted, so it gets a thread that is left behind on cancellation.
fn look_up(name: String, limits: &Limits) -> Result<Vec<SocketAddr>, Error> {
    let (tx, rx) = mpsc::channel();
    let stop = tx.clone();
    let _hook = limits.cancel.on_cancel(move || { let _ = stop.send(Event::Canceled); });
    std::thread::Builder::new().name("bloom-dns".into()).spawn(move || {
        let _ = tx.send(Event::Done(name.to_socket_addrs().map(Iterator::collect::<Vec<_>>)));
    })?;
    match receive(&rx, limits.left()?) {
        Some(Event::Done(Ok(list))) if !list.is_empty() => Ok(list),
        Some(Event::Done(_)) => Err(Error::HostNotFound),
        Some(Event::Canceled) => Err(canceled()),
        None => Err(Error::Timeout(Timeout::Resolve)),
    }
}

fn receive<T>(rx: &mpsc::Receiver<T>, wait: Option<Duration>) -> Option<T> {
    match wait {
        None => rx.recv().ok(),
        Some(wait) => rx.recv_timeout(wait).ok(),
    }
}

/// Opens TCP connections, trying a host's next address beside a slow one.
#[derive(Debug, Default)]
pub(crate) struct SocketConnector(pub Names);

impl<In: Transport> Connector<In> for SocketConnector {
    type Out = Either<In, Socket>;

    fn connect(&self, details: &ConnectionDetails, chained: Option<In>) -> Result<Option<Self::Out>, Error> {
        // Already connected through a proxy.
        if let Some(chained) = chained { return Ok(Some(Either::A(chained))); }
        let stream = connect(&details.addrs, &Limits::current()).inspect_err(|_| {
            if let Some(name) = host_and_port(details.uri) { self.0.0.lock().unwrap().remove(&name); }
        })?;
        stream.set_nodelay(true)?;
        let buffers = LazyBuffers::new(details.config.input_buffer_size(), details.config.output_buffer_size());
        Ok(Some(Either::B(Socket { stream: Arc::new(stream), buffers })))
    }
}

/// Alternates between IPv6 and IPv4, keeping the resolver's preference for which goes first.
fn interleave(addresses: &[SocketAddr]) -> Vec<SocketAddr> {
    let first_is_v6 = addresses.first().is_some_and(SocketAddr::is_ipv6);
    let (mut a, mut b): (Vec<_>, Vec<_>) = addresses.iter().copied().partition(|address| address.is_ipv6() == first_is_v6);
    let mut out = Vec::with_capacity(addresses.len());
    a.reverse();
    b.reverse();
    while !(a.is_empty() && b.is_empty()) { out.extend(a.pop()); out.extend(b.pop()); }
    out
}

fn connect(addresses: &[SocketAddr], limits: &Limits) -> Result<TcpStream, Error> {
    let (tx, rx) = mpsc::channel();
    let stop = tx.clone();
    let _hook = limits.cancel.on_cancel(move || { let _ = stop.send(Event::Canceled); });
    let mut waiting = interleave(addresses).into_iter();
    let (mut pending, mut failure) = (0, None);
    loop {
        let left = limits.left()?;
        if let Some(address) = waiting.next() {
            let (tx, limit) = (tx.clone(), left.unwrap_or(DEFAULT_CONNECT_TIMEOUT));
            std::thread::Builder::new().name("bloom-connect".into()).spawn(move || {
                let _ = tx.send(Event::Done(TcpStream::connect_timeout(&address, limit)));
            })?;
            pending += 1;
        }
        if pending == 0 { return Err(failure.map_or(Error::HostNotFound, Error::Io)); }
        let more = waiting.len() > 0;
        let wait = if more { Some(left.map_or(NEXT_ADDRESS_DELAY, |left| left.min(NEXT_ADDRESS_DELAY))) } else { left };
        match receive(&rx, wait) {
            Some(Event::Done(Ok(stream))) => return Ok(stream),
            Some(Event::Done(Err(error))) => { pending -= 1; failure = failure.or(Some(error)); }
            Some(Event::Canceled) => return Err(canceled()),
            None if more => {}
            None => return Err(Error::Timeout(Timeout::Connect)),
        }
    }
}

/// A TCP connection that shuts down when the request using it is canceled.
#[derive(Debug)]
pub(crate) struct Socket { stream: Arc<TcpStream>, buffers: LazyBuffers }

/// Ends the call another thread is blocked in, and every later one.
fn interrupt(stream: &TcpStream) {
    let _ = stream.shutdown(Shutdown::Both);
    // On Windows a shutdown only refuses new calls; one that already waits goes on waiting.
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawSocket;
        // SAFETY: the socket is open for as long as `stream` is borrowed, and without an
        // `OVERLAPPED` the call takes no other pointer.
        unsafe { windows_sys::Win32::System::IO::CancelIoEx(stream.as_raw_socket() as _, std::ptr::null()); }
    }
}

/// Repeats one socket call until it does something, within the current limits.
fn io_within_limits(
    stream: &Arc<TcpStream>, set_timeout: fn(&TcpStream, Option<Duration>) -> io::Result<()>,
    mut call: impl FnMut(&TcpStream) -> io::Result<usize>,
) -> Result<usize, Error> {
    let limits = Limits::current();
    let stop = stream.clone();
    let _hook = limits.cancel.on_cancel(move || interrupt(&stop));
    loop {
        set_timeout(stream, limits.left()?)?;
        match call(stream) {
            Ok(count) => return Ok(count),
            Err(error) => match error.kind() {
                io::ErrorKind::Interrupted => {}
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => return Err(Error::Timeout(Timeout::Global)),
                _ => return Err(error.into()),
            },
        }
    }
}

impl Transport for Socket {
    fn buffers(&mut self) -> &mut dyn Buffers { &mut self.buffers }

    fn transmit_output(&mut self, amount: usize, _: NextTimeout) -> Result<(), Error> {
        let mut output = &self.buffers.output()[..amount];
        while !output.is_empty() {
            let sent = io_within_limits(&self.stream, TcpStream::set_write_timeout, |mut stream| stream.write(output))?;
            if sent == 0 { return Err(Error::Io(io::ErrorKind::WriteZero.into())); }
            output = &output[sent..];
        }
        Ok(())
    }

    fn await_input(&mut self, _: NextTimeout) -> Result<bool, Error> {
        let input = self.buffers.input_append_buf();
        let received = io_within_limits(&self.stream, TcpStream::set_read_timeout, |mut stream| stream.read(input))?;
        self.buffers.input_appended(received);
        Ok(received > 0)
    }

    /// An idle connection is good while it has nothing to say: data or an end of stream means the
    /// server gave up on it.
    fn is_open(&mut self) -> bool {
        let silent = self.stream.set_nonblocking(true).is_ok()
            && matches!(self.stream.peek(&mut [0]), Err(error) if error.kind() == io::ErrorKind::WouldBlock);
        self.stream.set_nonblocking(false).is_ok() && silent
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_families_take_turns() {
        let parse = |list: &[&str]| list.iter().map(|a| a.parse().unwrap()).collect::<Vec<SocketAddr>>();
        let sorted = interleave(&parse(&["[::1]:1", "[::2]:1", "[::3]:1", "1.1.1.1:1"]));
        assert_eq!(sorted, parse(&["[::1]:1", "1.1.1.1:1", "[::2]:1", "[::3]:1"]));
    }

    #[test]
    fn a_refused_address_falls_through_to_the_next() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let open = listener.local_addr().unwrap();
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        assert_eq!(connect(&[closed, open], &Limits::default()).unwrap().peer_addr().unwrap(), open);
        let refused = connect(&[closed], &Limits::default()).unwrap_err();
        assert!(matches!(refused, Error::Io(e) if e.kind() == io::ErrorKind::ConnectionRefused));
    }
}
