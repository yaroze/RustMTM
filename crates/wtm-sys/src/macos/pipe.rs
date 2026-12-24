//! The service's local socket, in the place of a named pipe. The kernel
//! vouches for who is at the other end.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use crate::{Error, Result};

/// What a client needs of a Windows pipe; here it has no meaning.
pub const CLIENT_ACCESS: u32 = 0;

/// Where the socket `name` is: an absolute path as it is, a Windows pipe
/// name (`\\\\.\\pipe\\name`, as tests use) in the user's temporary folder.
fn address(name: &str) -> PathBuf {
    if name.starts_with('/') {
        return name.into();
    }
    let short = name.rsplit('\\').next().unwrap_or(name).replace('/', "-");
    std::env::temp_dir().join(format!("{short}.sock"))
}

/// Opens the client end of the socket `name`.
pub fn open_client(name: &str) -> io::Result<File> {
    Ok(OwnedFd::from(UnixStream::connect(address(name))?).into())
}

/// Accepts connections on a local socket.
#[derive(Debug)]
pub struct PipeListener {
    listener: UnixListener,
    path: PathBuf,
}

fn failed(call: &'static str) -> impl FnOnce(io::Error) -> Error {
    move |source| Error::Os { call, source }
}

impl PipeListener {
    /// Fails when another process serves the name; a socket that a process
    /// left behind is replaced. `sddl` says who may connect: everybody when
    /// it grants interactive users access, else only the owner.
    pub fn bind(name: &str, sddl: &str) -> Result<Self> {
        let path = address(name);
        if UnixStream::connect(&path).is_ok() {
            return Err(Error::errno("bind", libc::EADDRINUSE));
        }
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(failed("bind")(e)),
            _ => {}
        }
        let listener = UnixListener::bind(&path).map_err(failed("bind"))?;
        let mode = if sddl.contains(";;;IU)") {
            0o666
        } else {
            0o600
        };
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))
            .map_err(failed("chmod"))?;
        Ok(Self { listener, path })
    }

    /// Blocks until a client connects.
    pub fn accept(&mut self) -> Result<PipeConnection> {
        let (stream, _) = self.listener.accept().map_err(failed("accept"))?;
        Ok(PipeConnection {
            file: OwnedFd::from(stream).into(),
        })
    }
}

impl Drop for PipeListener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The account at the other end, as it was when the socket was connected.
fn peer_uid(fd: RawFd) -> Result<u32> {
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: a live descriptor and room for both IDs.
    if unsafe { libc::getpeereid(fd, &mut uid, &mut gid) } == 0 {
        Ok(uid)
    } else {
        Err(Error::last("getpeereid"))
    }
}

fn peer_pid(fd: RawFd) -> Result<u32> {
    let mut pid: libc::pid_t = 0;
    let mut size = size_of::<libc::pid_t>() as libc::socklen_t;
    // SAFETY: a live descriptor and room for the size given.
    let r = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&raw mut pid).cast(),
            &mut size,
        )
    };
    if r == 0 {
        Ok(pid as u32)
    } else {
        Err(Error::last("getsockopt"))
    }
}

/// PID of the process that serves a client's socket.
pub fn server_pid(client: &File) -> Result<u32> {
    peer_pid(client.as_raw_fd())
}

/// Whether root serves a client's socket: only root can put a socket in
/// `/var/run`, and the kernel says who did.
pub fn server_is_root(client: &File) -> Result<bool> {
    Ok(peer_uid(client.as_raw_fd())? == 0)
}

/// A connected client.
pub struct PipeConnection {
    file: File,
}

impl PipeConnection {
    /// How long one read and one write may wait for the client; `None` waits
    /// for ever.
    pub fn set_timeouts(
        &self,
        read: Option<std::time::Duration>,
        write: Option<std::time::Duration>,
    ) -> Result<()> {
        for (option, wait) in [(libc::SO_RCVTIMEO, read), (libc::SO_SNDTIMEO, write)] {
            // Zero, which stands for no limit.
            let mut time = libc::timeval {
                tv_sec: 0,
                tv_usec: 0,
            };
            if let Some(wait) = wait {
                time.tv_sec = libc::time_t::try_from(wait.as_secs()).unwrap_or(libc::time_t::MAX);
                time.tv_usec = wait.subsec_micros() as libc::suseconds_t;
            }
            // SAFETY: a live descriptor, and a time with its size.
            let r = unsafe {
                libc::setsockopt(
                    self.file.as_raw_fd(),
                    libc::SOL_SOCKET,
                    option,
                    (&raw const time).cast(),
                    size_of::<libc::timeval>() as libc::socklen_t,
                )
            };
            if r != 0 {
                return Err(Error::last("setsockopt"));
            }
        }
        Ok(())
    }

    pub fn client_pid(&self) -> Result<u32> {
        peer_pid(self.file.as_raw_fd())
    }

    fn client_uid(&self) -> Result<u32> {
        peer_uid(self.file.as_raw_fd())
    }

    /// The login session of the client: its account.
    pub fn client_session_id(&self) -> Result<u32> {
        self.client_uid()
    }

    /// Runs `f` when it can do nothing the client could not do itself.
    /// macOS has no supported way to act as another account on one thread,
    /// so other clients are refused.
    pub fn as_client<T>(&self, f: impl FnOnce() -> T) -> Result<T> {
        let uid = self.client_uid()?;
        // SAFETY: always succeeds.
        if uid == 0 || uid == unsafe { libc::geteuid() } {
            Ok(f())
        } else {
            Err(Error::errno("acting as the client", libc::EPERM))
        }
    }

    /// The client's account ID, as text.
    pub fn client_user_sid(&self) -> Result<String> {
        Ok(self.client_uid()?.to_string())
    }

    /// Whether the client runs as root.
    pub fn client_is_admin(&self) -> Result<bool> {
        Ok(self.client_uid()? == 0)
    }

    /// Whether the client's account may administer this Mac (is in the
    /// admin group), though the client does not run as root.
    pub fn client_may_administer(&self) -> Result<bool> {
        Ok(crate::token::account_may_administer(self.client_uid()?))
    }
}

impl Read for PipeConnection {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read(buf)
    }
}

impl Write for PipeConnection {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Whether a file at `path` is a socket.
pub(crate) fn is_socket(path: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt;
    std::fs::metadata(path).is_ok_and(|m| m.file_type().is_socket())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_who_is_at_each_end() {
        let name = format!(r"\\.\pipe\wtm-sock-{}", std::process::id());
        let mut listener = PipeListener::bind(&name, "D:P(A;;GA;;;SY)").unwrap();
        assert!(PipeListener::bind(&name, "").is_err());
        let mode = std::fs::metadata(address(&name)).unwrap().permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
        // The second bind looked whether anyone answered.
        drop(listener.accept().unwrap());
        let mut client = open_client(&name).unwrap();
        let mut server = listener.accept().unwrap();
        assert_eq!(server_pid(&client).unwrap(), std::process::id());
        assert_eq!(server.client_pid().unwrap(), std::process::id());
        assert_eq!(server.as_client(|| 7).unwrap(), 7);
        client.write_all(b"hi").unwrap();
        let mut buf = [0; 2];
        server.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"hi");
        // A silent client is not waited for longer than told.
        let short = std::time::Duration::from_millis(20);
        server.set_timeouts(Some(short), None).unwrap();
        assert!(server.read_exact(&mut buf).is_err());
        server.set_timeouts(None, None).unwrap();
        client.write_all(b"yo").unwrap();
        server.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"yo");
        drop(listener);
        assert!(open_client(&name).is_err());
    }
}
