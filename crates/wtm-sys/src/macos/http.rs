//! HTTPS / HTTP requests through the system's `curl` (its certificates and
//! proxy settings), and SHA-256, for update checks, downloads, the Telegram
//! bot and AI provider calls ([`call`]: extra headers, redirects refused so
//! credentials never follow one).
//!
//! The URL and headers may hold credentials, so they go to curl through its
//! standard input: a command line can be read by every user.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::{Error, Result};

/// What one answer may take, in bytes and in all: each receive has its own
/// timeout, so a server trickling bytes (or sending without end) would
/// otherwise hold the caller, the service among them, forever.
#[derive(Debug, Clone, Copy)]
struct Limit {
    bytes: usize,
    time: std::time::Duration,
}

/// Downloads `url` (an installer, at most 512 MiB in 15 minutes); returns
/// the HTTP status and the body.
pub fn get(url: &str, user_agent: &str) -> Result<(u16, Vec<u8>)> {
    let limit = Limit {
        bytes: 512 << 20,
        time: Duration::from_secs(15 * 60),
    };
    request("GET", url, &[], None, user_agent, true, limit)
}

/// Bounded update metadata: one MiB, with a 15-second overall deadline.
/// Installer downloads use [`get`] instead.
pub fn get_metadata(url: &str, user_agent: &str) -> Result<(u16, Vec<u8>)> {
    let limit = Limit {
        bytes: 1 << 20,
        time: Duration::from_secs(15),
    };
    request("GET", url, &[], None, user_agent, true, limit)
}

fn api_limit(timeout_ms: i32) -> Limit {
    Limit {
        bytes: 8 << 20,
        time: Duration::from_millis(timeout_ms.max(1000) as u64),
    }
}

/// Sends `body` (of `content_type`) to `url`, waiting up to `timeout_ms`
/// for the answer; returns the HTTP status and the body.
pub fn post(
    url: &str,
    content_type: &str,
    body: &[u8],
    user_agent: &str,
    timeout_ms: i32,
) -> Result<(u16, Vec<u8>)> {
    let body = Some((content_type, body));
    request(
        "POST",
        url,
        &[],
        body,
        user_agent,
        true,
        api_limit(timeout_ms),
    )
}

/// An API call that carries credentials in `headers` (name, value): a
/// redirect is returned as its 3xx status, never followed, so a key sent to
/// one host is never repeated to another. `body` is (content type, bytes).
/// Waits up to `timeout_ms` for the answer; at most 8 MiB.
pub fn call(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<(&str, &[u8])>,
    user_agent: &str,
    timeout_ms: i32,
) -> Result<(u16, Vec<u8>)> {
    request(
        method,
        url,
        headers,
        body,
        user_agent,
        false,
        api_limit(timeout_ms),
    )
}

fn failed(why: impl Into<String>) -> Error {
    Error::Os {
        call: "HTTP request",
        source: std::io::Error::other(why.into()),
    }
}

/// A header line break would let a value start a header of its own.
fn header_ok(name: &str, value: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_graphic() && b != b':')
        && !value.contains(['\r', '\n'])
}

/// A value in curl's configuration syntax.
fn quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn configuration(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    content_type: Option<&str>,
    user_agent: &str,
) -> Result<String> {
    let web = url.starts_with("https://") || url.starts_with("http://");
    if !web || url.chars().any(|c| c.is_control() || c == ' ') {
        return Err(failed("only http and https addresses can be opened"));
    }
    if !method.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(failed("invalid method"));
    }
    let mut out = format!("url = {}\nrequest = {method}\n", quoted(url));
    let content = content_type.map(|c| ("Content-Type", c));
    for (name, value) in [("User-Agent", user_agent)]
        .into_iter()
        .chain(content)
        .chain(headers.iter().copied())
    {
        if !header_ok(name, value) {
            return Err(failed("invalid header"));
        }
        out.push_str(&format!(
            "header = {}\n",
            quoted(&format!("{name}: {value}"))
        ));
    }
    Ok(out)
}

/// A file only this user can read, gone when dropped.
struct Body(std::path::PathBuf);

impl Body {
    fn new(bytes: &[u8]) -> Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        use std::sync::atomic::{AtomicU32, Ordering};
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("rustmtm-{}-{n}.body", std::process::id());
        let path = std::env::temp_dir().join(name);
        let io = |source| Error::Os {
            call: "HTTP request body",
            source,
        };
        let _ = std::fs::remove_file(&path);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(io)?;
        let body = Self(path);
        file.write_all(bytes).map_err(io)?;
        Ok(body)
    }
}

