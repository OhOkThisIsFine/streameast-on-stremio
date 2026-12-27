#![cfg_attr(windows, windows_subsystem = "windows")]
//! Launch Stremio even if the add-on is unavailable or already running.

#[path = "../supervisor.rs"]
mod supervisor;
#[cfg(windows)]
#[path = "../updates.rs"]
mod updates;

use anyhow::{Context, Result};
use std::{env, path::Path, process::Command};

#[cfg(windows)]
use std::{fs::File, os::windows::io::OwnedHandle};

#[cfg(windows)]
fn tray_instance(exe: &Path) -> Option<OwnedHandle> {
    use std::{
        ffi::OsString,
        mem::size_of,
        os::windows::{
            ffi::OsStringExt,
            io::{AsRawHandle, FromRawHandle},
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
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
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
    let expected = exe.canonicalize().ok()?;
    let name = expected.file_name()?;
    // SAFETY: snapshot and process handles are checked against the documented
    // failure values, then transferred exactly once into OwnedHandle. The entry
    // is initialized to the ABI size before the enumeration functions use it.
    unsafe {
        let raw = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if raw == INVALID_HANDLE_VALUE {
            return None;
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
                        return Some(process);
                    }
                }
            }
            found = Process32NextW(snapshot.as_raw_handle(), &mut row);
        }
    }
    None
}

#[cfg(windows)]
fn launch_gate(root: &Path) -> std::io::Result<File> {
    let gate = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("launcher.lock"))?;
    gate.lock()?;
    Ok(gate)
}

#[cfg(windows)]
fn owns_listener(port: u16) -> std::io::Result<bool> {
    use std::mem::{offset_of, size_of};
    use windows_sys::Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR},
        NetworkManagement::IpHelper::{
            GetTcpTable2, MIB_TCP_STATE_LISTEN, MIB_TCPROW2, MIB_TCPTABLE2,
        },
    };

    let mut bytes = size_of::<MIB_TCPTABLE2>() as u32;
    loop {
        let mut buffer =
            vec![MIB_TCPTABLE2::default(); (bytes as usize).div_ceil(size_of::<MIB_TCPTABLE2>())];
        let table = buffer.as_mut_ptr();
        // SAFETY: the aligned allocation spans at least the requested byte count.
        match unsafe { GetTcpTable2(table, &mut bytes, 0) } {
            ERROR_INSUFFICIENT_BUFFER => continue,
            NO_ERROR => {}
            code => return Err(std::io::Error::from_raw_os_error(code as i32)),
        }
        let count = buffer[0].dwNumEntries as usize;
        let capacity = (size_of_val(buffer.as_slice()) - offset_of!(MIB_TCPTABLE2, table))
            / size_of::<MIB_TCPROW2>();
        if count > capacity {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        // SAFETY: on success the flexible table holds count initialized rows,
        // bounded by the allocation above and read only while it lives.
        let rows = unsafe {
            std::slice::from_raw_parts((&raw const (*table).table).cast::<MIB_TCPROW2>(), count)
        };
        return Ok(rows.iter().any(|row| {
            row.dwState == MIB_TCP_STATE_LISTEN as u32
                && row.dwOwningPid == std::process::id()
                && u16::from_be(row.dwLocalPort as u16) == port
        }));
    }
}

#[cfg(windows)]
fn wait_for_tray_instance(
    root: &Path,
    owner: supervisor::Supervisor,
    snapshot: impl Fn() -> Option<OwnedHandle>,
) -> Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Threading::{INFINITE, WaitForSingleObject};
    loop {
        // Serialize the last snapshot and listener shutdown with bind + spawn.
        // A concurrent shortcut either starts before this snapshot or binds
        // after shutdown. Never hold the gate while waiting for the player.
        let gate = launch_gate(root)?;
        let Some(process) = snapshot() else {
            let port = owner.port();
            drop(owner);
            // tiny_http wakes its detached accept thread on drop. Windows can
            // close a leaked file lock before that thread's socket at exit.
            // Probe under the gate, but never wait on another application's port.
            while let Err(err) = std::net::TcpListener::bind(("127.0.0.1", port)) {
                if err.kind() != std::io::ErrorKind::AddrInUse {
                    return Err(err.into());
                }
                if !owns_listener(port)? {
                    break;
                }
                std::thread::yield_now();
            }
            return Ok(());
        };
        drop(gate);
        // SAFETY: the owned process handle remains open throughout the wait.
        if unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) }
            == windows_sys::Win32::Foundation::WAIT_FAILED
        {
            return Err(std::io::Error::last_os_error().into());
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
    #[cfg(windows)]
    let gate = launch_gate(&root);
    let supervisor = supervisor::Supervisor::bind(root.clone(), 7000);
    // Only offer an add-on from the local listener we just started.
    if install && supervisor.is_err() {
        anyhow::bail!(
            "Could not start StreamEast on port 7000. After playback ends, quit Stremio from the system tray and run setup again."
        );
    }
    let mut app = player_command(exe, install)?.spawn()?;
    #[cfg(windows)]
    drop(gate?);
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
    #[cfg(windows)]
    updates::start(root.clone());
    app.wait()?;
    #[cfg(windows)]
    wait_for_tray_instance(&root, _owner, || tray_instance(exe))?;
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

#[cfg(windows)]
#[test]
fn shortcut_reopen_cannot_race_the_final_tray_snapshot() {
    use std::{
        fs::{self, TryLockError},
        io::{BufRead, BufReader, Read, Write},
        os::windows::process::CommandExt,
        process::Stdio,
    };

    const CHILD: &str = "STREAMEAST_TEST_TRAY_OWNER";
    if env::var_os(CHILD).is_some() {
        let root = env::current_dir().unwrap();
        let owner = supervisor::Supervisor::bind(root.clone(), 0).unwrap();
        let port = owner.port();
        assert!(owns_listener(port).unwrap());
        wait_for_tray_instance(&root, owner, || {
            println!("PORT {port}");
            std::io::stdin().read_exact(&mut [0]).unwrap();
            None
        })
        .unwrap();
        assert!(!owns_listener(port).unwrap());
        return;
    }
    let root = env::temp_dir().join(format!("launcher-reopen-{:x}", rand::random::<u128>()));
    fs::create_dir(&root).unwrap();
    let mut child = Command::new(env::current_exe().unwrap())
        .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
        .args([
            "--exact",
            "shortcut_reopen_cannot_race_the_final_tray_snapshot",
            "--nocapture",
        ])
        .current_dir(&root)
        .env(CHILD, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let port = BufReader::new(child.stdout.as_mut().unwrap())
        .lines()
        .find_map(|line| line.unwrap().split_once("PORT ")?.1.parse().ok())
        .unwrap();
    let path = root.join("launcher.lock");
    let next = File::options().write(true).open(&path).unwrap();
    assert!(matches!(next.try_lock(), Err(TryLockError::WouldBlock)));
    drop(next);
    child.stdin.take().unwrap().write_all(&[1]).unwrap();
    let gate = launch_gate(&root).unwrap();
    // Rebind before waiting for child exit, just as a concurrent shortcut does.
    let next = supervisor::Supervisor::bind(root.clone(), port).unwrap();
    assert!(child.wait().unwrap().success());
    drop(gate);
    drop(next);
    fs::remove_file(path).unwrap();
    fs::remove_dir(root).unwrap();
}
