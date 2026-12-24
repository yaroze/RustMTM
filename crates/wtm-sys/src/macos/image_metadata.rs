//! Display names of programs, from the property list of the app they belong
//! to, without running them.

/// What a version resource says about an image.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Metadata {
    pub description: Option<String>,
    /// The company that made the image ("Publisher" in Task Manager).
    pub company: Option<String>,
    /// `major.minor.build.revision` from the fixed file information.
    pub version: Option<String>,
}

/// Description and version, reading the property list once. Programs that
/// are not an app have neither.
pub fn metadata(path: &str) -> Metadata {
    let bundle = own_bundle(path).and_then(crate::ffi::Bundle::open);
    let value = |keys: &[&str]| {
        let bundle = bundle.as_ref()?;
        keys.iter()
            .find_map(|k| bundle.info(k))
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    Metadata {
        description: value(&["CFBundleDisplayName", "CFBundleName"]),
        company: company(path),
        version: value(&["CFBundleShortVersionString", "CFBundleVersion"]),
    }
}

/// The app whose main folder holds the program itself: a helper tool deeper
/// inside an app is not that app.
fn own_bundle(path: &str) -> Option<&str> {
    let app = crate::icon::bundle_of(path)?;
    let program = std::path::Path::new(path);
    (program == app || program.starts_with(app.join("Contents/MacOS")))
        .then(|| app.to_str())
        .flatten()
}

pub fn description(path: &str) -> Option<String> {
    metadata(path).description
}

/// Who signed the program, by its own account.
pub fn company(path: &str) -> Option<String> {
    const APPLE: [&str; 5] = [
        "/System/",
        "/usr/bin/",
        "/usr/sbin/",
        "/usr/libexec/",
        "/bin/",
    ];
    // Only macOS itself can put programs there.
    if APPLE.iter().any(|p| path.starts_with(p)) || path.starts_with("/sbin/") {
        return Some("Apple".to_owned());
    }
    crate::ffi::claimed_signer(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_an_apps_names() {
        let m = metadata("/System/Library/CoreServices/Finder.app/Contents/MacOS/Finder");
        assert_eq!(m.description.as_deref(), Some("Finder"));
        assert!(m.version.is_some());
        assert_eq!(m.company.as_deref(), Some("Apple"));
        assert_eq!(metadata("/bin/ls").description, None);
        // Apple's certificate for macOS has the shorter name up to macOS 15.
        let signer = crate::ffi::claimed_signer("/bin/ls").unwrap();
        assert!(
            ["macOS Software Signing", "Software Signing"].contains(&signer.as_str()),
            "{signer}"
        );
        // Built here: signed by nobody.
        let me = std::env::current_exe().unwrap();
        assert_eq!(company(&me.to_string_lossy()), None);
        assert_eq!(company("/no/such/program"), None);
        assert_eq!(own_bundle("/A.app/Contents/Resources/tool"), None);
    }
}
