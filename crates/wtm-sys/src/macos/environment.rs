//! A process's environment variables, as it received them at start.
//!
//! Environment variables often hold secrets (tokens, keys, passwords), so
//! they are read only with the rights of whoever asks: never through a
//! privileged helper such as the service, which would show one user
//! another's. macOS keeps them from everybody for protected programs.

use crate::Result;
use crate::control::ProcessHandle;

impl ProcessHandle {
    /// The process's environment variables as `(name, value)` pairs, in the
    /// block's order.
    pub fn environment(&self) -> Result<Vec<(String, String)>> {
        Ok(self.environment_block()?.iter().map(|e| pair(e)).collect())
    }
}

fn pair(entry: &str) -> (String, String) {
    let (name, value) = entry.split_once('=').unwrap_or((entry, ""));
    (name.to_owned(), value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::Access;

    #[test]
    fn reads_its_own() {
        assert_eq!(pair("A=b=c"), ("A".to_owned(), "b=c".to_owned()));
        let own = ProcessHandle::open(std::process::id(), Access::READ_PARAMETERS).unwrap();
        assert!(own.environment().unwrap().iter().any(|(n, _)| n == "PATH"));
    }
}
