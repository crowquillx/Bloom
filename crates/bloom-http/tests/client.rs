//! `UreqClient` against a loopback server.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use bloom_http::{
    CancelToken, HttpTransport, NetworkFailure, Redirects, Request, RequestOptions, UreqClient,
};

/// One request as the server saw it: head lines in lower case, then the body.
type Seen = (String, String);

struct Server { address: SocketAddr, seen: Arc<Mutex<Vec<Seen>>>, connections: Arc<Mutex<Vec<TcpStream>>> }

impl Server {
    /// Answers every request with what `respond` returns for its head. An empty answer holds the
    /// connection open in silence.
    fn new(respond: impl Fn(&str) -> Vec<u8> + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = Self { address: listener.local_addr().unwrap(), seen: Arc::default(), connections: Arc::default() };
        let (seen, connections, respond) = (server.seen.clone(), server.connections.clone(), Arc::new(respond));
        std::thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                connections.lock().unwrap().push(stream.try_clone().unwrap());
                let (seen, respond) = (seen.clone(), respond.clone());
                std::thread::spawn(move || serve(stream, &seen, &*respond));
            }
        });
        server
    }

    fn url(&self, path: &str) -> String { format!("http://{}{path}", self.address) }
    fn seen(&self) -> Vec<Seen> { self.seen.lock().unwrap().clone() }
    fn connections(&self) -> usize { self.connections.lock().unwrap().len() }
}

fn serve(stream: TcpStream, seen: &Mutex<Vec<Seen>>, respond: &dyn Fn(&str) -> Vec<u8>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    loop {
        let mut head = String::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 { return; }
            if line == "\r\n" { break; }
            head.push_str(&line);
        }
        let head = head.to_lowercase();
        let length = head.lines().find_map(|line| line.strip_prefix("content-length: ")).map_or(0, |n| n.parse().unwrap());
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let answer = respond(&head);
        seen.lock().unwrap().push((head, String::from_utf8(body).unwrap()));
        let _ = (&stream).write_all(&answer);
        if answer.windows(17).any(|part| part == b"connection: close") { let _ = stream.shutdown(Shutdown::Both); return; }
    }
}

