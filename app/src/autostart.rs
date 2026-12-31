//! Start with the computer; on Windows also check every five minutes that the app is still there.

#[cfg(windows)]
mod imp {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const RUN: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    const NAME: &str = "RM Server";
    const KEEPALIVE: &str = "RM Server Keepalive";
    const NO_WINDOW: u32 = 0x0800_0000;

    fn run(program: &str, args: &[&str]) -> bool {
        Command::new(program).args(args).creation_flags(NO_WINDOW).output().is_ok_and(|o| o.status.success())
    }

    pub fn set(_: &tauri::AppHandle, on: bool) {
        if !on {
            run("reg", &["delete", RUN, "/v", NAME, "/f"]);
            run("schtasks", &["/Delete", "/F", "/TN", NAME]);
            run("schtasks", &["/Delete", "/F", "/TN", KEEPALIVE]);
            return;
        }
        let Ok(exe) = std::env::current_exe() else { return };
        let hidden = format!("\"{}\" --hidden", exe.display());
        let keepalive = format!("{hidden} --keepalive");
        run("reg", &["add", RUN, "/v", NAME, "/t", "REG_SZ", "/d", &hidden, "/f"]);
        run("schtasks", &["/Create", "/F", "/RL", "LIMITED", "/SC", "ONLOGON", "/DELAY", "0000:20", "/TN", NAME, "/TR", &hidden]);
        run("schtasks", &["/Create", "/F", "/RL", "LIMITED", "/SC", "MINUTE", "/MO", "5", "/TN", KEEPALIVE, "/TR", &keepalive]);
    }

    pub fn is_on(_: &tauri::AppHandle) -> bool {
        run("reg", &["query", RUN, "/v", NAME])
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use tauri_plugin_autostart::ManagerExt;

    pub fn set(app: &tauri::AppHandle, on: bool) {
        let login = app.autolaunch();
        let done = if on { login.enable() } else { login.disable() };
        if let Err(e) = done {
            rm_core::log!("start at login: {e}");
        }
    }

    pub fn is_on(app: &tauri::AppHandle) -> bool {
        app.autolaunch().is_enabled().unwrap_or(false)
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    pub fn set(_: &tauri::AppHandle, _: bool) {}
    pub fn is_on(_: &tauri::AppHandle) -> bool {
        false
    }
}

pub use imp::{is_on, set};
