//! One optional user-selected global shortcut. macOS would need the Input
//! Monitoring permission for it, so it is not offered.

pub struct Hotkey {}

impl Hotkey {
    pub fn new(
        _function_key: u8,
        _pressed: impl FnMut() + Send + 'static,
    ) -> std::result::Result<Self, String> {
        Err(crate::unsupported().into())
    }
}
