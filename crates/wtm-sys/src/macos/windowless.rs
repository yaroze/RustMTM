//! What the standard library has only on Windows, so code shared with it
//! needs no second version.

/// Starting a program never opens a console window here, so there is
/// nothing to ask for.
pub trait CommandExt {
    fn creation_flags(&mut self, flags: u32) -> &mut Self;
}

impl CommandExt for std::process::Command {
    fn creation_flags(&mut self, _flags: u32) -> &mut Self {
        self
    }
}

/// File attributes, of which only "is a link" (a reparse point) and "is a
/// folder" are told.
pub trait MetadataExt {
    fn file_attributes(&self) -> u32;
}

impl MetadataExt for std::fs::Metadata {
    fn file_attributes(&self) -> u32 {
        const DIRECTORY: u32 = 0x10;
        const REPARSE_POINT: u32 = 0x400;
        u32::from(self.is_symlink()) * REPARSE_POINT + u32::from(self.is_dir()) * DIRECTORY
    }
}
