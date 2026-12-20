//! Isolated headless playback through Stremio's copy of libmpv.
use super::{FPS, WINDOW};
use anyhow::{Context, Result, ensure};
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    os::windows::ffi::OsStrExt,
    path::PathBuf,
    ptr, thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{FreeLibrary, HMODULE},
    System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
        LoadLibraryExW,
    },
};

struct Library(HMODULE);

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: we own the successful load and the player has already shut down.
        unsafe { FreeLibrary(self.0) };
    }
}

type Handle = *mut c_void;
type Text = *const c_char;
type Property = unsafe extern "C" fn(Handle, Text) -> *mut c_char;
type Release = unsafe extern "C" fn(*mut c_void);

struct Player {
    _library: Library,
    ctx: Handle,
    get: Property,
    free: Release,
    destroy: Release,
}

impl Drop for Player {
    fn drop(&mut self) {
        // SAFETY: the context is owned by this player, and the DLL is still loaded.
        unsafe { (self.destroy)(self.ctx) };
    }
}

impl Player {
    fn start(url: &str) -> Result<Self> {
        let dll = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("missing LOCALAPPDATA")?)
            .join(r"Programs\Stremio\libmpv-2.dll");
        let path: Vec<_> = dll.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: the nul-terminated path lives through the call. Resolve dependencies
        // only from the Stremio installation and Windows' system directory.
        let module = unsafe {
            LoadLibraryExW(
                path.as_ptr(),
                ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module.is_null() {
            return Err(std::io::Error::last_os_error()).context("Loading Stremio's libmpv-2.dll");
        }
        let library = Library(module);
        macro_rules! bind {
            ($name:literal, $signature:ty) => {{
                let name: &CStr = $name;
                // SAFETY: the module stays loaded for the lifetime of all functions.
                // Signatures below follow the C ABI in mpv/client.h.
                let address = unsafe { GetProcAddress(module, name.as_ptr().cast()) }
                    .with_context(|| format!("Missing libmpv export {name:?}"))?;
                unsafe {
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, $signature>(address)
                }
            }};
        }

        let create = bind!(c"mpv_create", unsafe extern "C" fn() -> Handle);
        let option = bind!(
            c"mpv_set_option_string",
            unsafe extern "C" fn(Handle, Text, Text) -> c_int
        );
        let initialize = bind!(c"mpv_initialize", unsafe extern "C" fn(Handle) -> c_int);
        let command = bind!(
            c"mpv_command",
            unsafe extern "C" fn(Handle, *const Text) -> c_int
        );
        let get = bind!(c"mpv_get_property_string", Property);
        let free = bind!(c"mpv_free", Release);
        let destroy = bind!(c"mpv_terminate_destroy", Release);
        // SAFETY: the symbols are loaded, and the newly created context becomes
        // the player's responsibility before any further fallible calls.
        let ctx = unsafe { create() };
        ensure!(!ctx.is_null(), "Could not create isolated mpv instance");
        let player = Self {
            _library: library,
            ctx,
            get,
            free,
            destroy,
        };
        let url = CString::new(url)?;
        let args = [c"loadfile".as_ptr(), url.as_ptr(), ptr::null()];
        // SAFETY: the context is live, all strings are nul-terminated, and the
        // null-terminated argument list remains valid during synchronous playback setup.
        unsafe {
            for (key, value) in [
                (c"vo", c"null"),
                (c"ao", c"null"),
                (c"config", c"no"),
                (c"terminal", c"no"),
                (c"ytdl", c"no"),
                // Start at the first fixture segment. The default live-edge
                // offset leaves a variable buffer when the fallback is one
                // segment behind and the playlist refresh races publication.
                (c"demuxer-lavf-o", c"live_start_index=0"),
            ] {
                ensure!(
                    option(ctx, key.as_ptr(), value.as_ptr()) >= 0,
                    "Cannot set {key:?}"
                );
            }
            ensure!(
                initialize(ctx) >= 0 && command(ctx, args.as_ptr()) >= 0,
                "Could not start isolated mpv playback"
            );
        }
        Ok(player)
    }

    fn property(&self, key: &CStr) -> Option<String> {
        // SAFETY: libmpv returns either null or an owned nul-terminated string.
        // Copy it before returning its allocation to the same DLL.
        unsafe {
            let raw = (self.get)(self.ctx, key.as_ptr());
            if raw.is_null() {
                return None;
            }
            let value = CStr::from_ptr(raw).to_string_lossy().into_owned();
            (self.free)(raw.cast());
            Some(value)
        }
    }
}

pub(super) fn playback(url: &str) -> Result<()> {
    let target = url::Url::parse(url)?;
    ensure!(
        target.scheme() == "http"
            && target.host_str() == Some("127.0.0.1")
            && target.port().is_some_and(|port| port != 7000 && port != 0)
            && target.path().starts_with("/live/"),
        "Expected the fixture's ephemeral loopback server"
    );
    let player = Player::start(url)?;
    println!("{}", player.property(c"mpv-version").unwrap_or_default());

    // Allow one window to load. Play through the entire primary window and
    // one more segment so the probe measures the replacement too.
    let window = Duration::from_secs(WINDOW as u64);
    let playback = window + Duration::from_secs(1);
    let frame = Duration::from_secs_f64(1.0 / FPS as f64);
    let start = Instant::now();
    let mut samples = Vec::new();
    while start.elapsed() < window + playback {
        let position = player.property(c"time-pos");
        let now = start.elapsed();
        if let Some(value) = position {
            let pos = value.parse::<f64>()?;
            ensure!(pos.is_finite(), "Invalid playback clock");
            samples.push((now, pos));
            if now - samples[0].0 >= playback {
                break;
            }
        }
        thread::sleep(frame);
    }
    let &(first_time, first) = samples.first().context("mpv never started playback")?;
    let &(last_time, last) = samples.last().unwrap();
    ensure!(
        last_time - first_time >= playback,
        "mpv never played a complete fixture window"
    );
    ensure!(
        player.property(c"width").as_deref() == Some("192")
            && player.property(c"audio-codec-name").as_deref() == Some("aac"),
        "mpv did not retain both audio and video"
    );
    let mut min = 0.0_f64;
    let mut max = 0.0_f64;
    for &(time, position) in &samples {
        let drift = (position - first) - (time - first_time).as_secs_f64();
        min = min.min(drift);
        max = max.max(drift);
    }
    println!(
        "{} samples, {first:.3} to {last:.3} seconds, clock error {min:.3} to {max:.3} seconds",
        samples.len()
    );
    ensure!(
        samples.windows(2).all(|pair| pair[1].1 >= pair[0].1),
        "Playback clock reversed"
    );
    // Each generated segment lasts one second.
    ensure!(
        min > -1.0 && max < 1.0,
        "Playback clock deviated by at least one segment"
    );
    Ok(())
}
