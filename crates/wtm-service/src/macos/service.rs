//! launchd integration: the service is a launch daemon, which runs as root.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::Context;
use wtm_sys::security::Secured;
use wtm_sys::services;

use crate::engine::{self, Paths};
use crate::ipc_server::EngineMsg;
use crate::logging;

pub const SERVICE_NAME: &str = wtm_ipc::SERVICE_NAME;

/// Where launchd looks for daemons; only root can change it.
const DAEMONS: &str = "/Library/LaunchDaemons";

/// Everyone may read, only root may change.
const PUBLIC: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FRFX;;;BU)";

fn ensure_root() -> anyhow::Result<()> {
    anyhow::ensure!(
        wtm_sys::shell::is_elevated().unwrap_or(false),
        "this needs root; run it with sudo"
    );
    Ok(())
}

/// Entry point when started by launchd.
pub fn dispatch() -> anyhow::Result<()> {
    anyhow::ensure!(
        std::os::unix::process::parent_id() == 1,
        "not started by launchd; use `console` to run interactively"
    );
    ensure_root()?;
    let (tx, rx) = mpsc::channel();
    let stop = tx.clone();
    // SIGTERM, which launchd sends at shutdown and `stop`.
    ctrlc::set_handler(move || {
        let _ = stop.send(EngineMsg::Stop);
    })?;
    let data_dir = engine::default_data_dir();
    // Its config decides, as root, what is ended: the service does not run
    // on a folder it could not make its own.
    let aside = match wtm_sys::security::secure_dir(&data_dir, PUBLIC)? {
        Secured::Created | Secured::Kept => None,
        Secured::Replaced(aside) => Some(aside),
        Secured::Contested => anyhow::bail!("{} is not root's alone", data_dir.display()),
    };
    let paths = Paths::under(&data_dir);
    let _guard = logging::init(&paths.logs, false);
    if let Some(aside) = aside {
        tracing::warn!(
            moved_to = %aside.display(),
            "the data directory was not RustMTM's alone and was set aside; a new one was made"
        );
    }
    engine::run(&paths, tx, &rx).inspect_err(|e| tracing::error!(error = %e, "service failed"))
}

/// Set to `1` to install the service from a folder others may change, such
/// as a build directory. For development and test machines only: the
/// service runs as root, so whoever can replace its program gets root.
pub const ALLOW_ANY_INSTALL_DIR: &str = "RUSTMTM_ALLOW_ANY_INSTALL_DIR";

fn check_location(exe: &Path, allow_any: bool) -> anyhow::Result<()> {
    let helper = exe.with_file_name("mtm-hardware");
    for program in [exe, &helper] {
        if allow_any || (program == helper && !helper.exists()) {
            continue;
        }
        anyhow::ensure!(
            wtm_sys::security::only_admins_control(program)
                .with_context(|| format!("checking who may change {}", program.display()))?,
            "{}\nNot only root can change the program, and the service runs as root. Install it \
             with scripts/install-macos.sh, or set {ALLOW_ANY_INSTALL_DIR}=1 on a development \
             machine",
            wtm_sys::security::control_refusal(program)
        );
    }
    Ok(())
}

/// Makes `dir` a folder only root can change, for the install script to copy
/// the programs into.
pub fn prepare_install_dir(dir: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(
        wtm_sys::security::only_admins_move(dir)
            .with_context(|| format!("checking the folders above {}", dir.display()))?,
        "{} is not a plain absolute path, or a folder above it is a link or can be moved by \
         others than root",
        dir.display()
    );
    match wtm_sys::security::secure_program_dir(dir, PUBLIC)
        .with_context(|| format!("securing {}", dir.display()))?
    {
        Secured::Contested => {
            anyhow::bail!("{} kept changing while it was secured", dir.display())
        }
        Secured::Replaced(aside) => println!(
            "{} held what was not only root's; moved to {}",
            dir.display(),
            aside.display()
        ),
        Secured::Created | Secured::Kept => {}
    }
    Ok(())
}

fn daemon_file() -> PathBuf {
    Path::new(DAEMONS).join(format!("{SERVICE_NAME}.plist"))
}

