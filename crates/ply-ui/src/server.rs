//! The read-only HTTP server behind `ply ui`.
//!
//! It binds `127.0.0.1` only and answers `GET` and `HEAD` for a fixed set of
//! paths. It refuses a request whose `Host` header names another host, which
//! stops a DNS rebinding page from reading docs through the reader's browser.
//! It sends no CORS headers, and every response carries the Content Security
//! Policy. Nothing it serves can write to the repository.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};

use crate::fingerprint::fingerprint;
use crate::site::{self, Asset, CSP_HEADER};
use crate::snapshot::snapshot_for_repo;

/// The port `ply ui` binds when no `--port` flag is given.
pub const DEFAULT_PORT: u16 = 4173;

/// The longest request head the server reads. Every path it serves is short.
const MAX_HEAD: usize = 16 * 1024;

pub struct UiServer {
    listener: TcpListener,
    port: u16,
    shared: Arc<Shared>,
}

struct Shared {
    root: PathBuf,
    /// The last snapshot payload, keyed by the fingerprint it was built at.
    cache: Mutex<Option<(String, Arc<String>)>>,
}

impl UiServer {
    /// Binds `127.0.0.1:port` and builds the first snapshot, so that a broken
    /// `ply.toml` fails here instead of in the browser. Port 0 lets the system
    /// pick a free port.
    ///
    /// # Errors
    ///
    /// Returns an error if the port is taken or the snapshot cannot be built.
    pub fn bind(root: &Path, port: u16) -> Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).with_context(|| {
            format!(
                "could not listen on 127.0.0.1:{port}; pass --port <PORT>, or --port 0 to let the system pick one"
            )
        })?;
        let port = listener.local_addr()?.port();
        let shared = Arc::new(Shared {
            root: root.to_path_buf(),
            cache: Mutex::new(None),
        });
        shared.payload()?;
        Ok(UiServer {
            listener,
            port,
            shared,
        })
    }

    /// The address the server listens on.
    ///
    /// # Errors
    ///
    /// Returns an error if the socket cannot report its address.
    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.listener.local_addr()?)
    }

    /// The URL to open in a browser.
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/", self.port)
    }

    /// Answers requests until the process ends. Each connection gets one
    /// response on its own thread.
    pub fn run(self) {
        for stream in self.listener.incoming() {
            let Ok(stream) = stream else {
                continue;
            };
            let shared = Arc::clone(&self.shared);
            let port = self.port;
            std::thread::spawn(move || {
                let _ = handle(stream, &shared, port);
            });
        }
    }
}

impl Shared {
    /// The live `snapshot.js` payload. It is rebuilt only when the fingerprint
    /// has changed since the last build.
    fn payload(&self) -> Result<Arc<String>> {
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| anyhow::anyhow!("a snapshot build panicked"))?;
        let current = fingerprint(&self.root);
        if let Some((fp, payload)) = cache.as_ref() {
            if *fp == current {
                return Ok(Arc::clone(payload));
            }
        }
        let snapshot = snapshot_for_repo(&self.root)?;
        let payload = Arc::new(site::payload_json(&snapshot, Some(&current))?);
        *cache = Some((current, Arc::clone(&payload)));
        Ok(payload)
    }
}

struct Request {
    method: String,
    path: String,
    host: Option<String>,
}

struct Response {
    status: u16,
    reason: &'static str,
    content_type: &'static str,
    body: Vec<u8>,
    allow: bool,
}

impl Response {
    fn ok(content_type: &'static str, body: impl Into<Vec<u8>>) -> Self {
        Response {
            status: 200,
            reason: "OK",
            content_type,
            body: body.into(),
            allow: false,
        }
    }

    fn error(status: u16, reason: &'static str, text: impl Into<String>) -> Self {
        Response {
            status,
            reason,
            content_type: "text/plain; charset=utf-8",
            body: format!("{}\n", text.into()).into_bytes(),
            allow: false,
        }
    }
}

fn handle(mut stream: TcpStream, shared: &Shared, port: u16) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    let (response, head_only) = match read_request(&mut stream) {
        Some(request) => (route(&request, shared, port), request.method == "HEAD"),
        None => (
            Response::error(400, "Bad Request", "malformed request"),
            false,
        ),
    };
    write_response(&mut stream, &response, head_only)
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        if buf.len() > MAX_HEAD {
            return None;
        }
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    parse_head(&String::from_utf8_lossy(&buf))
}

fn parse_head(head: &str) -> Option<Request> {
    let mut lines = head.split("\r\n");
    let mut parts = lines.next()?.split(' ');
    let method = parts.next()?.to_string();
    let target = parts.next()?;
    parts.next().filter(|v| v.starts_with("HTTP/"))?;
    let path = target.split(['?', '#']).next().unwrap_or("").to_string();
    let mut host = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("host") {
                host = Some(value.trim().to_string());
            }
        }
    }
    Some(Request { method, path, host })
}

/// The `Host` values a browser sends for this server. Anything else is a
/// page on another origin that resolved its name to 127.0.0.1.
fn host_allowed(host: Option<&str>, port: u16) -> bool {
    let Some(host) = host else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    ["127.0.0.1", "localhost", "[::1]"]
        .iter()
        .any(|name| host == format!("{name}:{port}"))
}

fn route(request: &Request, shared: &Shared, port: u16) -> Response {
    if !host_allowed(request.host.as_deref(), port) {
        return Response::error(
            403,
            "Forbidden",
            format!("ply ui answers only requests for 127.0.0.1:{port}, localhost:{port}, or [::1]:{port}"),
        );
    }
    if request.method != "GET" && request.method != "HEAD" {
        let mut response = Response::error(
            405,
            "Method Not Allowed",
            "ply ui is read-only: it answers GET and HEAD only",
        );
        response.allow = true;
        return response;
    }
    match request.path.as_str() {
        "/" | "/index.html" => asset(Asset::Index),
        "/app.js" => asset(Asset::Script),
        "/app.css" => asset(Asset::Style),
        "/snapshot.js" => match shared.payload() {
            Ok(payload) => Response::ok(
                "text/javascript; charset=utf-8",
                site::payload_script(&payload),
            ),
            Err(err) => snapshot_error(&err),
        },
        "/snapshot.json" => match shared.payload() {
            Ok(payload) => Response::ok("application/json", payload.as_bytes().to_vec()),
            Err(err) => snapshot_error(&err),
        },
        "/fingerprint" => Response::ok("text/plain; charset=utf-8", fingerprint(&shared.root)),
        _ => Response::error(404, "Not Found", "not found"),
    }
}

fn asset(asset: Asset) -> Response {
    Response::ok(asset.content_type(), asset.bytes())
}

fn snapshot_error(err: &anyhow::Error) -> Response {
    Response::error(
        500,
        "Internal Server Error",
        format!("could not build the snapshot: {err:#}"),
    )
}

fn write_response(
    stream: &mut TcpStream,
    response: &Response,
    head_only: bool,
) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nContent-Security-Policy: {CSP_HEADER}\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nCross-Origin-Resource-Policy: same-origin\r\nCache-Control: no-store\r\nConnection: close\r\n",
        response.status,
        response.reason,
        response.content_type,
        response.body.len(),
    );
    if response.allow {
        head.push_str("Allow: GET, HEAD\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    if !head_only {
        stream.write_all(&response.body)?;
    }
    stream.flush()
}
