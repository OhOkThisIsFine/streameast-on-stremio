//! Windows launcher child and standalone loopback worker.

use anyhow::{Context, Result, bail};
use std::io::{self, Write};
use std::thread;
use streameast::{buffer::Http, server::Server, upgrade};

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod updates;

fn main() -> Result<()> {
    if std::env::args().skip(1).eq(["--playback-worker"]) {
        return upgrade::serve_worker(std::sync::Arc::new(Http::new()?));
    }
    let mut port = 7000;
    let mut allow_fallback = false;
    let mut mirror = String::new();
    let mut parent_pipe = false;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let mut auto_update = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let (flag, value) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(f, v)| (f, Some(v)));
        let mut take_value = || {
            value
                .map(str::to_owned)
                .or_else(|| args.next())
                .context("Missing option value")
        };
        match flag {
            "--port" | "--prefer-port" => {
                port = take_value()?.parse::<u16>().context("Invalid local port")?;
                allow_fallback = flag == "--prefer-port";
            }
            "--mirror" => mirror = take_value()?.trim_end_matches('/').to_owned(),
            "--parent-pipe" if value.is_none() => parent_pipe = true,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            "--auto-update" if value.is_none() => auto_update = true,
            "--version" | "-V" => {
                println!("streameast {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--help" | "-h" => {
                println!(
                    "streameast [--port PORT | --prefer-port PORT] [--mirror LISTED_ORIGIN] [--parent-pipe]\n\
                    Use port 0 for a free local port. The default port is 7000.\n\
                    With --prefer-port the worker uses a free port if the requested port is busy.\n\
                    With --parent-pipe the worker exits when the launching process closes stdin."
                );
                return Ok(());
            }
            _ => bail!("Unknown option. See --help for worker options."),
        }
    }

    let mut server = Server::bind_worker(port, allow_fallback, mirror)?;
    if parent_pipe {
        if let Some((root, release)) = upgrade::installed_release(&std::env::current_exe()?) {
            server = server.with_updates(root, release);
        }
        let child = server.clone();
        thread::Builder::new()
            .name("parent-pipe".into())
            .spawn(move || {
                let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
                child.shutdown();
            })?;
        println!("PORT {}", server.port());
    } else {
        println!(
            "Install in Stremio at http://127.0.0.1:{}/manifest.json",
            server.port()
        );
    }
    io::stdout().flush()?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if auto_update && let Some(root) = updates::cache() {
        updates::start(root);
    }
    server.serve()
}