fn property_list(exe: &str) -> String {
    let exe = exe
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    // Started again after a crash, not after a clean stop.
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{SERVICE_NAME}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe}</string>
        <string>service</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <dict>
        <key>SuccessfulExit</key>
        <false/>
    </dict>
    <key>ThrottleInterval</key>
    <integer>10</integer>
    <key>ExitTimeOut</key>
    <integer>20</integer>
</dict>
</plist>
"#
    )
}

pub fn install() -> anyhow::Result<()> {
    ensure_root()?;
    let exe = std::env::current_exe()?;
    let allow_any = std::env::var_os(ALLOW_ANY_INSTALL_DIR).is_some_and(|v| v == "1");
    check_location(&exe, allow_any)?;
    anyhow::ensure!(
        services::presence(SERVICE_NAME) == services::Presence::Missing,
        "the service is already installed"
    );
    let exe = exe.to_str().context("the program's path is not text")?;
    let file = daemon_file();
    let mut out = wtm_sys::security::create_private(&file, PUBLIC)
        .with_context(|| format!("writing {}", file.display()))?;
    std::io::Write::write_all(&mut out, property_list(exe).as_bytes())?;
    drop(out);
    services::set_enabled(SERVICE_NAME, true, true).context("enabling the service")?;
    services::load(&file).context("loading the service")?;
    println!("Installed service '{SERVICE_NAME}'; it is starting now.");
    println!(
        "Config: {}",
        Paths::under(&engine::default_data_dir()).config.display()
    );
    Ok(())
}

fn wait_until(what: &str, done: impl Fn(services::Presence) -> bool) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(25);
    while !done(services::presence(SERVICE_NAME)) {
        anyhow::ensure!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

pub fn start() -> anyhow::Result<()> {
    services::start_service(SERVICE_NAME).context("starting the service (installed? sudo?)")?;
    wait_until("the service to start", |p| {
        matches!(p, services::Presence::Running(_))
    })?;
    println!("Service started.");
    Ok(())
}

pub fn stop() -> anyhow::Result<()> {
    services::stop_service(SERVICE_NAME).context("stopping the service (installed? sudo?)")?;
    wait_until("the service to stop", |p| {
        !matches!(p, services::Presence::Running(_))
    })?;
    println!("Service stopped.");
    Ok(())
}

pub fn uninstall() -> anyhow::Result<()> {
    ensure_root()?;
    if services::presence(SERVICE_NAME) != services::Presence::Missing {
        services::unload(SERVICE_NAME).context("stopping the service")?;
        wait_until("the service to stop", |p| p == services::Presence::Missing)?;
    }
    match std::fs::remove_file(daemon_file()) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    println!("Service '{SERVICE_NAME}' removed.");
    cleanup()
}

/// Windows' leftovers outside RustMTM's own files; there are none here.
pub fn cleanup() -> anyhow::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_daemon_is_a_property_list() {
        let list = wtm_sys::plist::Plist::parse(property_list("/a & b").as_bytes()).unwrap();
        let words = list.get("ProgramArguments").unwrap().items();
        assert_eq!(words[0].text().unwrap(), "/a & b");
        assert_eq!(words[1].text().unwrap(), "service");
        assert_eq!(list.get("Label").unwrap().text().unwrap(), SERVICE_NAME);
        let keep = list.get("KeepAlive").unwrap();
        assert_eq!(keep.get("SuccessfulExit").unwrap().bool(), Some(false));
    }

    #[test]
    fn runs_only_under_launchd_and_installs_only_from_root_folders() {
        assert!(dispatch().is_err());
        let built = std::env::current_exe().unwrap();
        let e = check_location(&built, false).unwrap_err();
        assert!(e.to_string().contains(ALLOW_ANY_INSTALL_DIR), "{e}");
        check_location(&built, true).unwrap();
        check_location(Path::new("/usr/sbin/cron"), false).unwrap();
        let elsewhere = std::env::temp_dir().join("wtm-install");
        assert!(prepare_install_dir(&elsewhere).is_err());
        assert!(!elsewhere.exists());
    }
}
