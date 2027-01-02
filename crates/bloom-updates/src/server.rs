//! A server on this machine that answers one way.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::Duration;

#[derive(Clone, Copy)]
pub enum Behavior {
    Answer, Redirect,
    /// Ends ten bytes early.
    Truncate,
    /// Says nothing.
    Hang,
    /// Goes silent within the body.
    Stall,
}

/// Returns the base URL. The thread ends with the test process.
pub fn serve(behavior: Behavior, body: impl AsRef<[u8]>) -> String {
    let (listener, body) = (TcpListener::bind("127.0.0.1:0").unwrap(), body.as_ref().to_vec());
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            while lines.next().and_then(Result::ok).is_some_and(|line| !line.is_empty()) {}
            let mut answer = |length: usize, body: &[u8]| {
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n");
                let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(body));
            };
            match behavior {
                Behavior::Answer => answer(body.len(), &body),
                Behavior::Truncate => answer(body.len() + 10, &body),
                Behavior::Stall => { answer(1024, b"partial"); std::thread::sleep(Duration::from_secs(5)); }
                Behavior::Hang => std::thread::sleep(Duration::from_secs(5)),
                Behavior::Redirect => {
                    let _ = stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: https://evil.example/update\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
            }
        }
    });
    url
}
