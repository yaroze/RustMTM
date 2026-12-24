//! Bounded, read-only HTTP requests over a local socket.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

/// Only local sockets and GET requests are accepted. Reads at most `limit`
/// bytes (including headers), under one wall-clock deadline for the entire
/// exchange.
pub fn get(socket: &str, path: &str, timeout: Duration, limit: usize) -> io::Result<Vec<u8>> {
    let invalid = |why| io::Error::new(io::ErrorKind::InvalidInput, why);
    if !socket.starts_with('/') || !crate::pipe::is_socket(Path::new(socket)) {
        return Err(invalid("not a local socket"));
    }
    if !path.starts_with('/') || path.bytes().any(|b| !b.is_ascii_graphic()) {
        return Err(invalid("invalid request path"));
    }
    let deadline = Instant::now() + timeout;
    let left = || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))
    };
    // macOS refuses to change a socket whose other end has closed; it no
    // longer blocks then either.
    let closed = |r: io::Result<()>| match r {
        Err(e) if e.kind() == io::ErrorKind::InvalidInput => Ok(()),
        r => r,
    };
    let mut stream = UnixStream::connect(socket)?;
    closed(stream.set_write_timeout(Some(left()?)))?;
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )?;
    let mut out = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        closed(stream.set_read_timeout(Some(left()?)))?;
        let n = match stream.read(&mut buf) {
            Ok(0) => return Ok(out),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                return Err(io::ErrorKind::TimedOut.into());
            }
            Err(e) => return Err(e),
        };
        if out.len() + n > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the answer is too long",
            ));
        }
        out.extend_from_slice(&buf[..n]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn is_bounded_in_size_and_time() {
        let path = std::env::temp_dir().join(format!("wtm-http-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            for reply in ["0123456789", "0123456789"] {
                let (mut s, _) = listener.accept().unwrap();
                // Closing before the request arrived would break its write.
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0u8];
                    s.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                let _ = s.write_all(reply.as_bytes());
            }
            // The third is never answered.
            let held = listener.accept();
            std::thread::sleep(Duration::from_secs(2));
            drop(held);
        });
        let socket = path.to_str().unwrap();
        let second = Duration::from_secs(1);
        assert_eq!(get(socket, "/x", second, 10).unwrap(), b"0123456789");
        assert!(get(socket, "/x", second, 9).is_err());
        let late = get(socket, "/x", Duration::from_millis(100), 9).unwrap_err();
        assert_eq!(late.kind(), io::ErrorKind::TimedOut);
        assert!(get("/etc/hosts", "/x", second, 9).is_err());
        assert!(get(socket, "/x y", second, 9).is_err());
        std::fs::remove_file(path).unwrap();
    }
}