impl Drop for Body {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn request(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<(&str, &[u8])>,
    user_agent: &str,
    follow: bool,
    limit: Limit,
) -> Result<(u16, Vec<u8>)> {
    let mut config = configuration(method, url, headers, body.map(|b| b.0), user_agent)?;
    let file = body.map(|b| Body::new(b.1)).transpose()?;
    if let Some(file) = &file {
        let from = format!("@{}", file.0.display());
        config.push_str(&format!("data-binary = {}\n", quoted(&from)));
    }
    let seconds = limit.time.as_secs().max(1).to_string();
    let mut command = Command::new("/usr/bin/curl");
    // -q first: no .curlrc. The status goes after the body.
    command.args(["-q", "--silent", "--show-error", "--config", "-"]);
    command.args(["--proto", "=http,https", "--proto-redir", "=https"]);
    command.args(["--connect-timeout", "10", "--max-time", &seconds]);
    command.args(["--write-out", "%{http_code}"]);
    if follow {
        command.args(["--location", "--max-redirs", "10"]);
    }
    let io = |source| Error::Os {
        call: "curl",
        source,
    };
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(io)?;
    let deadline = Instant::now() + limit.time + Duration::from_secs(5);
    let mut answer = Vec::new();
    let sent = child
        .stdin
        .take()
        .expect("piped")
        .write_all(config.as_bytes());
    let read = child
        .stdout
        .take()
        .expect("piped")
        .take(limit.bytes as u64 + 4)
        .read_to_end(&mut answer);
    // curl keeps its own time limit; too long an answer stops it early.
    if sent.is_err() || read.is_err() || answer.len() > limit.bytes + 3 {
        let _ = child.kill();
    }
    let mut error = String::new();
    if let Some(e) = child.stderr.take() {
        let _ = e.take(4096).read_to_string(&mut error);
    }
    let status = loop {
        if let Some(status) = child.try_wait().map_err(io)? {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    sent.map_err(io)?;
    read.map_err(io)?;
    if answer.len() > limit.bytes + 3 {
        return Err(failed("the answer is too long"));
    }
    if !status.success() {
        return Err(failed(error.trim()));
    }
    let at = answer.len().saturating_sub(3);
    let code = String::from_utf8_lossy(&answer[at..])
        .parse()
        .map_err(|_| failed("curl gave no status"))?;
    answer.truncate(at);
    Ok((code, answer))
}

/// SHA-256 of `data`.
pub fn sha256(data: &[u8]) -> Result<[u8; 32]> {
    unsafe extern "C" {
        fn CC_SHA256(data: *const u8, len: u32, out: *mut u8) -> *mut u8;
    }
    let len = u32::try_from(data.len()).map_err(|_| failed("too long to hash"))?;
    let mut out = [0; 32];
    // SAFETY: `len` bytes to read and room for the result.
    unsafe { CC_SHA256(data.as_ptr(), len, out.as_mut_ptr()) };
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// Answers one request with `reply` and returns what was asked.
    fn server(reply: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/x", listener.local_addr().unwrap());
        let thread = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_millis(300)))
                .unwrap();
            let mut asked = Vec::new();
            let mut buf = [0; 4096];
            while let Ok(n) = s.read(&mut buf) {
                asked.extend(&buf[..n]);
                if n == 0 {
                    break;
                }
            }
            s.write_all(reply.as_bytes()).unwrap();
            String::from_utf8(asked).unwrap()
        });
        (url, thread)
    }

    #[test]
    fn sends_headers_and_body_and_reads_the_status() {
        let (url, asked) =
            server("HTTP/1.1 404 No\r\nContent-Length: 4\r\nConnection: close\r\n\r\nnope");
        let body = Some(("application/json", &b"{\"a\":1}"[..]));
        let headers = [("X-Key", "se\"cr\\et")];
        let (code, answer) = call("POST", &url, &headers, body, "test/1", 5000).unwrap();
        assert_eq!((code, &answer[..]), (404, &b"nope"[..]));
        let asked = asked.join().unwrap();
        assert!(asked.starts_with("POST /x "), "{asked}");
        assert!(asked.contains("X-Key: se\"cr\\et\r\n"), "{asked}");
        assert!(asked.contains("User-Agent: test/1\r\n"), "{asked}");
        assert!(
            asked.contains("Content-Type: application/json\r\n"),
            "{asked}"
        );
        assert!(asked.ends_with("{\"a\":1}"), "{asked}");
    }

    #[test]
    fn calls_with_credentials_do_not_follow_redirects() {
        let (url, asked) =
            server("HTTP/1.1 302 Go\r\nLocation: http://127.0.0.1:1/\r\nContent-Length: 0\r\n\r\n");
        assert_eq!(call("GET", &url, &[], None, "t", 5000).unwrap().0, 302);
        asked.join().unwrap();
    }

    #[test]
    fn refuses_other_addresses_and_header_breaks() {
        assert!(get("file:///etc/passwd", "t").is_err());
        let break_in = [("X", "a\r\nY: b")];
        assert!(call("GET", "http://127.0.0.1:1", &break_in, None, "t", 1000).is_err());
    }

    #[test]
    fn hashes() {
        let h = sha256(b"abc").unwrap();
        assert_eq!(h[..4], [0xba, 0x78, 0x16, 0xbf]);
    }
}
