//! The part of the `winreg` API RustMTM uses, for systems without a
//! registry: reading finds nothing and writing is refused. It lets features
//! that are only about Windows compile elsewhere unchanged, where they find
//! nothing to show and nothing to change.

#![forbid(unsafe_code)]

use std::io::{Error, ErrorKind, Result};

pub type HKEY = isize;

pub mod enums {
    pub use super::RegType::{self, *};
    pub const HKEY_CURRENT_USER: super::HKEY = 1;
    pub const HKEY_LOCAL_MACHINE: super::HKEY = 2;
    pub const HKEY_USERS: super::HKEY = 3;
    pub const HKEY_CLASSES_ROOT: super::HKEY = 4;
    pub const KEY_READ: u32 = 0;
    pub const KEY_WRITE: u32 = 0;
    pub const KEY_SET_VALUE: u32 = 0;
    pub const KEY_ALL_ACCESS: u32 = 0;
    pub const KEY_WOW64_32KEY: u32 = 0;
    pub const KEY_WOW64_64KEY: u32 = 0;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(non_camel_case_types)]
pub enum RegType {
    REG_NONE,
    REG_SZ,
    REG_EXPAND_SZ,
    REG_BINARY,
    REG_DWORD,
    REG_MULTI_SZ,
    REG_QWORD,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegValue<'a> {
    pub bytes: std::borrow::Cow<'a, [u8]>,
    pub vtype: RegType,
}

impl std::fmt::Display for RegValue<'_> {
    fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        Ok(())
    }
}

/// What a value can be read as.
pub trait FromRegValue: Sized {}
impl FromRegValue for String {}
impl FromRegValue for u32 {}
impl FromRegValue for u64 {}
impl FromRegValue for Vec<String> {}
impl FromRegValue for std::ffi::OsString {}

/// What a value can be written from.
pub trait ToRegValue {}
impl ToRegValue for String {}
impl ToRegValue for &str {}
impl ToRegValue for u32 {}
impl ToRegValue for u64 {}
impl ToRegValue for Vec<String> {}
impl ToRegValue for std::ffi::OsString {}
impl ToRegValue for &std::ffi::OsStr {}

/// A predefined key: no other can be opened.
#[derive(Debug)]
pub struct RegKey(HKEY);

impl Drop for RegKey {
    /// Like `winreg`'s, so callers may drop a key early.
    fn drop(&mut self) {}
}

fn missing<T>() -> Result<T> {
    Err(ErrorKind::NotFound.into())
}

fn refused<T>() -> Result<T> {
    Err(Error::new(
        ErrorKind::Unsupported,
        "this system has no registry",
    ))
}

impl RegKey {
    pub const fn predef(key: HKEY) -> Self {
        Self(key)
    }

    pub fn raw_handle(&self) -> HKEY {
        self.0
    }

    pub fn open_subkey(&self, _: impl AsRef<std::ffi::OsStr>) -> Result<Self> {
        missing()
    }

    pub fn open_subkey_with_flags(&self, _: impl AsRef<std::ffi::OsStr>, _: u32) -> Result<Self> {
        missing()
    }

    pub fn create_subkey(&self, _: impl AsRef<std::ffi::OsStr>) -> Result<(Self, ())> {
        refused()
    }

    pub fn create_subkey_with_flags(
        &self,
        _: impl AsRef<std::ffi::OsStr>,
        _: u32,
    ) -> Result<(Self, ())> {
        refused()
    }

    pub fn get_value<T: FromRegValue, N: AsRef<std::ffi::OsStr>>(&self, _: N) -> Result<T> {
        missing()
    }

    pub fn get_raw_value(&self, _: impl AsRef<std::ffi::OsStr>) -> Result<RegValue<'static>> {
        missing()
    }

    pub fn set_value<T: ToRegValue, N: AsRef<std::ffi::OsStr>>(&self, _: N, _: &T) -> Result<()> {
        refused()
    }

    pub fn set_raw_value(&self, _: impl AsRef<std::ffi::OsStr>, _: &RegValue<'_>) -> Result<()> {
        refused()
    }

    pub fn delete_value(&self, _: impl AsRef<std::ffi::OsStr>) -> Result<()> {
        missing()
    }

    pub fn delete_subkey(&self, _: impl AsRef<std::ffi::OsStr>) -> Result<()> {
        missing()
    }

    pub fn delete_subkey_all(&self, _: impl AsRef<std::ffi::OsStr>) -> Result<()> {
        missing()
    }

    pub fn enum_keys(&self) -> std::iter::Empty<Result<String>> {
        std::iter::empty()
    }

    pub fn enum_values(&self) -> std::iter::Empty<Result<(String, RegValue<'static>)>> {
        std::iter::empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_nothing_and_takes_nothing() {
        let key = RegKey::predef(enums::HKEY_CURRENT_USER);
        assert_eq!(
            key.open_subkey("x").unwrap_err().kind(),
            ErrorKind::NotFound
        );
        assert!(key.create_subkey("x").is_err());
        assert_eq!(key.enum_keys().count(), 0);
    }
}
