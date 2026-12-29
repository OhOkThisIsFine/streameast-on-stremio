//! Desktop release checks run only in the owning launcher or packaged Unix helper.
//! No incoming request or command line argument can specify a download source.
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::blocking::Client;
use ring::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

const RELEASES: &str = "https://github.com/OhOkThisIsFine/streameast-on-stremio/releases";
const PUBLIC_KEY: &str = include_str!("../installer/updates.pub");
// Median interval between the first 15 GitHub releases was 58 minutes.
const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);

#[derive(Deserialize)]
struct Feed {
    version: String,
    files: HashMap<String, Asset>,
}

#[derive(Deserialize)]
struct Asset {
    size: u64,
    sha256: String,
    signature: String,
}

#[cfg(unix)]
fn filename() -> Result<String> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        _ => anyhow::bail!("Unsupported architecture"),
    };
    #[cfg(target_os = "linux")]
    let name = format!("StreamEast-Linux-{arch}.deb");
    #[cfg(target_os = "macos")]
    let name = format!("StreamEast-macOS-{arch}.dmg");
    Ok(name)
}

#[cfg(windows)]
fn windows_filename(mut worker: impl Read + io::Seek) -> Result<String> {
    // A retained shortcut can launch a different architecture. Match the
    // selected worker's COFF Machine field, just as automatic setup does.
    let mut pointer = [0; 4];
    worker.seek(io::SeekFrom::Start(0x3c))?;
    worker.read_exact(&mut pointer)?;
    worker.seek(io::SeekFrom::Start(u32::from_le_bytes(pointer).into()))?;
    let mut header = [0; 6];
    worker.read_exact(&mut header)?;
    ensure!(&header[..4] == b"PE\0\0", "Invalid Windows worker");
    let arch = match u16::from_le_bytes([header[4], header[5]]) {
        0x8664 => "x64",
        0xaa64 => "arm64",
        _ => anyhow::bail!("Unsupported worker architecture"),
    };
    Ok(format!("StreamEast-Windows-{arch}.exe"))
}

impl Feed {
    fn newer(&self, installed: &Version, name: &str, key: &str) -> Result<Option<&Asset>> {
        let version = Version::parse(&self.version)?;
        ensure!(
            version.pre.is_empty() && version.build.is_empty(),
            "Expected stable release"
        );
        if version <= *installed {
            return Ok(None);
        }
        let asset = self.files.get(name).context("Missing installer")?;
        let message = format!(
            "StreamEast {version} {name} {} {}",
            asset.size, asset.sha256
        );
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, STANDARD.decode(key.trim())?)
            .verify(message.as_bytes(), &STANDARD.decode(&asset.signature)?)
            .map_err(|_| anyhow::anyhow!("Invalid update signature"))?;
        Ok(Some(asset))
    }
}

// Verify the bytes on disk, keeping Windows writers/deleters out through launch.
fn verified(path: &Path, asset: &Asset) -> Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1); // FILE_SHARE_READ
    }
    let mut file = options.open(path)?;
    let mut hash = Sha256::new();
    ensure!(
        io::copy(&mut file, &mut hash)? == asset.size
            && format!("{:x}", hash.finalize()) == asset.sha256,
        "Installer verification failed"
    );
    Ok(file)
}

fn download(path: &Path, source: impl Read, asset: &Asset) -> Result<()> {
    // Never leave an incomplete or unauthenticated .exe behind on interruption.
    let partial = path.with_extension("part");
    if partial.try_exists()? {
        fs::remove_file(&partial)?;
    }
    let mut file = File::create_new(&partial)?;
    let size = io::copy(&mut source.take(asset.size.saturating_add(1)), &mut file)?;
    ensure!(size == asset.size, "Incorrect installer size");
    file.sync_all()?;
    drop(file);
    verified(&partial, asset)?;
    fs::rename(partial, path)?;
    Ok(())
}

#[cfg(unix)]
pub fn cache() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    #[cfg(target_os = "linux")]
    let dir = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".cache"))
        .join("streameast");
    #[cfg(target_os = "macos")]
    let dir = home.join("Library/Caches/local.streameast.helper");
    dir.is_absolute().then_some(dir)
}

#[cfg(target_os = "linux")]
fn still_installed() -> Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let live = fs::metadata("/proc/self/exe")?;
    let installed = fs::metadata("/usr/lib/streameast/streameast")?;
    Ok((live.dev(), live.ino()) == (installed.dev(), installed.ino()))
}

