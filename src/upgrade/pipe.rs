//! Private, length-prefixed messages between the original URL owner and one
//! playback engine. The child has no listening socket. Only the parent sends
//! requests. Replies can arrive out of order while a playlist fetch is waiting.
use crate::{buffer::Loader, catalog::SOCKET_TIMEOUT, engine::Engine};
use anyhow::{Context, Result, ensure};
use bytes::Bytes;
use std::{
    collections::HashMap,
    io::{self, BufReader, Read, Write},
    process::{Child, ChildStdin, Command},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
};

const PROTOCOL: &[u8] = b"StreamEast playback 1\n";
const OK: u8 = 0;
const ERROR: u8 = 1;
pub(super) const PLAYLIST: u8 = 2;
pub(super) const SEGMENT: u8 = 3;
pub(super) const STATUS: u8 = 4;
pub(super) const ACTIVE: u8 = 5;
pub(super) const EXPIRE: u8 = 6;
pub(super) const EXPORT: u8 = 7;
pub(super) const SEGMENT_HEAD: u8 = 8;

fn send(mut out: impl Write, id: u64, op: u8, data: &[u8]) -> Result<()> {
    out.write_all(&id.to_le_bytes())?;
    out.write_all(&[op])?;
    out.write_all(&(data.len() as u64).to_le_bytes())?;
    out.write_all(data)?;
    out.flush()?;
    Ok(())
}

fn receive(input: &mut impl Read) -> Result<(u64, u8, Vec<u8>)> {
    let mut id = [0; 8];
    let mut op = [0];
    let mut size = [0; 8];
    input.read_exact(&mut id)?;
    input.read_exact(&mut op)?;
    input.read_exact(&mut size)?;
    let size = usize::try_from(u64::from_le_bytes(size))?;
    let mut data = Vec::new();
    data.try_reserve_exact(size)?;
    data.resize(size, 0);
    input.read_exact(&mut data)?;
    Ok((u64::from_le_bytes(id), op[0], data))
}

fn execute(engine: &Arc<Engine>, op: u8, data: &[u8]) -> Result<Bytes> {
    Ok(match op {
        PLAYLIST => engine.playlist()?.into(),
        SEGMENT => engine.segment(std::str::from_utf8(data)?)?,
        SEGMENT_HEAD if data.is_empty() => Bytes::new(),
        SEGMENT_HEAD => engine.segment_head(std::str::from_utf8(data)?)?,
        STATUS => serde_json::to_vec(&engine.status())?.into(),
        ACTIVE => Bytes::from_static(if engine.active() { b"1" } else { b"0" }),
        EXPIRE => {
            engine.expire();
            serde_json::to_vec(&engine.expires_in())?.into()
        }
        EXPORT => engine.checkpoint()?.into(),
        _ => anyhow::bail!("Unsupported playback operation"),
    })
}

/// Entry point for an installed replacement. A successful restore is required
/// before the parent can route a single Stremio request here.
pub fn serve_worker(loader: Arc<dyn Loader>) -> Result<()> {
    let mut input = io::stdin().lock();
    io::stdout().lock().write_all(PROTOCOL)?;
    io::stdout().flush()?;
    let (id, op, snapshot) = receive(&mut input)?;
    ensure!(id == 0 && op == EXPORT, "Missing playback state");
    let engine = Engine::restore(&snapshot, loader)?;
    drop(snapshot);
    send(
        io::stdout().lock(),
        0,
        OK,
        env!("CARGO_PKG_VERSION").as_bytes(),
    )?;
    while let Ok((id, op, data)) = receive(&mut input) {
        let engine = engine.clone();
        let reply = move || {
            let result = execute(&engine, op, &data);
            let (code, bytes) = match result {
                Ok(body) => (OK, body),
                Err(_) => (ERROR, Bytes::new()),
            };
            let _ = send(io::stdout().lock(), id, code, &bytes);
        };
        if matches!(op, PLAYLIST | SEGMENT | SEGMENT_HEAD) {
            thread::Builder::new().spawn(reply)?;
        } else {
            reply();
        }
    }
    Ok(())
}

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

type Pending = Arc<Mutex<Option<HashMap<u64, mpsc::Sender<(u8, Vec<u8>)>>>>>;

pub(super) struct Remote {
    process: Process,
    pub version: String,
    input: Mutex<ChildStdin>,
    next: AtomicU64,
    pending: Pending,
}

impl Remote {
    pub fn start(mut command: Command, snapshot: Vec<u8>) -> Result<Self> {
        let mut process = Process(command.arg("--playback-worker").spawn()?);
        let mut input = process.0.stdin.take().context("Missing playback input")?;
        let mut output =
            BufReader::new(process.0.stdout.take().context("Missing playback output")?);
        let (tx, rx) = mpsc::channel();
        thread::Builder::new().spawn(move || {
            let initialize = || -> Result<_> {
                let mut hello = [0; PROTOCOL.len()];
                output.read_exact(&mut hello)?;
                ensure!(hello == PROTOCOL, "Incompatible playback protocol");
                send(&mut input, 0, EXPORT, &snapshot)?;
                let (id, result, version) = receive(&mut output)?;
                ensure!(
                    id == 0 && result == OK && !version.is_empty(),
                    "Restore failed"
                );
                // Older workers can restore this snapshot but cannot answer
                // HEAD without crediting playback. Keep this session here if
                // the replacement does not support non-delivering reads.
                send(&mut input, 0, SEGMENT_HEAD, &[])?;
                let (id, result, _) = receive(&mut output)?;
                ensure!(id == 0 && result == OK, "Missing segment HEAD support");
                Ok((input, output, String::from_utf8(version)?))
            };
            let _ = tx.send(initialize());
        })?;
        // The same readiness deadline as the launcher. A broken child is
        // dropped even if it never reads its input. Playback continues locally.
        let (input, mut output, version) = rx.recv_timeout(SOCKET_TIMEOUT)??;
        let pending: Pending = Arc::new(Mutex::new(Some(HashMap::new())));
        let replies = pending.clone();
        thread::Builder::new().spawn(move || {
            while let Ok((id, code, body)) = receive(&mut output) {
                if let Some(sender) = replies.lock().unwrap().as_mut().and_then(|p| p.remove(&id)) {
                    let _ = sender.send((code, body));
                }
            }
            // Closing the pipe releases every in-flight request.
            replies.lock().unwrap().take();
        })?;
        Ok(Self {
            process,
            version,
            input: Mutex::new(input),
            next: 1.into(),
            pending,
        })
    }

    pub fn pid(&self) -> u32 {
        self.process.0.id()
    }

    pub fn call(&self, op: u8, data: &[u8]) -> Result<Vec<u8>> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        self.pending
            .lock()
            .unwrap()
            .as_mut()
            .context("Playback worker exited")?
            .insert(id, tx);
        if let Err(err) = send(&mut *self.input.lock().unwrap(), id, op, data) {
            if let Some(pending) = self.pending.lock().unwrap().as_mut() {
                pending.remove(&id);
            }
            return Err(err);
        }
        let (code, body) = rx.recv()?;
        ensure!(code == OK, "Playback operation failed");
        Ok(body)
    }
}
