//! Stable loopback entry point for Stremio's JSON API. Each worker advertises
//! its own private media URLs, so no video needs to pass through this process.

use anyhow::{Context, Result, ensure};
use reqwest::{blocking::Client, redirect::Policy};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, BufRead, BufReader},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, mpsc},
    thread,
};
use streameast::catalog::SOCKET_TIMEOUT;
use tiny_http::{Header, Method, Request, Response, Server};

const MANIFEST: &str = "/manifest.json";
const DIAGNOSTICS: &str = "/diagnostics.json";
const ADDON_ID: &str = "local.streameast.sports";

fn selection(root: &Path, file: &str) -> Option<String> {
    let data = fs::read_to_string(root.join(file)).ok()?;
    let key = data.trim();
    (key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| key.to_ascii_lowercase())
}

fn endpoint(port: u16, path: &str) -> Result<url::Url> {
    // Never join a request target as a URL reference. The chosen loopback
    // origin and the exact route must survive URL parsing unchanged.
    let raw = format!("http://127.0.0.1:{port}{path}");
    let url = url::Url::parse(&raw)?;
    ensure!(
        url.as_str() == raw && url.fragment().is_none(),
        "Invalid request target"
    );
    Ok(url)
}

struct Worker {
    release: String,
    child: Child,
    port: u16,
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Also executed when the startup handshake or manifest check failed.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Worker {
    fn start(root: &Path, release: &str, client: &Client) -> Result<Self> {
        let dir = root.join("releases").join(release);
        let exe = dir.join("streameast.exe");
        let mut hash = Sha256::new();
        io::copy(&mut fs::File::open(&exe)?, &mut hash)?;
        ensure!(
            format!("{:x}", hash.finalize()) == release,
            "Release digest mismatch"
        );
        let mut cmd = Command::new(&exe);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        // The worker observes stdin EOF if the launcher is terminated abruptly.
        let child = cmd
            .current_dir(&dir)
            .args(["--port", "0", "--parent-pipe"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut worker = Self {
            release: release.to_owned(),
            child,
            port: 0,
        };
        let output = worker.child.stdout.take().context("Missing worker pipe")?;
        let (sender, receiver) = mpsc::channel();
        thread::Builder::new().spawn(move || {
            let mut line = String::new();
            let _ = sender.send(BufReader::new(output).read_line(&mut line).map(|_| line));
        })?;
        // Retain the add-on's measured request budget for local startup checks.
        let ready = receiver.recv_timeout(SOCKET_TIMEOUT)??;
        let port = ready
            .trim_end()
            .strip_prefix("PORT ")
            .context("Invalid readiness message")?
            .parse::<u16>()?;
        ensure!(port != 0, "Missing worker port");
        let response = client
            .get(endpoint(port, MANIFEST)?)
            .timeout(SOCKET_TIMEOUT)
            .send()?
            .error_for_status()?;
        let manifest: Value = serde_json::from_slice(&response.bytes()?)?;
        ensure!(manifest["id"] == ADDON_ID, "Unexpected worker manifest");
        worker.port = port;
        Ok(worker)
    }
}

struct Workers {
    root: PathBuf,
    client: Client,
    selected: Option<String>,
    // Last entry handles new requests. Older entries keep previously advertised
    // streams, cached selections and posters available until the desktop quits.
    live: Vec<Worker>,
}

impl Workers {
    fn activate(&mut self, key: &str) -> Result<()> {
        if let Some(index) = self.live.iter().position(|w| w.release == key) {
            let worker = self.live.remove(index);
            self.live.push(worker);
        } else {
            let worker = Worker::start(&self.root, key, &self.client)?;
            self.live.push(worker);
        }
        Ok(())
    }

    fn refresh(&mut self) {
        let requested = selection(&self.root, "current.txt");
        if self.selected != requested || self.live.is_empty() {
            self.selected = requested.clone();
            if let Some(key) = requested {
                let _ = self.activate(&key);
            }
        }
        if self.live.is_empty()
            && let Some(previous) = selection(&self.root, "previous.txt")
        {
            let _ = self.activate(&previous);
        }
    }

    fn serve(mut self, server: Arc<Server>) {
        self.refresh();
        for request in server.incoming_requests() {
            let path = request.url().split('?').next().unwrap_or_default();
            let diagnostic = path == DIAGNOSTICS;
            let lookup = ["/catalog/", "/meta/", "/stream/"]
                .iter()
                .any(|prefix| path.starts_with(prefix));
            if !diagnostic && !lookup && path != MANIFEST {
                respond(request, 404, Vec::new(), false);
                continue;
            }
            match request.method() {
                Method::Options => {
                    respond(request, 204, Vec::new(), !diagnostic);
                    continue;
                }
                Method::Get | Method::Head => {}
                _ => {
                    respond(request, 405, Vec::new(), !diagnostic);
                    continue;
                }
            }
            self.live
                .retain_mut(|worker| matches!(worker.child.try_wait(), Ok(None)));
            if lookup || (self.live.is_empty() && !diagnostic) {
                self.refresh();
            }
            let ports: Vec<_> = self.live.iter().rev().map(|worker| worker.port).collect();
            let client = self.client.clone();
            // A slow schedule lookup never holds the supervisor's request loop.
            thread::spawn(move || {
                let (status, body) = forward(&client, &ports, request.url(), diagnostic)
                    .unwrap_or_else(|_| (502, br#"{"error":"Worker unavailable"}"#.to_vec()));
                respond(request, status, body, !diagnostic);
            });
        }
    }
}

fn forward(
    client: &Client,
    ports: &[u16],
    target: &str,
    diagnostic: bool,
) -> Result<(u16, Vec<u8>)> {
    let (&active, retired) = ports.split_first().context("No healthy worker")?;
    let mut req = client.get(endpoint(active, target)?);
    if diagnostic {
        req = req.timeout(SOCKET_TIMEOUT);
    }
    let response = req.send()?;
    let status = response.status().as_u16();
    let body = response.bytes()?;
    if !diagnostic || status != 200 {
        return Ok((status, body.to_vec()));
    }
    let mut report: Value = serde_json::from_slice(&body)?;
    let mut playback = Vec::new();
    for &port in retired {
        let Ok(response) = client
            .get(endpoint(port, DIAGNOSTICS)?)
            .timeout(SOCKET_TIMEOUT)
            .send()
            .and_then(|r| r.error_for_status()?.bytes())
        else {
            continue;
        };
        if let Ok(mut other) = serde_json::from_slice::<Value>(&response)
            && let Some(sessions) = other["playback"].as_array_mut()
        {
            playback.append(sessions);
        }
    }
    if let Some(current) = report["playback"].as_array_mut() {
        current.append(&mut playback);
    }
    report["workerPorts"] = json!(ports);
    Ok((status, serde_json::to_vec(&report)?))
}

fn respond(request: Request, status: u16, data: Vec<u8>, cors: bool) {
    let mut response = Response::from_data(data).with_status_code(status);
    let mut add =
        |name: &str, value: &str| response.add_header(Header::from_bytes(name, value).unwrap());
    add("Content-Type", "application/json");
    add("Cache-Control", "no-store");
    if cors {
        add("Access-Control-Allow-Origin", "*");
        if request.method() == &Method::Options {
            add("Access-Control-Allow-Methods", "GET, HEAD, OPTIONS");
            add("Access-Control-Allow-Headers", "*");
        }
    }
    // tiny_http suppresses the body on HEAD while retaining its content length.
    let _ = request.respond(response);
}

pub struct Supervisor {
    server: Arc<Server>,
    owner: Option<thread::JoinHandle<()>>,
}

impl Supervisor {
    pub fn bind(root: PathBuf, port: u16) -> Result<Self> {
        // Use std's exclusive bind semantics on Windows. A second shortcut
        // launch must leave the existing helper and all active media alone.
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        let server =
            Arc::new(Server::from_listener(listener, None).map_err(anyhow::Error::from_boxed)?);
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .timeout(None)
            .build()?;
        let workers = Workers {
            root,
            client,
            selected: None,
            live: Vec::new(),
        };
        let incoming = Arc::clone(&server);
        let owner = thread::Builder::new().spawn(move || workers.serve(incoming))?;
        Ok(Self {
            server,
            owner: Some(owner),
        })
    }

    #[cfg(test)]
    pub fn port(&self) -> u16 {
        self.server.server_addr().to_ip().unwrap().port()
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.server.unblock();
        if let Some(owner) = self.owner.take() {
            let _ = owner.join();
        }
    }
}
