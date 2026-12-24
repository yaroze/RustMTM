//! Property lists: what apps and launchd services say about themselves.

use std::io::Read;
use std::path::Path;

use crate::ffi::{self, Cf};

/// A value in a property list.
#[derive(Debug)]
pub struct Plist(Cf);

/// Real ones take a few kilobytes.
const MOST_BYTES: u64 = 4 << 20;

impl Plist {
    pub fn read(path: &Path) -> Option<Self> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .ok()?
            .take(MOST_BYTES)
            .read_to_end(&mut bytes)
            .ok()?;
        Self::parse(&bytes)
    }

    pub fn parse(bytes: &[u8]) -> Option<Self> {
        ffi::property_list(bytes).map(Self)
    }

    /// The value of `key`, in a dictionary.
    pub fn get(&self, key: &str) -> Option<Self> {
        self.0.get(key).map(Self)
    }

    pub fn text(&self) -> Option<String> {
        self.0.text()
    }

    pub fn bool(&self) -> Option<bool> {
        self.0.bool()
    }

    pub fn int(&self) -> Option<i64> {
        self.0.int()
    }

    /// The values of an array.
    pub fn items(&self) -> Vec<Self> {
        self.0.items().into_iter().map(Self).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_xml() {
        let p = Plist::parse(
            b"<plist><dict><key>A</key><true/><key>B</key><array><string>x</string></array>\
              <key>N</key><integer>5</integer></dict></plist>",
        )
        .unwrap();
        assert_eq!(p.get("A").unwrap().bool(), Some(true));
        assert_eq!(p.get("B").unwrap().items()[0].text().unwrap(), "x");
        assert_eq!(p.get("N").unwrap().int(), Some(5));
        assert!(p.get("C").is_none());
        assert!(Plist::parse(b"<plist><dict>").is_none());
    }
}
