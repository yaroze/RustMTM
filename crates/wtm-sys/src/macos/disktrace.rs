//! Which process reads and writes which file. macOS tells only its own
//! tools, and those need System Integrity Protection relaxed, so there is
//! nothing to read here.

/// Disk bytes one process moved for one file.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileIo {
    pub pid: u32,
    /// `C:\...`; `None` while the file's name is not known yet.
    pub path: Option<String>,
    pub read: u64,
    pub write: u64,
}

/// Never exists here: [`DiskTracer::start`] always fails.
#[derive(Debug)]
pub struct DiskTracer(std::convert::Infallible);

impl DiskTracer {
    pub fn start(_name: &str) -> crate::Result<Self> {
        Err(crate::unsupported())
    }

    pub fn take(&self) -> Vec<FileIo> {
        match self.0 {}
    }
}
