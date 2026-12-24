use std::io;

/// `STATUS_ACCESS_DENIED` and `STATUS_INVALID_PARAMETER`: errors relayed as
/// NTSTATUS values keep their meaning here.
const STATUS_ACCESS_DENIED: u32 = 0xC000_0022;
const STATUS_INVALID_PARAMETER: u32 = 0xC000_000D;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{call} failed with status {status:#010x}")]
    Nt { call: &'static str, status: u32 },

    #[error("{call}: {source}")]
    Os {
        call: &'static str,
        source: io::Error,
    },

    #[error("not available on macOS")]
    Unsupported,

    #[error("cancelled")]
    Cancelled,

    #[error("process {pid} exited and its PID now belongs to another process")]
    Reused { pid: u32 },
}

impl Error {
    /// The calling thread's last system error.
    pub(crate) fn last(call: &'static str) -> Self {
        Self::Os {
            call,
            source: io::Error::last_os_error(),
        }
    }

    pub(crate) fn errno(call: &'static str, code: i32) -> Self {
        Self::Os {
            call,
            source: io::Error::from_raw_os_error(code),
        }
    }

    pub fn is_access_denied(&self) -> bool {
        match self {
            Self::Nt { status, .. } => *status == STATUS_ACCESS_DENIED,
            Self::Os { source, .. } => source.kind() == io::ErrorKind::PermissionDenied,
            _ => false,
        }
    }

    /// The user declined the administrator prompt.
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }

    /// The process does not exist.
    pub fn is_invalid_parameter(&self) -> bool {
        match self {
            Self::Nt { status, .. } => *status == STATUS_INVALID_PARAMETER,
            Self::Os { source, .. } => source.raw_os_error() == Some(libc::ESRCH),
            _ => false,
        }
    }
}

/// So functions that answer with text can end in [`crate::unsupported`].
impl From<Error> for String {
    fn from(e: Error) -> Self {
        e.to_string()
    }
}

impl From<Error> for io::Error {
    fn from(e: Error) -> Self {
        match e {
            Error::Os { source, .. } => source,
            Error::Unsupported => io::Error::new(io::ErrorKind::Unsupported, e.to_string()),
            e => io::Error::other(e.to_string()),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;