fn ok(body: &str) -> Vec<u8> { format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{body}", body.len()).into_bytes() }

fn direct() -> HttpTransport { HttpTransport::new(Arc::new(UreqClient::with_proxies(None, None, ""))) }

/// One attempt that fails a broken test quickly.
fn once() -> RequestOptions {
    RequestOptions::idempotent().immediate(1).attempt_timeout(Duration::from_secs(5))
}

fn path(head: &str) -> &str { head.split(' ').nth(1).unwrap() }

#[test]
fn requests_arrive_whole_and_reuse_the_connection() {
    let server = Server::new(|head| if head.starts_with("get") { ok("hello") } else { ok("") });
    let transport = direct();
    let answer = transport.send(&once(), Request::get(server.url("/a?x=1#top")).header("X-Test", "Yes")).unwrap();
    assert_eq!((answer.status, answer.body.as_slice()), (200, &b"hello"[..]));
    transport.send(&once(), Request::post(server.url("/b"), "body")).unwrap();
    transport.send(&once(), Request::post(server.url("/empty"), "")).unwrap();
    transport.send(&once(), Request::delete(server.url("/c")).body("gone")).unwrap();
    let seen = server.seen();
    assert!(seen[0].0.starts_with("get /a?x=1 http/1.1\r\n") && seen[0].0.contains("x-test: yes"), "{}", seen[0].0);
    assert!(seen[0].0.contains("user-agent: bloom/"), "{}", seen[0].0);
    assert_eq!((path(&seen[1].0), seen[1].1.as_str()), ("/b", "body"));
    assert!(seen[2].0.contains("content-length: 0"), "{}", seen[2].0);
    assert!(seen[3].0.starts_with("delete /c") && seen[3].1 == "gone");
    assert_eq!(server.connections(), 1);
}

#[test]
fn a_dropped_kept_connection_is_replaced() {
    let server = Server::new(|_| ok("x"));
    let transport = direct();
    transport.send(&once(), Request::get(server.url("/"))).unwrap();
    server.connections.lock().unwrap()[0].shutdown(Shutdown::Both).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    transport.send(&once(), Request::get(server.url("/"))).unwrap();
    assert_eq!(server.connections(), 2);
}

#[test]
fn redirects_keep_credentials_on_their_own_origin() {
    let other = Server::new(|_| ok("other"));
    let away = other.url("/landing");
    let server = Server::new(move |head| match path(head) {
        "/same" => b"HTTP/1.1 302 Found\r\nlocation: /target\r\ncontent-length: 0\r\n\r\n".to_vec(),
        "/kept" => b"HTTP/1.1 307 Temporary\r\nlocation: /target\r\ncontent-length: 0\r\n\r\n".to_vec(),
        "/away" => format!("HTTP/1.1 302 Found\r\nlocation: {away}\r\ncontent-length: 0\r\n\r\n").into_bytes(),
        "/loop" => b"HTTP/1.1 302 Found\r\nlocation: /loop\r\ncontent-length: 0\r\n\r\n".to_vec(),
        _ => ok("target"),
    });
    let transport = direct();
    let send = |request: Request| {
        transport.send(&once(), request.header("Authorization", "Bearer t").header("X-Profile-Token", "p").header("Accept", "a/b"))
    };
    let answer = send(Request::post(server.url("/same"), "body")).unwrap();
    assert_eq!((answer.url, answer.body.as_slice()), (server.url("/target"), &b"target"[..]));
    let (head, body) = server.seen()[1].clone();
    assert!(head.starts_with("get /target") && head.contains("bearer t") && body.is_empty(), "{head}");
    send(Request::post(server.url("/kept"), "body")).unwrap();
    let (head, body) = server.seen()[3].clone();
    assert!(head.starts_with("post /target") && body == "body", "{head}");

    send(Request::get(server.url("/away"))).unwrap();
    let head = other.seen()[0].0.clone();
    assert!(!head.contains("authorization") && !head.contains("x-profile-token") && head.contains("accept: a/b"), "{head}");

    let manual = send(Request::get(server.url("/away")).redirects(Redirects::Manual)).unwrap();
    assert_eq!((manual.status, manual.header("Location")), (302, Some(other.url("/landing").as_str())));
    assert_eq!(send(Request::get(server.url("/loop"))).unwrap_err().network, Some(NetworkFailure::TooManyRedirects));
}

#[test]
fn a_redirect_takes_no_body_to_another_origin() {
    for status in [307, 308] {
        let other = Server::new(|_| ok("other"));
        let away = other.url("/landing");
        let server = Server::new(move |_| format!("HTTP/1.1 {status} Moved\r\nlocation: {away}\r\ncontent-length: 0\r\n\r\n").into_bytes());
        let login = Request::post(server.url("/login"), r#"{"Username":"a","Pw":"secret"}"#);
        assert_eq!(direct().send(&once(), login).unwrap_err().network, Some(NetworkFailure::ForeignRedirect));
        assert!(other.seen().is_empty(), "{status}");
        // Without one there is nothing to give away.
        assert_eq!(direct().send(&once(), Request::get(server.url("/a"))).unwrap().body, b"other");
    }
}

#[test]
fn a_silent_server_runs_into_the_deadline() {
    let server = Server::new(|head| match path(head) {
        "/body" => b"HTTP/1.1 200 OK\r\ncontent-length: 10\r\n\r\nhalf".to_vec(),
        "/401" => b"HTTP/1.1 401 No\r\ncontent-length: 10\r\n\r\nhalf".to_vec(),
        _ => Vec::new(),
    });
    let transport = direct();
    let fail = |path: &str, options: RequestOptions| transport.send(&options, Request::get(server.url(path))).unwrap_err();
    let short = once().attempt_timeout(Duration::from_millis(80));
    for (path, status) in [("/silent", None), ("/body", Some(200)), ("/401", Some(401))] {
        let error = fail(path, short);
        assert_eq!((error.network, error.status), (Some(NetworkFailure::Timeout), status), "{path}");
    }
    let idle = RequestOptions { idle_timeout: Some(Duration::from_millis(80)), attempt_timeout: None, ..once() };
    assert_eq!(fail("/body", idle).network, Some(NetworkFailure::Timeout));
}

#[test]
fn broken_answers_are_told_apart() {
    let server = Server::new(|head| match path(head) {
        "/short" => b"HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: 10\r\n\r\nhalf".to_vec(),
        "/short-error" => b"HTTP/1.1 503 Busy\r\nconnection: close\r\ncontent-length: 10\r\n\r\nhalf".to_vec(),
        _ => b"nonsense\r\n\r\nconnection: close".to_vec(),
    });
    let fail = |url: String| direct().send(&once(), Request::get(url)).unwrap_err();
    let short = fail(server.url("/short"));
    assert_eq!((short.network, short.status), (Some(NetworkFailure::ConnectionClosed), Some(200)));
    let error = fail(server.url("/short-error"));
    assert_eq!((error.network, error.status, error.body.as_slice()), (None, Some(503), &b"half"[..]));
    assert_eq!(fail(server.url("/")).network, Some(NetworkFailure::Protocol));
    let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    assert_eq!(fail(format!("http://{closed}/")).network, Some(NetworkFailure::ConnectionRefused));
    assert_eq!(fail("ftp://127.0.0.1/".into()).network, Some(NetworkFailure::InvalidRequest));
    assert_eq!(fail("/no/host".into()).network, Some(NetworkFailure::InvalidRequest));
    // Something that does not speak TLS.
    let plain = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = plain.local_addr().unwrap();
    std::thread::spawn(move || {
        let (mut stream, _) = plain.accept().unwrap();
        stream.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").unwrap();
        let _ = stream.read_to_end(&mut Vec::new());
    });
    assert_eq!(fail(format!("https://{address}/")).network, Some(NetworkFailure::Tls));
}

#[test]
fn cancellation_interrupts_a_blocked_read_at_once() {
    let server = Server::new(|head| match path(head) {
        "/body" => b"HTTP/1.1 200 OK\r\ncontent-length: 10\r\n\r\nhalf".to_vec(),
        // Without a length, a closed connection would otherwise look like a complete body.
        "/open-ended" => b"HTTP/1.1 200 OK\r\n\r\nhalf".to_vec(),
        _ => Vec::new(),
    });
    let transport = direct();
    for path in ["/silent", "/body", "/open-ended"] {
        let (cancel, before) = (CancelToken::new(), server.seen().len());
        let started = Instant::now();
        std::thread::scope(|scope| {
            let call = scope.spawn(|| transport.send_with(&once(), &cancel, || Some(Request::get(server.url(path)))));
            while server.seen().len() == before { std::thread::sleep(Duration::from_millis(2)); }
            cancel.cancel();
            assert!(call.join().unwrap().unwrap_err().is_canceled(), "{path}");
        });
        assert!(started.elapsed() < Duration::from_secs(5), "{path}");
    }
}

#[test]
fn a_streamed_body_arrives_in_parts_and_can_be_canceled() {
    let server = Server::new(|_| b"HTTP/1.1 200 OK\r\ncontent-length: 10\r\n\r\nhalf".to_vec());
    let cancel = CancelToken::new();
    let mut answer = direct().open(&once(), &cancel, &Request::get(server.url("/"))).unwrap();
    assert_eq!((answer.status, answer.content_length()), (200, Some(10)));
    let mut part = [0; 4];
    answer.body.read_exact(&mut part).unwrap();
    assert_eq!(&part, b"half");
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        tx.send(()).unwrap();
        answer.body.read(&mut [0; 4]).unwrap_err()
    });
    rx.recv().unwrap();
    cancel.cancel();
    assert_eq!(NetworkFailure::from_io(&reader.join().unwrap()), NetworkFailure::Canceled);
}

