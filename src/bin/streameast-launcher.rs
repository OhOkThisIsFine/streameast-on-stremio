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

fn player_command(exe: &Path, install: bool) -> Result<Command> {
    let mut app = Command::new(exe);
    app.current_dir(exe.parent().context("Missing player directory")?);
    if install {
        // Stremio converts host-based links to HTTPS. The Add-ons screen
        // accepts the exact HTTP URL of the loopback listener instead.
        app.arg("stremio:///addons?addon=http%3A%2F%2F127.0.0.1%3A7000%2Fmanifest.json");
    }
    Ok(app)
}

fn launch(exe: &Path, install: bool) -> Result<()> {
    let root = env::current_exe()?
        .parent()
        .context("Missing launcher directory")?
        .to_owned();
    let supervisor = supervisor::Supervisor::bind(root, 7000);
    // Only offer an add-on from the local listener we just started.
    if install && supervisor.is_err() {
        anyhow::bail!(
            "Could not start StreamEast on port 7000. After playback ends, quit Stremio from the system tray and run setup again."
        );
    }
    let mut app = player_command(exe, install)?.spawn()?;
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
    let mut args = env::args_os().skip(1);
    let result = args
        .next()
        .context("Specify the Stremio executable")
        .and_then(|exe| {
            launch(
                Path::new(&exe),
                args.next().is_some_and(|arg| arg == "--install"),
            )
        });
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
fn only_install_mode_opens_the_addon_prompt() {
    let exe = Path::new("Example Player/stremio-shell-ng.exe");
    assert_eq!(player_command(exe, false).unwrap().get_args().count(), 0);
    let install = player_command(exe, true).unwrap();
    let mut args = install.get_args();
    let arg = args.next().unwrap();
    assert!(args.next().is_none());
    let link = url::Url::parse(arg.to_str().unwrap()).unwrap();
    assert_eq!(link.scheme(), "stremio");
    assert!(!link.has_host());
    assert_eq!(link.path(), "/addons");
    let (key, value) = link.query_pairs().next().unwrap();
    assert_eq!(key, "addon");
    assert_eq!(value, "http://127.0.0.1:7000/manifest.json");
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
