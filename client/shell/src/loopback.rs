//! Where the identity provider sends the browser back after a sign-in: a
//! one-shot HTTP listener on 127.0.0.1 (RFC 8252, "loopback redirect").
//!
//! The listener runs on a thread of its own. It answers until a request for
//! "/" carries a `state` parameter (other requests, such as /favicon.ico,
//! get a 404), hands that request's query string to the caller, and stops.
//! It also stops after a timeout or when cancelled.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// The query string of a request line that is the sign-in's answer:
/// "GET /?code=…&state=… HTTP/1.1" gives "code=…&state=…".
pub fn answer_query(request_line: &str) -> Option<&str> {
    let mut parts = request_line.split_whitespace();
    if parts.next()? != "GET" {
        return None;
    }
    let target = parts.next()?;
    let query = target.strip_prefix("/?")?;
    let has_state = query.split('&').any(|pair| pair.starts_with("state="));
    has_state.then_some(query)
}

/// The page the browser shows once the sign-in reached the app.
pub fn answer_page() -> String {
    let body = "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width\"><title>Signed in · Notes</title>\
<body style=\"margin:0;min-height:100vh;display:grid;place-items:center;background:#fbf2df;\
color:#171d3a;font-family:'Segoe UI',system-ui,sans-serif\">\
<main style=\"max-width:24rem;margin:1rem;padding:1.4rem 1.6rem;background:#fffaee;\
border:2px solid #171d3a;border-radius:10px;box-shadow:6px 6px 0 #171d3a\">\
<h1 style=\"margin:0 0 .5rem;font-family:'Noto Serif',Georgia,serif;font-size:1.5rem\">Signed in \
<span style=\"display:inline-block;padding:0 .25rem;background:#cf3421;color:#fff6e6;\
border-radius:4px;transform:rotate(-4deg)\">記</span></h1>\
<p style=\"margin:0\">You can close this tab and return to Notes.</p></main></body></html>";
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

const NOT_FOUND: &str = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

/// A running listener.
pub struct Loopback {
    port: u16,
    cancelled: Arc<AtomicBool>,
}

impl Loopback {
    /// Binds 127.0.0.1 on a free port and waits on a thread of its own.
    /// `done` gets the answer's query string, or why there is none
    /// ("cancelled", "timeout" or an I/O error), exactly once.
    pub fn start(
        timeout: Duration,
        done: impl FnOnce(Result<String, String>) + Send + 'static,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        std::thread::Builder::new()
            .name("notes-sign-in".into())
            .spawn(move || done(serve(&listener, &stop, timeout)))?;
        Ok(Self { port, cancelled })
    }

    /// Where the provider sends the browser back.
    pub fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}/", self.port)
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn serve(
    listener: &TcpListener,
    cancelled: &AtomicBool,
    timeout: Duration,
) -> Result<String, String> {
    let deadline = Instant::now() + timeout;
    loop {
        if cancelled.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        if Instant::now() >= deadline {
            return Err("timeout".into());
        }
        match listener.accept() {
            Ok((stream, _)) => {
                if let Some(query) = handle(stream) {
                    return Ok(query);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => return Err(error.to_string()),
        }
    }
}

/// Reads one request; answers it; returns the query if it was the answer.
fn handle(stream: TcpStream) -> Option<String> {
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    reader.read_line(&mut request_line).ok()?;
    // The rest of the head; the body (there is none for GET) is not read.
    let mut line = String::new();
    while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
        line.clear();
    }
    let mut stream = reader.into_inner();
    match answer_query(request_line.trim_end()) {
        Some(query) => {
            let query = query.to_string();
            let _ = stream.write_all(answer_page().as_bytes());
            let _ = stream.flush();
            Some(query)
        }
        None => {
            let _ = stream.write_all(NOT_FOUND.as_bytes());
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::sync::mpsc;

    #[test]
    fn request_lines() {
        assert_eq!(
            answer_query("GET /?code=a&state=b HTTP/1.1"),
            Some("code=a&state=b")
        );
        assert_eq!(answer_query("GET /?state=b HTTP/1.1"), Some("state=b"));
        assert_eq!(answer_query("GET /favicon.ico HTTP/1.1"), None);
        assert_eq!(answer_query("GET /?code=a HTTP/1.1"), None);
        assert_eq!(answer_query("POST /?state=b HTTP/1.1"), None);
        assert_eq!(answer_query("GET /other?state=b HTTP/1.1"), None);
        assert_eq!(answer_query(""), None);
    }

    fn fetch(port: u16, path: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUser-Agent: test\r\n\r\n"
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer
    }

    #[test]
    fn a_browser_comes_back() {
        let (send, receive) = mpsc::channel();
        let loopback =
            Loopback::start(Duration::from_secs(10), move |r| send.send(r).unwrap()).unwrap();
        assert!(loopback.redirect_uri().starts_with("http://127.0.0.1:"));
        let port = loopback.port;
        // The browser asks for an icon first: not the answer.
        assert!(fetch(port, "/favicon.ico").starts_with("HTTP/1.1 404"));
        let page = fetch(port, "/?state=s1&code=c1");
        assert!(page.starts_with("HTTP/1.1 200 OK"));
        assert!(page.contains("You can close this tab and return to Notes."));
        assert_eq!(
            receive.recv_timeout(Duration::from_secs(5)).unwrap(),
            Ok("state=s1&code=c1".into())
        );
        // The listener is gone after the answer.
        std::thread::sleep(Duration::from_millis(100));
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    }

    #[test]
    fn cancel_and_timeout() {
        let (send, receive) = mpsc::channel();
        let loopback =
            Loopback::start(Duration::from_secs(10), move |r| send.send(r).unwrap()).unwrap();
        loopback.cancel();
        assert_eq!(
            receive.recv_timeout(Duration::from_secs(5)).unwrap(),
            Err("cancelled".into())
        );
        let (send, receive) = mpsc::channel();
        let _waiting =
            Loopback::start(Duration::from_millis(100), move |r| send.send(r).unwrap()).unwrap();
        assert_eq!(
            receive.recv_timeout(Duration::from_secs(5)).unwrap(),
            Err("timeout".into())
        );
    }
}
