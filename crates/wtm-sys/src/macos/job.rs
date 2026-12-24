//! Hard CPU caps and memory limits need Windows' job objects; macOS has
//! nothing like them for other programs' processes.

use crate::Result;
use crate::control::ProcessHandle;

/// Never exists here: [`Job::create`] always fails.
#[derive(Debug)]
pub struct Job(std::convert::Infallible);

impl Job {
    pub fn create() -> Result<Self> {
        Err(crate::unsupported())
    }

    pub fn limit_flags(&self) -> Result<u32> {
        match self.0 {}
    }

    pub fn assign(&self, _process: &ProcessHandle) -> Result<()> {
        match self.0 {}
    }

    pub fn set_cpu_cap(&self, _percent: Option<f32>) -> Result<()> {
        match self.0 {}
    }

    pub fn set_process_memory_limit(&self, _bytes: Option<u64>) -> Result<()> {
        match self.0 {}
    }

    pub fn set_job_memory_limit(&self, _bytes: Option<u64>) -> Result<()> {
        match self.0 {}
    }

    pub fn contains(&self, _process: &ProcessHandle) -> Result<bool> {
        match self.0 {}
    }
}