#[test]
fn compressed_answers_are_bounded_after_decompression() {
    // 1000 times "a".
    const GZIP: &[u8] = &[
        0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0xff, 0x4b, 0x4c, 0x1c, 0x05, 0xa3, 0x60, 0x14, 0x0c, 0x77, 0x00, 0x00, 0x03, 0xda, 0x38, 0x9a, 0xe8, 0x03, 0x00, 0x00,
    ];
    let server = Server::new(|head| {
        assert!(head.contains("accept-encoding: gzip"), "{head}");
        [format!("HTTP/1.1 200 OK\r\ncontent-encoding: gzip\r\ncontent-length: {}\r\n\r\n", GZIP.len()).as_bytes(), GZIP].concat()
    });
    let send = |limit| direct().send(&once(), Request::get(server.url("/")).max_response_bytes(limit));
    assert_eq!(send(1000).unwrap().body, vec![b'a'; 1000]);
    assert_eq!(send(999).unwrap_err().network, Some(NetworkFailure::ResponseTooLarge));
}

#[test]
fn a_proxy_is_used_except_for_bypassed_and_local_hosts() {
    // Tells the client's request apart from a CONNECT, and refuses it.
    let proxy = Server::new(|_| b"HTTP/1.1 502 No\r\nconnection: close\r\ncontent-length: 0\r\n\r\n".to_vec());
    let address = format!("http://{}", proxy.address);
    let transport = HttpTransport::new(Arc::new(UreqClient::with_proxies(Some(&address), None, "skipped.invalid")));
    let options = once();
    transport.send(&options, Request::get("http://10.255.255.1/x")).unwrap_err();
    assert_eq!(proxy.seen().len(), 1, "the request goes through the proxy");
    let server = Server::new(|_| ok("local"));
    transport.send(&options, Request::get(server.url("/"))).unwrap();
    transport.send(&options, Request::get("http://skipped.invalid/")).unwrap_err();
    assert_eq!(proxy.seen().len(), 1);
}
