# accesskit_macos 0.27.1, changed

A copy of <https://crates.io/crates/accesskit_macos/0.27.1> (MIT OR Apache-2.0,
The AccessKit Authors) with one fix, in `SubclassingAdapter::drop` in
`src/subclass.rs`: the view keeps its class while something observes it.
Without it RustMTM can end with an exception on a Mac with a Touch Bar.
`Cargo.toml` of the workspace uses this copy; remove it once a release has the
fix.
It is used under the Apache License 2.0, whose text is in `LICENSE-APACHE`; the
published crate comes without it.
