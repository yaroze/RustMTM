//! Opening RustMTM at login, with a launch agent of the user's own. It
//! never opens as root by itself: the service does what needs root.

use std::path::{Path, PathBuf};

const LABEL: &str = "com.rustmtm.gui";
/// Only Windows' administrator tasks pass this.
pub const SCHEDULED_OPEN: &str = "--scheduled-open";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Settings {
    pub administrator: bool,
    pub autostart: bool,
}
#[derive(Debug, Clone, Copy)]
pub enum Change {
    Initialize { first_run: bool },
    Set(Settings),
}

fn agent() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(Path::new(&home).join(format!("Library/LaunchAgents/{LABEL}.plist")))
}

pub fn settings() -> Settings {
    Settings {
        administrator: false,
        autostart: agent().is_some_and(|a| a.is_file()),
    }
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn property_list(exe: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{}</string>
        <string>--background</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>ProcessType</key>
    <string>Interactive</string>
</dict>
</plist>
"#,
        escaped(exe)
    )
}

pub fn configure(change: Change) -> Result<Settings, String> {
    // A first start turns nothing on by itself.
    let Change::Set(wanted) = change else {
        return Ok(settings());
    };
    if wanted.administrator {
        return Err("RustMTM does not open as root on macOS; install its service instead".into());
    }
    let agent = agent().ok_or("The home folder is unknown")?;
    if wanted.autostart {
        let exe = std::env::current_exe()
            .map_err(|e| e.to_string())?
            .with_file_name("rustmtm");
        let exe = exe.to_str().ok_or("The program's path is not text")?;
        let folder = agent.parent().ok_or("The home folder is unknown")?;
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        std::fs::write(&agent, property_list(exe)).map_err(|e| e.to_string())?;
    } else {
        match std::fs::remove_file(&agent) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
            _ => {}
        }
    }
    Ok(settings())
}

pub fn launch_task(_background: bool) -> Result<(), String> {
    Err("Administrator preference is off".into())
}

pub fn wait_launcher() {}

/// Windows' tasks for all users; there are none here.
pub fn cleanup_tasks(_exe: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agent_is_a_property_list() {
        let list = wtm_sys::plist::Plist::parse(property_list("/A & B/x").as_bytes()).unwrap();
        let words = list.get("ProgramArguments").unwrap().items();
        assert_eq!(words[0].text().unwrap(), "/A & B/x");
        assert_eq!(list.get("Label").unwrap().text().unwrap(), LABEL);
    }
}
