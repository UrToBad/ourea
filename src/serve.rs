//! A small web server for the maps of a folder (`--serve`): it only reads files.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{Context, Result};

const MAX_CONNECTIONS: usize = 512;
const MAX_HEAD: u64 = 16 * 1024;
/// How long a connection stays open with nothing asked.
const PATIENCE: Duration = Duration::from_secs(15);

/// `8080` is only for this computer; `0.0.0.0:8080` is for the others too.
pub fn parse_address(text: &str) -> Result<SocketAddr, String> {
    let address = text.parse::<u16>().map_or_else(|_| text.parse().ok(), |port| Some(SocketAddr::from(([127, 0, 0, 1], port))));
    address.ok_or_else(|| "expected a port, or an address and a port (for example 8080 or 0.0.0.0:8080)".to_owned())
}

/// Serves the files of `root` in the background. Returns the address, whose port is chosen when
/// 0 is asked.
pub fn start(address: SocketAddr, root: &Path) -> Result<SocketAddr> {
    let listener = TcpListener::bind(address).with_context(|| format!("serving the map at {address}"))?;
    let address = listener.local_addr()?;
    let root: Arc<Path> = root.into();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            // Each connection holds the folder's name once.
            if Arc::strong_count(&root) > MAX_CONNECTIONS {
                continue;
            }
            let root = Arc::clone(&root);
            // When no thread can start, the visitor is turned away.
            let _ = std::thread::Builder::new().stack_size(256 * 1024).spawn(move || answer_all(stream, &root));
        }
    });
    Ok(address)
}

/// Stops at the first mistake: the visitor has left, or does not speak HTTP.
fn answer_all(stream: TcpStream, root: &Path) -> Option<()> {
    stream.set_read_timeout(Some(PATIENCE)).ok()?;
    stream.set_write_timeout(Some(PATIENCE)).ok()?;
    stream.set_nodelay(true).ok()?;
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut stream = stream;
    loop {
        let request = Request::read(&mut reader)?;
        let answer = answer(&request, root);
        stream.write_all(answer.head(request.stays).as_bytes()).ok()?;
        if request.method != "HEAD" {
            stream.write_all(&answer.body).ok()?;
        }
        if !request.stays {
            return None;
        }
    }
}

struct Request {
    method: String,
    /// The path and what follows `?`, as sent.
    path: String,
    query: String,
    known_tag: Option<String>,
    /// Whether others may follow on the same connection.
    stays: bool,
}

impl Request {
    fn read(reader: &mut impl BufRead) -> Option<Request> {
        let mut head = reader.take(MAX_HEAD);
        let mut next_line = || {
            let mut line = Vec::new();
            head.read_until(b'\n', &mut line).ok()?;
            let line = line.strip_suffix(b"\n")?;
            String::from_utf8(line.strip_suffix(b"\r").unwrap_or(line).to_vec()).ok()
        };
        let first = next_line()?;
        let mut words = first.split(' ');
        let (method, target, version) = (words.next()?, words.next()?, words.next()?);
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let mut request = Request {
            method: method.to_owned(),
            path: path.to_owned(),
            query: query.to_owned(),
            known_tag: None,
            stays: version == "HTTP/1.1",
        };
        loop {
            let line = next_line()?;
            if line.is_empty() {
                return Some(request);
            }
            let (name, value) = line.split_once(':')?;
            match name.to_ascii_lowercase().as_str() {
                "if-none-match" => request.known_tag = Some(value.trim().to_owned()),
                "connection" if value.trim().eq_ignore_ascii_case("close") => request.stays = false,
                // What is sent along is not read: nothing can follow it.
                "content-length" if value.trim() != "0" => request.stays = false,
                "transfer-encoding" => request.stays = false,
                _ => {}
            }
        }
    }
}

struct Answer {
    status: &'static str,
    headers: String,
    body: Vec<u8>,
}

impl Answer {
    fn text(status: &'static str) -> Answer {
        Answer { status, headers: "Content-Type: text/plain\r\n".into(), body: format!("{status}\n").into_bytes() }
    }

    fn head(&self, stays: bool) -> String {
        let connection = if stays { "keep-alive" } else { "close" };
        format!(
            "HTTP/1.1 {}\r\n{}Content-Length: {}\r\nX-Content-Type-Options: nosniff\r\nConnection: {connection}\r\n\r\n",
            self.status,
            self.headers,
            self.body.len()
        )
    }
}

