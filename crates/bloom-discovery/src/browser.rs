use std::collections::HashSet;
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::LanServerAdvert;

/// Receives adverts, on any thread.
pub type Found = Arc<dyn Fn(LanServerAdvert) + Send + Sync>;

/// One way of finding servers. [`crate::ServerDiscovery`] decides when it runs and asks again.
pub trait LanServerBrowser: Send {
    /// Opens the sockets and reports adverts to `found`, each distinct one once. False when it
    /// cannot run on this machine.
    fn start(&mut self, found: Found) -> bool;
    /// Sends one round of queries.
    fn query(&mut self);
    /// Closes the sockets and forgets what was found.
    fn stop(&mut self);
}

/// Most distinct adverts one browser reports per search.
const MAX_REPORTED: usize = 64;

/// Remembers which adverts were already reported.
#[derive(Default)]
pub(crate) struct Reported(HashSet<String>);

impl Reported {
    pub fn is_new(&mut self, advert: &LanServerAdvert) -> bool {
        self.0.len() < MAX_REPORTED && self.0.insert(advert.signature())
    }
}

/// How often a listener looks up from its socket. This is also how long the socket outlives `stop`.
const POLL: Duration = Duration::from_millis(200);

/// Threads that read sockets until dropped.
#[derive(Default)]
pub(crate) struct Listeners(Arc<AtomicBool>);

impl Listeners {
    pub fn listen(&self, socket: UdpSocket, max_bytes: usize, handle: impl Fn(&[u8], SocketAddr) + Send + 'static) -> io::Result<()> {
        socket.set_read_timeout(Some(POLL))?;
        let stopped = self.0.clone();
        std::thread::Builder::new().name("bloom-discovery".into()).spawn(move || {
            let mut buffer = vec![0; max_bytes];
            while !stopped.load(Ordering::Acquire) {
                match socket.recv_from(&mut buffer) {
                    Ok((size, sender)) => handle(&buffer[..size], sender),
                    Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted) => {}
                    // Windows reports an earlier send nobody listened for, or a datagram that was
                    // too long, as a receive error. The pause keeps a lasting error from spinning.
                    Err(_) => std::thread::sleep(POLL / 10),
                }
            }
        })?;
        Ok(())
    }
}

impl Drop for Listeners {
    fn drop(&mut self) { self.0.store(true, Ordering::Release); }
}
