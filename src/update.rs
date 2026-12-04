//! Self-update from this project's GitHub Releases.
//!
//! Uses WinHTTP (built into Windows, honours the system proxy) to read the newest release from
//! api.github.com, downloads `Snip.exe` and its `.sha256`, verifies the hash with BCrypt, then
//! swaps the running exe (a running exe can be renamed, just not overwritten) and restarts.
//! This is the only code in Snip that touches the network, and it only runs when the user asks
//! or has turned on automatic checks.

use std::path::{Path, PathBuf};

use windows::core::{PCWSTR, Result};
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};

use crate::util;

pub const REPO: &str = "tom-wray/my-snipping-tool";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub struct Release {
    pub version: String,
    pub exe_url: String,
    pub sha_url: Option<String>,
}

fn err(msg: &str) -> windows::core::Error {
    windows::core::Error::new(windows::core::HRESULT(0x80004005u32 as i32), msg)
}

/// HTTPS GET with redirects followed (GitHub sends downloads to its CDN).
fn get(url: &str, accept: &str) -> Result<Vec<u8>> {
    let rest = url.strip_prefix("https://").ok_or_else(|| err("only https is supported"))?;
    let (host, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((rest, "/".into()));
    unsafe {
        let session = WinHttpOpen(
            &util::hstr(&format!("Snip/{VERSION}")),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err(windows::core::Error::from_thread());
        }
        let result = (|| {
            let conn = WinHttpConnect(session, &util::hstr(host), 443, 0);
            if conn.is_null() {
                return Err(windows::core::Error::from_thread());
            }
            let r = (|| {
                let req = WinHttpOpenRequest(conn, &util::hstr("GET"), &util::hstr(&path), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE);
                if req.is_null() {
                    return Err(windows::core::Error::from_thread());
                }
                let r = (|| {
                    let headers = util::utf16(&format!("Accept: {accept}\r\nX-GitHub-Api-Version: 2022-11-28\r\n"));
                    WinHttpAddRequestHeaders(req, &headers, WINHTTP_ADDREQ_FLAG_ADD)?;
                    WinHttpSendRequest(req, None, None, 0, 0, 0)?;
                    WinHttpReceiveResponse(req, std::ptr::null_mut())?;
                    let mut status = 0u32;
                    let mut len = 4u32;
                    WinHttpQueryHeaders(
                        req,
                        WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                        PCWSTR::null(),
                        Some(&mut status as *mut u32 as *mut _),
                        &mut len,
                        std::ptr::null_mut(),
                    )?;
                    if status != 200 {
                        return Err(err(&format!("GitHub answered HTTP {status}")));
                    }
                    let mut body = Vec::new();
                    let mut buf = vec![0u8; 64 * 1024];
                    loop {
                        let mut n = 0u32;
                        WinHttpReadData(req, buf.as_mut_ptr() as *mut _, buf.len() as u32, &mut n)?;
                        if n == 0 {
                            break;
                        }
                        body.extend_from_slice(&buf[..n as usize]);
                    }
                    Ok(body)
                })();
                let _ = WinHttpCloseHandle(req);
                r
            })();
            let _ = WinHttpCloseHandle(conn);
            r
        })();
        let _ = WinHttpCloseHandle(session);
        result
    }
}

/// Every value of `"key":"..."` in a JSON text (enough for GitHub's release JSON).
fn json_strings(json: &str, key: &str) -> Vec<String> {
    let pat = format!("\"{key}\":");
    let mut out = vec![];
    let mut rest = json;
    while let Some(i) = rest.find(&pat) {
        rest = rest[i + pat.len()..].trim_start();
        if let Some(r) = rest.strip_prefix('"') {
            if let Some(end) = r.find('"') {
                out.push(r[..end].replace("\\/", "/"));
                rest = &r[end..];
                continue;
            }
        }
    }
    out
}

/// (major, minor, patch) from "v1.2.3" or "1.2.3".
pub fn parse_version(v: &str) -> (u32, u32, u32) {
    let mut it = v.trim().trim_start_matches('v').split(['.', '-']).map(|p| p.parse::<u32>().unwrap_or(0));
    (it.next().unwrap_or(0), it.next().unwrap_or(0), it.next().unwrap_or(0))
}

/// The newest release (pre-releases included), whatever its version.
pub fn latest() -> Result<Release> {
    let body = get(&format!("https://api.github.com/repos/{REPO}/releases?per_page=1"), "application/vnd.github+json")?;
    let json = String::from_utf8_lossy(&body);
    let tag = json_strings(&json, "tag_name").into_iter().next().ok_or_else(|| err("no releases found"))?;
    let urls = json_strings(&json, "browser_download_url");
    let exe_url = urls.iter().find(|u| u.ends_with("/Snip.exe")).cloned().ok_or_else(|| err("the release has no Snip.exe"))?;
    let sha_url = urls.iter().find(|u| u.ends_with("/Snip.exe.sha256")).cloned();
    Ok(Release { version: tag.trim_start_matches('v').to_string(), exe_url, sha_url })
}

pub fn is_newer(r: &Release) -> bool {
    parse_version(&r.version) > parse_version(VERSION)
}

fn sha256_hex(data: &[u8]) -> String {
    let mut out = [0u8; 32];
    unsafe {
        let _ = BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out);
    }
    out.iter().map(|b| format!("{b:02x}")).collect()
}

