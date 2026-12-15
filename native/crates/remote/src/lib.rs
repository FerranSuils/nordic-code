//! Mobile access (port addition, port/notes.md "Mobile access"): a JSON-over-HTTP API that lets the Nordic Code mobile
//! app browse, read, edit and search the folders this machine shares. Every request carries the pairing token as a
//! bearer token; every path is relative to one shared folder and may not leave it. The server listens on the loopback
//! interface by default, where the owner's tunnel reaches it, and serves TLS-free HTTP: the tunnel brings HTTPS.

#![forbid(unsafe_code)]

use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use serde_json::{Value, json};

/// The API version the mobile app checks before it sends anything else.
pub const API_VERSION: u32 = 1;
/// A request body larger than this is refused unread.
pub const MAX_BODY: u64 = 8 * 1024 * 1024;
/// A file larger than this is not sent whole: the app shows it as too large.
pub const MAX_FILE: u64 = 5 * 1024 * 1024;
/// The most matches one search returns.
pub const MAX_MATCHES: usize = 500;

/// A shared folder: its display name and its canonical path.
#[derive(Clone, Debug)]
pub struct Root {
    pub name: String,
    pub path: PathBuf,
}

impl Root {
    pub fn new(path: &Path) -> std::io::Result<Root> {
        let path = fs::canonicalize(path)?;
        if !path.is_dir() {
            return Err(std::io::Error::new(ErrorKind::InvalidInput, format!("{} is not a folder", path.display())));
        }
        let name = path.file_name().map_or_else(|| path.display().to_string(), |name| name.to_string_lossy().into_owned());
        Ok(Root { name, path })
    }
}

pub struct Server {
    pub roots: Vec<Root>,
    token: String,
    /// The ripgrep the search uses; without one the search answers 501.
    pub rg: Option<PathBuf>,
}

/// One answer: the HTTP status and the JSON body.
#[derive(Debug, PartialEq)]
pub struct Response {
    pub status: u16,
    pub body: Value,
}

fn ok(body: Value) -> Response {
    Response { status: 200, body }
}

fn error(status: u16, message: impl Into<String>) -> Response {
    Response { status, body: json!({ "error": message.into() }) }
}

/// A new pairing token: 32 random bytes as hex.
pub fn new_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the system has a random source");
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The link the phone app pairs with: the server's URL and its token.
pub fn pairing_link(url: &str, token: &str) -> String {
    format!("nordiccode://pair?url={}&token={}", encode(url), encode(token))
}

/// The pairing link as a QR code drawn with half-block characters and its quiet zone: light modules are blocks and dark
/// modules blanks, to print in light text on a dark background.
pub fn pairing_qr(link: &str) -> String {
    use qrcode::render::unicode::Dense1x2;
    let code = qrcode::QrCode::with_error_correction_level(link, qrcode::EcLevel::L).expect("a pairing link fits a QR code");
    code.render::<Dense1x2>().dark_color(Dense1x2::Light).light_color(Dense1x2::Dark).quiet_zone(true).build()
}

/// Percent-encoding of a URL as a query value.
fn encode(value: &str) -> String {
    value.bytes().map(|byte| if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) { (byte as char).to_string() } else { format!("%{byte:02X}") }).collect()
}

/// Equal strings in a time that depends only on their lengths, so a wrong token leaks nothing about the right one.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

