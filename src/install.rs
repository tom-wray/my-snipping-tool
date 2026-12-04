//! Self-install: Snip.exe copies itself to `%LOCALAPPDATA%\Programs\Snip`, adds a Start menu
//! shortcut and an entry in Settings > Apps (so it can be uninstalled normally). Everything is
//! per-user, so no admin rights are needed, and there is no separate installer to download.

use std::path::{Path, PathBuf};

use windows::core::Interface;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, IPersistFile, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::{
    IShellLinkW, SHGetKnownFolderPath, ShellLink, FOLDERID_Programs, FOLDERID_UserProgramFiles, KF_FLAG_CREATE,
};

use crate::util;

const UNINSTALL_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Snip";
pub const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_CREATE, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

/// `%LOCALAPPDATA%\Programs\Snip`
pub fn install_dir() -> PathBuf {
    known_folder(&FOLDERID_UserProgramFiles)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Programs")))
        .unwrap_or_else(util::exe_dir)
        .join("Snip")
}

pub fn installed_exe() -> PathBuf {
    install_dir().join("Snip.exe")
}

fn shortcut_path() -> Option<PathBuf> {
    known_folder(&FOLDERID_Programs).map(|p| p.join("Snip.lnk"))
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().trim_end_matches('\\').to_ascii_lowercase();
    norm(a) == norm(b)
}

/// True when this exe is the installed copy.
pub fn running_installed() -> bool {
    same_dir(&util::exe_dir(), &install_dir())
}

/// True when winget installed this copy; winget then handles installing and updating.
pub fn managed_by_winget() -> bool {
    let p = util::exe_path().to_string_lossy().to_ascii_lowercase();
    p.contains("\\microsoft\\winget\\packages\\") || p.contains("\\microsoft\\winget\\links\\")
}

fn create_shortcut(target: &Path, lnk: &Path) -> windows::core::Result<()> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&util::hstr(&target.to_string_lossy()))?;
        link.SetDescription(&util::hstr("Fast screenshots"))?;
        if let Some(dir) = target.parent() {
            link.SetWorkingDirectory(&util::hstr(&dir.to_string_lossy()))?;
        }
        link.SetIconLocation(&util::hstr(&target.to_string_lossy()), 0)?;
        let file: IPersistFile = link.cast()?;
        file.Save(&util::hstr(&lnk.to_string_lossy()), true)
    }
}

/// Registers the Start menu shortcut and the Settings > Apps entry for the installed exe.
fn register(exe: &Path) {
    if let Some(lnk) = shortcut_path() {
        let _ = create_shortcut(exe, &lnk);
    }
    let e = exe.to_string_lossy().to_string();
    let dir = install_dir().to_string_lossy().to_string();
    util::reg_set_string(UNINSTALL_KEY, "DisplayName", "Snip");
    util::reg_set_string(UNINSTALL_KEY, "DisplayVersion", crate::update::VERSION);
    util::reg_set_string(UNINSTALL_KEY, "Publisher", "Snip");
    util::reg_set_string(UNINSTALL_KEY, "DisplayIcon", &format!("\"{e}\",0"));
    util::reg_set_string(UNINSTALL_KEY, "InstallLocation", &dir);
    util::reg_set_string(UNINSTALL_KEY, "UninstallString", &format!("\"{e}\" --uninstall"));
    util::reg_set_string(UNINSTALL_KEY, "URLInfoAbout", &format!("https://github.com/{}", crate::update::REPO));
    util::reg_set_dword(UNINSTALL_KEY, "NoModify", 1);
    util::reg_set_dword(UNINSTALL_KEY, "NoRepair", 1);
    let kb = std::fs::metadata(exe).map(|m| (m.len() / 1024) as u32).unwrap_or(0);
    util::reg_set_dword(UNINSTALL_KEY, "EstimatedSize", kb);
}

/// Keeps the version shown in Settings > Apps current after a self-update.
pub fn refresh_registration() {
    if running_installed() {
        register(&util::exe_path());
    }
}

/// Copies this exe (and its settings) into the install folder and registers it.
/// Returns the installed exe.
pub fn install() -> Result<PathBuf, String> {
    let dir = install_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't create {}: {e}", dir.display()))?;
    let target = installed_exe();
    // An older installed copy may still be running; it can't be overwritten, but it can be
    // renamed out of the way (and is put back if the copy fails).
    let old = dir.join("Snip.old.exe");
    let moved = target.exists() && {
        let _ = std::fs::remove_file(&old);
        std::fs::rename(&target, &old).is_ok()
    };
    if let Err(e) = std::fs::copy(util::exe_path(), &target) {
        if moved {
            let _ = std::fs::remove_file(&target);
            let _ = std::fs::rename(&old, &target);
        }
        return Err(format!("Couldn't copy Snip to {}: {e}", dir.display()));
    }
    // The settings may be beside this exe or, for a read-only folder, in %APPDATA%.
    let here_ini = crate::settings::path();
    let there_ini = dir.join("settings.ini");
    if here_ini.exists() && !there_ini.exists() {
        let _ = std::fs::copy(&here_ini, &there_ini);
    }
    register(&target);
    // Point "Start with Windows" at the installed copy.
    if util::reg_get_string(RUN_KEY, "Snip").is_some() {
        util::reg_set_string(RUN_KEY, "Snip", &format!("\"{}\"", target.display()));
    }
    Ok(target)
}

/// Removes the shortcut, the Settings > Apps entry, startup entry and Snip's own registry keys.
pub fn unregister() {
    if let Some(lnk) = shortcut_path() {
        let _ = std::fs::remove_file(lnk);
    }
    util::reg_delete_tree(UNINSTALL_KEY);
    util::reg_delete_value(RUN_KEY, "Snip");
    util::reg_delete_tree(util::SNIP_KEY);
}

/// Deletes the install folder a couple of seconds after this process exits (a running exe
/// can't delete itself).
pub fn delete_folder_after_exit() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let dir = install_dir();
    if !dir.exists() {
        return;
    }
    // `timeout` exits at once without console input (this cmd has none), so wait with ping.
    let cmd = format!("ping -n 3 127.0.0.1 >nul & rmdir /s /q \"{}\"", dir.display());
    let _ = std::process::Command::new("cmd.exe").raw_arg("/c").raw_arg(&cmd).creation_flags(CREATE_NO_WINDOW).spawn();
}
