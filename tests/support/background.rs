//! Non-interactive integration-test children, including console tools on Windows.
use std::{
    ffi::OsStr,
    process::{Command, Stdio},
};

pub fn command(exe: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    command.stdin(Stdio::null());
    command
}
