//! Find which processes hold a file, or files beneath a folder, open.
//!
//! Strictly read-only. Windows asks the Restart Manager, which only reports the
//! processes using the registered files; this code never calls `RmShutdown`, so
//! nothing is closed or stopped. Linux scans `/proc/<pid>/fd` and `/proc/<pid>/cwd`.
//! Other platforms are unsupported.

use std::path::Path;

use serde_json::Value;

/// Upper bound on processes returned in one lookup.
pub const MAX_HOLDERS: usize = 100;
/// Upper bound on files registered when the target is a folder (Windows).
#[cfg_attr(not(windows), allow(dead_code))]
pub const MAX_FILES: usize = 1024;
/// Error text a provider returns when the platform has no supported lookup.
pub const UNSUPPORTED_MESSAGE: &str = "File-holder lookup is supported on Windows and Linux only; this platform has no read-only API for it.";

#[cfg(windows)]
pub fn find_holders(target: &Path) -> Result<Value, String> {
    windows_impl::find_holders(target)
}

#[cfg(target_os = "linux")]
pub fn find_holders(target: &Path) -> Result<Value, String> {
    linux_impl::find_holders(target)
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn find_holders(_target: &Path) -> Result<Value, String> {
    Err(UNSUPPORTED_MESSAGE.to_owned())
}

/// Files to check: the target itself, or up to `MAX_FILES` regular files beneath a
/// folder. Symlinks are skipped so the walk cannot leave the allowed base.
#[cfg(windows)]
fn collect_files(target: &Path) -> (Vec<std::path::PathBuf>, bool) {
    if target.is_file() {
        return (vec![target.to_path_buf()], false);
    }
    let mut files = Vec::new();
    let mut pending = vec![target.to_path_buf()];
    while let Some(folder) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                pending.push(entry.path());
            } else if file_type.is_file() {
                if files.len() == MAX_FILES {
                    return (files, true);
                }
                files.push(entry.path());
            }
        }
    }
    (files, false)
}

#[cfg(windows)]
mod windows_impl {
    use std::{os::windows::ffi::OsStrExt, path::Path, ptr};

    use serde_json::{Value, json};
    use windows_sys::Win32::{
        Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS},
        System::RestartManager::{
            CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources,
            RmStartSession,
        },
    };

    use super::{MAX_HOLDERS, collect_files};

    /// Ends the Restart Manager session on every exit path.
    struct Session(u32);

    impl Drop for Session {
        fn drop(&mut self) {
            // SAFETY: the handle came from a successful RmStartSession and is ended once.
            unsafe {
                RmEndSession(self.0);
            }
        }
    }

    pub fn find_holders(target: &Path) -> Result<Value, String> {
        let (files, files_truncated) = collect_files(target);
        let mut holders = Vec::new();
        if !files.is_empty() {
            for info in processes_using(&files)? {
                if holders.len() == MAX_HOLDERS {
                    break;
                }
                let service = wide_to_string(&info.strServiceShortName);
                holders.push(json!({
                    "pid": info.Process.dwProcessId,
                    "name": wide_to_string(&info.strAppName),
                    "kind": app_type(info.ApplicationType),
                    "service_name": if service.is_empty() { Value::Null } else { json!(service) },
                }));
            }
        }
        Ok(json!({
            "holders": holders,
            "files_checked": files.len(),
            "truncated": files_truncated || holders.len() == MAX_HOLDERS,
        }))
    }

    fn processes_using(files: &[std::path::PathBuf]) -> Result<Vec<RM_PROCESS_INFO>, String> {
        let mut handle = 0u32;
        let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
        // SAFETY: both pointers are valid for the duration of the call.
        let status = unsafe { RmStartSession(&mut handle, 0, key.as_mut_ptr()) };
        if status != ERROR_SUCCESS {
            return Err(format!("Restart Manager session failed (error {status})."));
        }
        let session = Session(handle);

        let wide: Vec<Vec<u16>> = files
            .iter()
            .map(|file| file.as_os_str().encode_wide().chain(Some(0)).collect())
            .collect();
        let names: Vec<*const u16> = wide.iter().map(|name| name.as_ptr()).collect();
        // SAFETY: `names` holds NUL-terminated UTF-16 strings that outlive the call.
        let status = unsafe {
            RmRegisterResources(
                session.0,
                names.len() as u32,
                names.as_ptr(),
                0,
                ptr::null(),
                0,
                ptr::null(),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(format!(
                "Restart Manager could not register the files (error {status})."
            ));
        }

        let mut infos: Vec<RM_PROCESS_INFO> = Vec::new();
        // The list can grow between calls, so retry a few times with the new size.
        for _ in 0..5 {
            let mut needed = 0u32;
            let mut count = infos.len() as u32;
            let mut reasons = 0u32;
            let buffer = if infos.is_empty() {
                ptr::null_mut()
            } else {
                infos.as_mut_ptr()
            };
            // SAFETY: `buffer` has room for `count` entries (or is null with count 0).
            let status =
                unsafe { RmGetList(session.0, &mut needed, &mut count, buffer, &mut reasons) };
            if status == ERROR_SUCCESS {
                infos.truncate(count as usize);
                return Ok(infos);
            }
            if status != ERROR_MORE_DATA {
                return Err(format!(
                    "Restart Manager could not list file holders (error {status})."
                ));
            }
            // SAFETY: RM_PROCESS_INFO is plain data; all-zero is a valid value.
            infos = vec![unsafe { std::mem::zeroed() }; needed as usize];
        }
        Err("Restart Manager kept reporting a changing process list; try again.".to_owned())
    }

    fn wide_to_string(buffer: &[u16]) -> String {
        let end = buffer
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(buffer.len());
        String::from_utf16_lossy(&buffer[..end])
    }

    fn app_type(value: i32) -> &'static str {
        match value {
            1 => "main_window",
            2 => "other_window",
            3 => "service",
            4 => "explorer",
            5 => "console",
            1000 => "critical",
            _ => "unknown",
        }
    }
}

