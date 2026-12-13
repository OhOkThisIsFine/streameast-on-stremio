#![cfg_attr(windows, windows_subsystem = "windows")]
//! Launch Stremio even if the add-on is unavailable or already running.

#[path = "../supervisor.rs"]
mod supervisor;

use anyhow::{Context, Result};
use std::{env, path::Path, process::Command};

#[cfg(windows)]
fn wait_for_tray_instance(exe: &Path) {
    use std::{
        ffi::OsString,
        mem::size_of,
        os::windows::{
            ffi::OsStringExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        path::PathBuf,
    };
    use windows_sys::Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, GetLastError, INVALID_HANDLE_VALUE, MAX_PATH},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            Threading::{
                INFINITE, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, WaitForSingleObject,
            },
        },
    };

    fn image(handle: &OwnedHandle) -> Option<PathBuf> {
        let mut path = vec![0; MAX_PATH as usize];
        loop {
            let mut len = u32::try_from(path.len()).ok()?;
            // SAFETY: the owned process handle lives through the call and the
            // UTF-16 output slice contains len writable code units.
            if unsafe {
                QueryFullProcessImageNameW(
                    handle.as_raw_handle(),
                    PROCESS_NAME_WIN32,
                    path.as_mut_ptr(),
                    &mut len,
                )
            } != 0
            {
                return PathBuf::from(OsString::from_wide(&path[..len as usize]))
                    .canonicalize()
                    .ok();
            }
            if unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER {
                return None;
            }
            path.resize(path.len().checked_mul(2)?, 0);
        }
    }

    // A second start may immediately hand off to Stremio in the system tray.
    // Compare full executable paths before waiting. No process is terminated.
    let Ok(expected) = exe.canonicalize() else {
        return;
    };
    let Some(name) = expected.file_name() else {
        return;
    };
    // SAFETY: snapshot and process handles are checked against the documented
    // failure values, then transferred exactly once into OwnedHandle. The entry
    // is initialized to the ABI size before the enumeration functions use it.
    unsafe {
        let raw = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if raw == INVALID_HANDLE_VALUE {
            return;
        }
        let snapshot = OwnedHandle::from_raw_handle(raw);
        let mut row = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = Process32FirstW(snapshot.as_raw_handle(), &mut row);
        while found != 0 {
            let end = row
                .szExeFile
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(row.szExeFile.len());
            if OsString::from_wide(&row.szExeFile[..end]).eq_ignore_ascii_case(name) {
                let raw = OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                    0,
                    row.th32ProcessID,
                );
                if !raw.is_null() {
                    let process = OwnedHandle::from_raw_handle(raw);
                    if image(&process).as_deref() == Some(&expected) {
                        WaitForSingleObject(process.as_raw_handle(), INFINITE);
                    }
                }
            }
            found = Process32NextW(snapshot.as_raw_handle(), &mut row);
        }
    }
}

fn launch(exe: &Path) -> Result<()> {
    let root = env::current_exe()?
        .parent()
        .context("Missing launcher directory")?
        .to_owned();
    let supervisor = supervisor::Supervisor::bind(root, 7000);
    let mut app = Command::new(exe)
        .current_dir(exe.parent().context("Missing player directory")?)
        .spawn()?;
    let _owner = match supervisor {
        Ok(owner) => owner,
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|err| err.kind() == std::io::ErrorKind::AddrInUse) =>
        {
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    app.wait()?;
    #[cfg(windows)]
    wait_for_tray_instance(exe);
    Ok(())
}

fn main() {
    let result = env::args_os()
        .nth(1)
        .context("Specify the Stremio executable")
        .and_then(|exe| launch(Path::new(&exe)));
    if let Err(error) = result {
        #[cfg(windows)]
        {
            use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW};
            let message: Vec<u16> = format!("{error:#}\0").encode_utf16().collect();
            let title: Vec<u16> = "StreamEast launcher\0".encode_utf16().collect();
            // SAFETY: both strings are nul-terminated and live until the dialog returns.
            unsafe {
                MessageBoxW(
                    std::ptr::null_mut(),
                    message.as_ptr(),
                    title.as_ptr(),
                    MB_ICONERROR,
                );
            }
        }
        #[cfg(not(windows))]
        eprintln!("{error:#}");
        std::process::exit(1);
    }
}

#[test]
fn second_launcher_cannot_replace_existing_listener() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("no-staged-worker");
    let first = supervisor::Supervisor::bind(root.clone(), 0).unwrap();
    let result = supervisor::Supervisor::bind(root, first.port());
    assert!(result.is_err_and(|error| {
        error
            .downcast_ref::<std::io::Error>()
            .is_some_and(|err| err.kind() == std::io::ErrorKind::AddrInUse)
    }));
}