#[cfg(target_os = "linux")]
fn linux_install(path: &Path, asset: &Asset) -> Result<()> {
    use std::process::Command;
    // Let the desktop's polkit agent authorize apt. Never ask for or handle passwords.
    if !still_installed()? {
        return Ok(());
    }
    verified(path, asset)?;
    let success = Command::new("/usr/bin/pkexec")
        .args(["/usr/bin/apt-get", "--yes", "--no-remove", "install"])
        .arg(path)
        .status()?
        .success();
    let message = if success {
        "StreamEast has been updated. The new version will start at your next login.".to_owned()
    } else {
        format!(
            "Could not install StreamEast. You can open the verified package at {}",
            path.display()
        )
    };
    Command::new("/usr/bin/zenity")
        .args([
            "--info",
            "--no-markup",
            "--title=StreamEast",
            "--text",
            &message,
        ])
        .status()?;
    Ok(())
}

// A deferred or cancelled install should not prompt again in this session.
// Keep polling for newer releases until the installed executable changes.
#[cfg(any(target_os = "linux", test))]
fn linux_offer(
    after: &mut Version,
    version: &str,
    answer: Option<i32>,
    install: impl FnOnce() -> Result<()>,
) -> Result<bool> {
    // zenity --question reports 0 for Install and 1 for Later.
    match answer {
        Some(0) => install()?,
        Some(1) => {}
        _ => anyhow::bail!("Update prompt failed"),
    }
    *after = Version::parse(version)?;
    Ok(false)
}

fn check(root: &Path, after: &mut Version) -> Result<bool> {
    #[cfg(target_os = "linux")]
    if !still_installed()? {
        return Ok(true);
    }
    if root.join("manual-updates.txt").try_exists()? {
        return Ok(false);
    }
    #[cfg(windows)]
    let worker = streameast::upgrade::selection(root, "current.txt").context("Missing worker")?;
    #[cfg(windows)]
    let name = {
        let release = root.join("releases").join(&worker);
        *after = Version::parse(fs::read_to_string(release.join("version.txt"))?.trim())?;
        windows_filename(File::open(release.join("streameast.exe"))?)?
    };
    #[cfg(unix)]
    let name = filename()?;

    // Keep reqwest's blocking I/O timeout: a stalled read must not stop later checks.
    let client = Client::builder().https_only(true).build()?;
    let feed: Feed = serde_json::from_reader(
        client
            .get(format!(
                "{RELEASES}/latest/download/StreamEast-updates.json"
            ))
            .send()?
            .error_for_status()?,
    )?;
    let Some(asset) = feed.newer(after, &name, PUBLIC_KEY)? else {
        return Ok(false);
    };
    #[cfg(unix)]
    fs::create_dir_all(root)?;
    #[cfg(windows)]
    let path = root.join("update.exe");
    #[cfg(unix)]
    let path = root.join(&name);
    let _guard = verified(&path, asset).or_else(|_| {
        let url = format!("{RELEASES}/download/v{}/{name}", feed.version);
        download(&path, client.get(url).send()?.error_for_status()?, asset)?;
        verified(&path, asset)
    })?;
    if root.join("manual-updates.txt").try_exists()? {
        return Ok(false);
    }

    #[cfg(windows)]
    {
        let result = std::process::Command::new(&path)
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
            .stdin(std::process::Stdio::null())
            .current_dir(root)
            .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-"])
            .arg(format!("/EXPECTEDWORKER={worker}"))
            .status()?;
        // On failure the next check can reverify and reuse the cached installer.
        ensure!(result.success(), "Automatic setup failed");
        drop(_guard);
        let _ = fs::remove_file(path);
        // The launcher lives until Stremio exits. Re-read the selected version next time.
        Ok(false)
    }
    #[cfg(target_os = "linux")]
    {
        let version = &feed.version;
        let answer = std::process::Command::new("/usr/bin/zenity")
            .args(["--question", "--title=StreamEast", "--ok-label=Install", "--cancel-label=Later"])
            .arg(format!("--text=Install StreamEast {version}? Your current helper keeps running until you log out."))
            .status()?;
        linux_offer(after, version, answer.code(), || {
            linux_install(&path, asset)
        })
    }
    #[cfg(target_os = "macos")]
    {
        use std::io::Write;
        let path = path.to_str().context("Invalid cache directory")?;
        ensure!(!path.contains(['\r', '\n']), "Invalid cache directory");
        writeln!(
            io::stdout(),
            "UPDATE {} {} {path}",
            feed.version,
            asset.sha256
        )?;
        Ok(true)
    }
}