#[cfg(target_os = "linux")]
mod linux_impl {
    use std::{fs, path::Path};

    use serde_json::{Value, json};

    use super::MAX_HOLDERS;

    pub fn find_holders(target: &Path) -> Result<Value, String> {
        let entries =
            fs::read_dir("/proc").map_err(|error| format!("Cannot read /proc: {error}"))?;
        let mut holders = Vec::new();
        let mut inaccessible = 0usize;
        let mut truncated = false;
        for entry in entries.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            let process_dir = entry.path();
            let mut open_files = 0usize;
            match fs::read_dir(process_dir.join("fd")) {
                Ok(descriptors) => {
                    for descriptor in descriptors.flatten() {
                        if fs::read_link(descriptor.path())
                            .is_ok_and(|link| link.starts_with(target))
                        {
                            open_files += 1;
                        }
                    }
                }
                Err(_) => inaccessible += 1,
            }
            let in_working_directory =
                fs::read_link(process_dir.join("cwd")).is_ok_and(|cwd| cwd.starts_with(target));
            if open_files == 0 && !in_working_directory {
                continue;
            }
            if holders.len() == MAX_HOLDERS {
                truncated = true;
                break;
            }
            let name = fs::read_to_string(process_dir.join("comm"))
                .map(|name| name.trim().to_owned())
                .unwrap_or_default();
            holders.push(json!({
                "pid": pid,
                "name": name,
                "kind": if open_files > 0 { "open_file" } else { "working_directory" },
                "open_file_count": open_files,
                "working_directory_inside": in_working_directory,
            }));
        }
        Ok(json!({
            "holders": holders,
            "inaccessible_process_count": inaccessible,
            "truncated": truncated,
        }))
    }
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests {
    use std::{fs, io::Write};

    #[test]
    fn reports_this_process_holding_a_file_open() {
        let folder = std::env::temp_dir().join(format!("sys-pulse-locks-{}", std::process::id()));
        fs::create_dir_all(&folder).expect("temporary folder created");
        let path = folder.join("held.txt");
        let mut file = fs::File::create(&path).expect("file created");
        file.write_all(b"held").expect("file written");
        let target = fs::canonicalize(&folder).expect("folder canonicalized");

        let report = super::find_holders(&target).expect("lookup succeeds");
        let own_pid = std::process::id();
        let holders = report["holders"].as_array().expect("holders array");
        assert!(
            holders.iter().any(|holder| holder["pid"] == own_pid),
            "expected PID {own_pid} in {report}"
        );

        drop(file);
        fs::remove_dir_all(&folder).ok();
    }
}