fn answer(request: &Request, root: &Path) -> Answer {
    if !matches!(request.method.as_str(), "GET" | "HEAD") {
        return Answer::text("405 Method Not Allowed");
    }
    let Some(mut path) = file_of(root, &request.path) else { return Answer::text("404 Not Found") };
    if path.is_dir() {
        if !request.path.ends_with('/') {
            // Relative, for a server that shows this one under another path.
            let last = request.path.rsplit('/').next().unwrap_or_default();
            let headers = format!("Location: {last}/\r\n");
            return Answer { status: "301 Moved Permanently", headers, body: Vec::new() };
        }
        path.push("index.html");
    }
    let Some((about, body)) = fs::metadata(&path).ok().filter(fs::Metadata::is_file).zip(fs::read(&path).ok()) else {
        return Answer::text("404 Not Found");
    };
    let modified = about.modified().ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok()).unwrap_or_default();
    let tag = format!("\"{:x}-{:x}\"", modified.as_nanos(), body.len());
    // Pages ask for tiles with their version: the same address never shows another image.
    let lasts = !request.query.is_empty() && request.path.contains("/tiles/");
    let keep = if lasts { "public, max-age=31536000, immutable" } else { "no-cache" };
    let headers = format!("Content-Type: {}\r\nETag: {tag}\r\nCache-Control: {keep}\r\n", type_of(&path));
    if request.known_tag.as_ref() == Some(&tag) {
        return Answer { status: "304 Not Modified", headers, body: Vec::new() };
    }
    Answer { status: "200 OK", headers, body }
}

fn type_of(path: &Path) -> &'static str {
    match path.extension().and_then(|extension| extension.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("json") => "application/json",
        Some("png") => "image/png",
        Some("jpg") => "image/jpeg",
        _ => "application/octet-stream",
    }
}

/// `None` for what is outside `root`, hidden, or only of use to ourea (`state`).
fn file_of(root: &Path, path: &str) -> Option<PathBuf> {
    let path = unescaped(path.strip_prefix('/')?)?;
    let mut file = root.to_owned();
    let path = path.strip_suffix('/').unwrap_or(&path);
    if path.is_empty() {
        return Some(file);
    }
    for part in path.split('/') {
        // Windows forgets the dots and spaces at the end of names.
        let is_hidden = part.starts_with('.') || part.trim_end_matches(['.', ' ']).eq_ignore_ascii_case("state");
        if part.is_empty() || is_hidden || part.contains(['\\', ':', '~']) || part.contains(char::is_control) {
            return None;
        }
        file.push(part);
    }
    Some(file)
}

/// Reads `%20` and the like.
fn unescaped(text: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        rest = after;
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let digits = std::str::from_utf8(rest.get(..2)?).ok().filter(|digits| !digits.starts_with('+'))?;
        bytes.push(u8::from_str_radix(digits, 16).ok()?);
        rest = &rest[2..];
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_maps_are_served() {
        let root = Path::new("maps");
        assert_eq!(file_of(root, "/"), Some("maps".into()));
        assert_eq!(file_of(root, "/a%20b/index.html"), Some(root.join("a b").join("index.html")));
        let refused = ["", "maps", "/../secret", "/%2e%2e/secret", "/a/..%2f..%2fsecret", "/..%5csecret", "//host/", "/c:/secret"];
        for path in refused.into_iter().chain(["/state/x.scan", "/a/STATE./x.scan", "/.git", "/a%00", "/%+1", "/%e9"]) {
            assert_eq!(file_of(root, path), None, "{path}");
        }
    }

    #[test]
    fn addresses_are_read() {
        assert_eq!(parse_address("8080").unwrap().to_string(), "127.0.0.1:8080");
        assert_eq!(parse_address("0.0.0.0:80").unwrap().to_string(), "0.0.0.0:80");
        assert!(parse_address("example").is_err());
    }

    #[test]
    fn files_are_sent_over_one_connection() {
        let root = std::env::temp_dir().join(format!("ourea-serve-{}", std::process::id()));
        fs::create_dir_all(root.join("map/tiles")).unwrap();
        fs::write(root.join("map/index.html"), "<p>").unwrap();
        fs::write(root.join("map/tiles/1.png"), "image").unwrap();
        let address = start(SocketAddr::from(([127, 0, 0, 1], 0)), &root).unwrap();
        let mut stream = TcpStream::connect(address).unwrap();
        stream.write_all(b"GET /map HTTP/1.1\r\n\r\nGET /map/ HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        stream.write_all(b"HEAD /map/tiles/1.png?5 HTTP/1.1\r\n\r\nPOST /map/ HTTP/1.1\r\nContent-Length: 3\r\n\r\n").unwrap();
        let mut answers = String::new();
        stream.read_to_string(&mut answers).unwrap();
        fs::remove_dir_all(&root).unwrap();
        let statuses: Vec<&str> = answers.split("HTTP/1.1 ").skip(1).map(|answer| &answer[..3]).collect();
        assert_eq!(statuses, ["301", "200", "200", "405"]);
        assert!(answers.contains("Location: map/\r\n") && answers.contains("\r\n\r\n<p>") && answers.contains("immutable"));
        assert!(!answers.contains("image\n") && answers.matches("Content-Length: 5\r\n").count() == 1);
    }
}