pub fn start(root: PathBuf) {
    // The operating system tears down the check on exit. A blocked network or
    // cancelled installation must never delay Stremio startup or shutdown.
    let _ = thread::Builder::new()
        .name("updates".into())
        .spawn(move || {
            let mut after = Version::parse(env!("CARGO_PKG_VERSION")).expect("valid Cargo version");
            while !matches!(check(&root, &mut after), Ok(true)) {
                thread::sleep(CHECK_INTERVAL);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deferring_a_linux_update_keeps_checking_for_later_releases() {
        let mut after = Version::new(2, 5, 8);
        assert!(!linux_offer(&mut after, "2.5.9", Some(1), || panic!()).unwrap());
        assert_eq!(after, Version::new(2, 5, 9));
        // A failed or interrupted prompt should be retried at the next check.
        for answer in [Some(255), None] {
            assert!(linux_offer(&mut after, "2.5.10", answer, || panic!()).is_err());
            assert_eq!(after, Version::new(2, 5, 9));
        }
        assert!(!linux_offer(&mut after, "2.5.10", Some(0), || Ok(())).unwrap());
        assert_eq!(after, Version::new(2, 5, 10));
    }

    #[test]
    fn installer_must_match_the_exact_size_and_hash() {
        let asset = Asset {
            size: 3,
            sha256: format!("{:x}", Sha256::digest(b"abc")),
            signature: String::new(),
        };
        let path = std::env::temp_dir().join(format!("update-{:x}", rand::random::<u128>()));
        for bytes in ["ab", "abcd", "abd", "abc"] {
            let result =
                download(&path, bytes.as_bytes(), &asset).and_then(|_| verified(&path, &asset));
            assert_eq!(result.is_ok(), bytes == "abc");
            assert_eq!(path.exists(), bytes == "abc");
            drop(result);
        }
        fs::remove_file(&path).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_update_targets_the_selected_worker() {
        let mut image = [0u8; 0x86];
        image[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        image[0x80..0x84].copy_from_slice(b"PE\0\0");
        for (machine, arch) in [(0x8664u16, "x64"), (0xaa64, "arm64")] {
            image[0x84..].copy_from_slice(&machine.to_le_bytes());
            assert_eq!(
                windows_filename(io::Cursor::new(image)).unwrap(),
                format!("StreamEast-Windows-{arch}.exe")
            );
        }
        image[0x80] = 0;
        assert!(windows_filename(io::Cursor::new(image)).is_err());
        image[0x80] = b'P';
        image[0x84..].fill(0);
        assert!(windows_filename(io::Cursor::new(image)).is_err());
        assert!(windows_filename(io::Cursor::new(&image[..0x84])).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn only_newer_stable_signed_packages_for_the_target_are_accepted() {
        // The test runs in the GUI-subsystem launcher without a parent console.
        let output = std::process::Command::new("pwsh")
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
            .args(["-NoProfile", "-File", "tests/updates.ps1"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        let (key, json) = stdout.split_once('\n').unwrap();
        let mut feed: Feed = serde_json::from_str(json).unwrap();
        let name = windows_filename(File::open(std::env::current_exe().unwrap()).unwrap()).unwrap();
        let old = Version::new(2, 5, 9);
        assert_eq!(feed.files.len(), 7);
        for target in feed.files.keys() {
            let file = feed.newer(&old, target, key).unwrap().unwrap();
            assert_eq!(file.sha256, format!("{:x}", Sha256::digest(b"fixture")));
        }
        let linux = "StreamEast-Linux-x64.deb";
        let mut after = Version::new(2, 5, 8);
        assert!(!linux_offer(&mut after, "2.5.9", Some(1), || panic!()).unwrap());
        assert!(feed.newer(&after, linux, key).unwrap().is_some());
        assert!(!linux_offer(&mut after, &feed.version, Some(1), || panic!()).unwrap());
        assert!(feed.newer(&after, linux, key).unwrap().is_none());
        assert!(feed.newer(&old, &name, PUBLIC_KEY).is_err());
        assert!(feed.newer(&old, "unknown", key).is_err());
        for current in [Version::new(2, 5, 10), Version::new(3, 0, 0)] {
            assert!(feed.newer(&current, &name, key).unwrap().is_none());
        }
        for version in ["2.5.11", "2.5.11-rc.1", "2.5.11+build", "../2.5.11"] {
            feed.version = version.into();
            assert!(feed.newer(&old, &name, key).is_err());
        }
        feed.version = "2.5.10".into();
        let other = feed.files.remove("StreamEast-Android.apk").unwrap();
        feed.files.insert(name.clone(), other);
        assert!(feed.newer(&old, &name, key).is_err());
    }
}