impl Server {
    pub fn new(roots: Vec<Root>, token: String, rg: Option<PathBuf>) -> Server {
        assert!(token.len() >= 32, "a pairing token has at least 32 characters");
        Server { roots, token, rg }
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    /// Answers one request. `authorization` is the request's Authorization header.
    pub fn handle(&self, method: &str, url: &str, authorization: Option<&str>, body: &[u8]) -> Response {
        let path = url.split('?').next().unwrap_or(url);
        if path == "/" && method == "GET" {
            // Unauthenticated, so the app can tell a Nordic Code server from a wrong URL before it pairs.
            return ok(json!({ "service": "nordic-code-remote", "api": API_VERSION }));
        }
        let given = authorization.and_then(|header| header.strip_prefix("Bearer ")).unwrap_or("");
        if !constant_time_eq(given.as_bytes(), self.token.as_bytes()) {
            return error(401, "invalid or missing pairing token");
        }
        let request: Value = if body.is_empty() {
            json!({})
        } else {
            match serde_json::from_slice(body) {
                Ok(value) => value,
                Err(err) => return error(400, format!("invalid JSON: {err}")),
            }
        };
        match (method, path) {
            ("GET", "/api/info") => self.info(),
            ("POST", "/api/list") => self.list(&request),
            ("POST", "/api/read") => self.read(&request),
            ("POST", "/api/write") => self.write(&request),
            ("POST", "/api/search") => self.search(&request),
            _ => error(404, format!("no such endpoint: {method} {path}")),
        }
    }

    fn info(&self) -> Response {
        let roots: Vec<Value> = self.roots.iter().enumerate().map(|(index, root)| json!({ "id": index, "name": root.name })).collect();
        ok(json!({ "service": "nordic-code-remote", "api": API_VERSION, "version": env!("CARGO_PKG_VERSION"), "roots": roots, "search": self.rg.is_some() }))
    }

    /// The shared folder `request.root` and the path `request.path` inside it, which must exist and stay inside it.
    fn resolve(&self, request: &Value, must_exist: bool) -> Result<(PathBuf, &Root), Response> {
        let root = request.get("root").and_then(Value::as_u64).and_then(|index| self.roots.get(index as usize)).ok_or_else(|| error(400, "unknown root"))?;
        let relative = request.get("path").and_then(Value::as_str).unwrap_or("");
        let full = confine(&root.path, relative).ok_or_else(|| error(403, "the path leaves the shared folder"))?;
        if must_exist {
            // A symbolic link may point outside: the canonical path must still be inside.
            let canonical = fs::canonicalize(&full).map_err(|err| io_error(&err))?;
            if !canonical.starts_with(&root.path) {
                return Err(error(403, "the path leaves the shared folder"));
            }
            return Ok((canonical, root));
        }
        // A new file: its folder must exist inside the root.
        let parent = full.parent().ok_or_else(|| error(400, "no file name"))?;
        let canonical_parent = fs::canonicalize(parent).map_err(|err| io_error(&err))?;
        if !canonical_parent.starts_with(&root.path) {
            return Err(error(403, "the path leaves the shared folder"));
        }
        Ok((canonical_parent.join(full.file_name().ok_or_else(|| error(400, "no file name"))?), root))
    }

    fn list(&self, request: &Value) -> Response {
        let (dir, _) = match self.resolve(request, true) {
            Ok(resolved) => resolved,
            Err(response) => return response,
        };
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) => return io_error(&err),
        };
        let mut items: Vec<(bool, String, Value)> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            // `metadata` follows links, so a link to a folder lists as a folder; a broken link lists as a file.
            let metadata = fs::metadata(entry.path()).ok();
            let is_dir = metadata.as_ref().is_some_and(|metadata| metadata.is_dir());
            let size = metadata.as_ref().filter(|metadata| metadata.is_file()).map(|metadata| metadata.len());
            items.push((is_dir, name.to_lowercase(), json!({ "name": name, "kind": if is_dir { "dir" } else { "file" }, "size": size })));
        }
        // Folders first, then by name, as the Explorer's default sort.
        items.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        ok(json!({ "entries": items.into_iter().map(|(_, _, value)| value).collect::<Vec<_>>() }))
    }

    fn read(&self, request: &Value) -> Response {
        let (file, _) = match self.resolve(request, true) {
            Ok(resolved) => resolved,
            Err(response) => return response,
        };
        let metadata = match fs::metadata(&file) {
            Ok(metadata) if metadata.is_file() => metadata,
            Ok(_) => return error(400, "not a file"),
            Err(err) => return io_error(&err),
        };
        if metadata.len() > MAX_FILE {
            return error(413, format!("the file has {} bytes, more than {MAX_FILE}", metadata.len()));
        }
        let bytes = match fs::read(&file) {
            Ok(bytes) => bytes,
            Err(err) => return io_error(&err),
        };
        let version = modified_ms(&metadata);
        match String::from_utf8(bytes) {
            Ok(text) => ok(json!({ "text": text, "version": version, "size": metadata.len() })),
            Err(_) => ok(json!({ "binary": true, "version": version, "size": metadata.len() })),
        }
    }

    /// Writes `request.text`. With `request.version` (the version the app read) a file changed since answers 409, so
    /// an edit on the phone never overwrites one made on the computer.
    fn write(&self, request: &Value) -> Response {
        let Some(text) = request.get("text").and_then(Value::as_str) else {
            return error(400, "no text");
        };
        let (file, _) = match self.resolve(request, false) {
            Ok(resolved) => resolved,
            Err(response) => return response,
        };
        let existing = fs::metadata(&file).ok();
        if existing.as_ref().is_some_and(|metadata| !metadata.is_file()) {
            return error(400, "not a file");
        }
        if let Some(expected) = request.get("version").and_then(Value::as_u64) {
            let current = existing.as_ref().map(modified_ms);
            if current != Some(expected) {
                return error(409, "the file changed on the computer since it was read");
            }
        }
        // Written beside the file and renamed over it: a dropped connection never leaves half a file.
        let temporary = file.with_file_name(format!(".{}.nordic-remote-{}", file.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
        if let Err(err) = fs::write(&temporary, text) {
            return io_error(&err);
        }
        if let Some(metadata) = &existing {
            let _ = fs::set_permissions(&temporary, metadata.permissions());
        }
        if let Err(err) = fs::rename(&temporary, &file) {
            let _ = fs::remove_file(&temporary);
            return io_error(&err);
        }
        match fs::metadata(&file) {
            Ok(metadata) => ok(json!({ "version": modified_ms(&metadata), "size": metadata.len() })),
            Err(err) => io_error(&err),
        }
    }

    /// A literal, smart-case text search of the shared folder with ripgrep, ignore files respected.
    fn search(&self, request: &Value) -> Response {
        let Some(rg) = &self.rg else {
            return error(501, "no ripgrep on this computer");
        };
        let query = request.get("query").and_then(Value::as_str).unwrap_or("");
        if query.is_empty() {
            return error(400, "no query");
        }
        let (dir, root) = match self.resolve(request, true) {
            Ok(resolved) => resolved,
            Err(response) => return response,
        };
        let args: Vec<String> = ["--json", "--fixed-strings", "--smart-case", "--max-columns", "300", "--max-filesize", "5M", "--", query, "."].iter().map(|arg| arg.to_string()).collect();
        let mut child = match std::process::Command::new(rg).args(&args).current_dir(&dir).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() {
            Ok(child) => child,
            Err(err) => return error(500, format!("ripgrep: {err}")),
        };
        let mut matches = Vec::new();
        let mut truncated = false;
        for line in BufReader::new(child.stdout.take().expect("stdout is piped")).lines() {
            let Ok(line) = line else { break };
            let Ok(event) = serde_json::from_str::<Value>(&line) else { continue };
            if event["type"] != "match" {
                continue;
            }
            let data = &event["data"];
            let file = data["path"]["text"].as_str().unwrap_or_default().trim_start_matches("./");
            let path = dir.join(file);
            let relative = path.strip_prefix(&root.path).map(|path| path.to_string_lossy().replace('\\', "/")).unwrap_or_default();
            let text = data["lines"]["text"].as_str().unwrap_or_default().trim_end_matches(['\n', '\r']);
            matches.push(json!({ "path": relative, "line": data["line_number"], "text": text }));
            if matches.len() >= MAX_MATCHES {
                truncated = true;
                break;
            }
        }
        // Killed once it has enough: ripgrep stops as soon as the pipe breaks, but a kill does not wait for it.
        let _ = child.kill();
        let _ = child.wait();
        ok(json!({ "matches": matches, "truncated": truncated }))
    }

    /// Serves until the process ends, `threads` requests at a time.
    pub fn serve(self, address: &str, threads: usize) -> std::io::Result<()> {
        let http = Arc::new(tiny_http::Server::http(address).map_err(|err| std::io::Error::other(err.to_string()))?);
        let server = Arc::new(self);
        let workers: Vec<_> = (0..threads.max(1))
            .map(|_| {
                let (http, server) = (http.clone(), server.clone());
                std::thread::spawn(move || {
                    for request in http.incoming_requests() {
                        server.respond(request);
                    }
                })
            })
            .collect();
        for worker in workers {
            let _ = worker.join();
        }
        Ok(())
    }

    fn respond(&self, mut request: tiny_http::Request) {
        let authorization = request.headers().iter().find(|header| header.field.equiv("Authorization")).map(|header| header.value.as_str().to_owned());
        let response = if request.body_length().is_some_and(|length| length as u64 > MAX_BODY) {
            error(413, "the request is too large")
        } else {
            let mut body = Vec::new();
            match request.as_reader().take(MAX_BODY + 1).read_to_end(&mut body) {
                Ok(_) if body.len() as u64 > MAX_BODY => error(413, "the request is too large"),
                Ok(_) => self.handle(request.method().as_str(), request.url(), authorization.as_deref(), &body),
                Err(err) => error(400, format!("reading the request: {err}")),
            }
        };
        let content_type = tiny_http::Header::from_bytes("Content-Type", "application/json; charset=utf-8").expect("a valid header");
        let reply = tiny_http::Response::from_string(response.body.to_string()).with_status_code(response.status).with_header(content_type);
        let _ = request.respond(reply);
    }
}

/// `root` joined with the relative `path`, or None when the path is absolute or climbs out with `..`.
fn confine(root: &Path, path: &str) -> Option<PathBuf> {
    let mut full = root.to_path_buf();
    for component in Path::new(path).components() {
        match component {
            Component::Normal(part) => full.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(full)
}

fn modified_ms(metadata: &fs::Metadata) -> u64 {
    metadata.modified().ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok()).map_or(0, |duration| duration.as_millis() as u64)
}

fn io_error(err: &std::io::Error) -> Response {
    match err.kind() {
        ErrorKind::NotFound => error(404, "not found"),
        ErrorKind::PermissionDenied => error(403, "permission denied"),
        _ => error(500, err.to_string()),
    }
}

#[cfg(test)]
mod tests;
