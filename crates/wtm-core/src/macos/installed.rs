//! The apps in the Applications folders. Removing one means moving it to the
//! Trash, which Finder does and can undo.

use std::path::{Path, PathBuf};

use wtm_sys::plist::Plist;

const MAX_ENTRIES: usize = 4096;
/// Folders in an Applications folder looked into: "Utilities", a suite's.
const DEPTH: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    User,
    Machine,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppId {
    pub scope: Scope,
    pub view32: bool,
    pub key: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledApp {
    pub id: AppId,
    pub name: String,
    pub publisher: String,
    pub version: String,
    pub estimated_bytes: Option<u64>,
    pub location: String,
    pub uninstall: String,
    pub msi: bool,
    pub no_remove: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub apps: Vec<InstalledApp>,
    /// An inaccessible source or a bound was reached; successful rows remain usable.
    pub partial: bool,
}

fn read(app: &Path, scope: Scope) -> Option<InstalledApp> {
    let info = Plist::read(&app.join("Contents/Info.plist"))?;
    let text = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| info.get(k)?.text())
            .map(|t| t.trim().to_owned())
            .unwrap_or_default()
    };
    let path = app.to_str()?.to_owned();
    let bundle = text(&["CFBundleIdentifier"]);
    Some(InstalledApp {
        id: AppId {
            scope,
            view32: false,
            key: path.clone(),
        },
        // As Finder shows it.
        name: app.file_stem()?.to_str()?.to_owned(),
        // Apps say who made them only in their signature, which is slow to
        // read; the identifier starts with it.
        publisher: bundle,
        version: text(&["CFBundleShortVersionString", "CFBundleVersion"]),
        estimated_bytes: None,
        location: path,
        uninstall: String::new(),
        msi: false,
        no_remove: false,
    })
}

fn collect(folder: &Path, scope: Scope, depth: usize, report: &mut Report) {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) => {
            report.partial |= e.kind() != std::io::ErrorKind::NotFound;
            return;
        }
    };
    for entry in entries.flatten() {
        if report.apps.len() >= MAX_ENTRIES {
            report.partial = true;
            return;
        }
        let path = entry.path();
        // Not links: Safari's leads into the system.
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        if path.extension().is_some_and(|e| e == "app") {
            report.apps.extend(read(&path, scope));
        } else if depth > 1 {
            collect(&path, scope, depth - 1, report);
        }
    }
}

fn folders() -> Vec<(PathBuf, Scope)> {
    let own = std::env::var_os("HOME").map(|h| (Path::new(&h).join("Applications"), Scope::User));
    own.into_iter()
        .chain([("/Applications".into(), Scope::Machine)])
        .collect()
}

pub fn list() -> Report {
    let mut report = Report::default();
    for (folder, scope) in folders() {
        collect(&folder, scope, DEPTH, &mut report);
    }
    report.apps.sort_by_cached_key(|a| a.name.to_lowercase());
    report
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchPlan {
    pub executable: String,
    pub arguments: String,
}

/// Shows the app in Finder, from where the user moves it to the Trash.
pub fn plan(app: &InstalledApp) -> Result<LaunchPlan, &'static str> {
    if !Path::new(&app.location).is_absolute() || app.location.contains('"') {
        return Err("The application's location is unknown.");
    }
    Ok(LaunchPlan {
        executable: "/usr/bin/open".into(),
        arguments: format!("-R \"{}\"", app.location),
    })
}

/// Opens Finder at the app; success means shown, not removed.
pub fn uninstall(app: &InstalledApp) -> Result<(), String> {
    if read(Path::new(&app.location), app.id.scope).as_ref() != Some(app) {
        return Err("Application registration changed. Refresh the list.".into());
    }
    let plan = plan(app)?;
    wtm_sys::shell::launch(&plan.executable, &plan.arguments, false).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_apps_in_folders() {
        let base = std::env::temp_dir().join(format!("wtm-apps-{}", std::process::id()));
        let contents = base.join("Suite/My App.app/Contents");
        std::fs::create_dir_all(&contents).unwrap();
        std::fs::write(
            contents.join("Info.plist"),
            "<plist><dict><key>CFBundleShortVersionString</key><string>1.2</string></dict></plist>",
        )
        .unwrap();
        let mut report = Report::default();
        collect(&base, Scope::User, DEPTH, &mut report);
        assert_eq!(report.apps.len(), 1);
        let app = &report.apps[0];
        assert_eq!((app.name.as_str(), app.version.as_str()), ("My App", "1.2"));
        assert!(plan(app).unwrap().arguments.ends_with("My App.app\""));
        std::fs::remove_dir_all(base).unwrap();
        assert!(uninstall(app).is_err());
    }
}