fn new_path() -> PathBuf {
    util::exe_dir().join("Snip.new.exe")
}

pub fn old_path() -> PathBuf {
    util::exe_dir().join("Snip.old.exe")
}

/// Downloads and verifies the new exe next to the running one. Returns its path.
pub fn download(r: &Release) -> Result<PathBuf> {
    let exe = get(&r.exe_url, "application/octet-stream")?;
    if exe.len() < 100 * 1024 || !exe.starts_with(b"MZ") {
        return Err(err("the download isn't a Windows program"));
    }
    // Every release publishes a checksum; refuse anything that can't be verified.
    let sha_url = r.sha_url.as_ref().ok_or_else(|| err("the release has no checksum file"))?;
    let sha = get(sha_url, "application/octet-stream")?;
    let expected = String::from_utf8_lossy(&sha).split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    if expected != sha256_hex(&exe) {
        return Err(err("the download didn't match its checksum"));
    }
    let p = new_path();
    std::fs::write(&p, &exe).map_err(|e| err(&format!("couldn't write the update: {e}")))?;
    Ok(p)
}

/// Puts the downloaded exe in place of the running one. On failure everything is put back.
pub fn swap(new_exe: &Path) -> Result<PathBuf> {
    let exe = util::exe_path();
    let old = old_path();
    let _ = std::fs::remove_file(&old);
    std::fs::rename(&exe, &old).map_err(|e| err(&format!("couldn't move the old version aside: {e}")))?;
    if let Err(e) = std::fs::rename(new_exe, &exe) {
        let _ = std::fs::rename(&old, &exe);
        return Err(err(&format!("couldn't put the new version in place: {e}")));
    }
    Ok(exe)
}

/// After an update the previous exe is left as Snip.old.exe until it has exited; remove it.
pub fn cleanup_old() {
    let old = old_path();
    let new = new_path();
    if !old.exists() && !new.exists() {
        return;
    }
    std::thread::spawn(move || {
        for _ in 0..20 {
            let _ = std::fs::remove_file(&new);
            if std::fs::remove_file(&old).is_ok() || !old.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare() {
        assert!(parse_version("v0.10.0") > parse_version("0.9.9"));
        assert_eq!(parse_version("v1.2.3"), (1, 2, 3));
        assert_eq!(parse_version("0.3.0-beta"), (0, 3, 0));
    }

    #[test]
    fn reads_release_json() {
        let j = r#"[{"tag_name": "v0.3.0","assets":[{"browser_download_url":"https://github.com/a/b/releases/download/v0.3.0/Snip.exe"},{"browser_download_url":"https://github.com/a/b/releases/download/v0.3.0/Snip.exe.sha256"}]}]"#;
        assert_eq!(json_strings(j, "tag_name"), vec!["v0.3.0"]);
        assert_eq!(json_strings(j, "browser_download_url").len(), 2);
    }

    #[test]
    fn sha256_known_value() {
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
