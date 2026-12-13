//! Recover a slow or failed active playlist before abandoning its timeline.
use super::*;

#[derive(Default)]
#[cfg_attr(feature = "desktop", derive(serde::Serialize, serde::Deserialize))]
pub(super) struct Stats {
    pub retries: u64,
    pub bytes: u64,
    pub recovered: u64,
    pub timeouts: u64,
    pub failed: u64,
    pub rewrite: u64,
}

impl Engine {
    pub(super) fn refresh_playlist(
        self: &Arc<Self>,
        i: usize,
        previous: &View,
    ) -> Result<(Loaded, bool)> {
        let (url, limit, retry, delay) = {
            let s = self.state.lock().unwrap();
            let target = previous.window.target;
            let playing = !s.last.is_empty();
            let limit = if playing && s.peers.len() > 1 {
                interval(target).min(SOCKET_TIMEOUT)
            } else {
                SOCKET_TIMEOUT
            };
            let peer = &s.peers[i];
            // Leave an already verified alternate's immediate recovery path intact.
            let retry = playing
                && previous.window.live
                && !s.pending
                && !s
                    .peers
                    .iter()
                    .enumerate()
                    .any(|(j, p)| i != j && p.healthy() && p.verified());
            // Waiting for the full deadline is safe only if we could still
            // defer a switch and afford the player's next reload afterwards.
            let delay = if retry && !s.can_retry(i, target, limit) {
                // Give the primary its measured latency, up to the half-target
                // reload interval. Reserve time to fetch the retry and segment.
                interval(
                    (s.runway() - peer.transfer - peer.latency)
                        .max(peer.latency)
                        .min(target / 2.0),
                )
                .min(limit)
            } else {
                limit
            };
            (peer.url.clone(), limit, retry, delay)
        };
        let (tx, rx) = mpsc::channel();
        let launch = |duplicate: bool| {
            let (tx, engine, url) = (tx.clone(), self.clone(), url.clone());
            thread::spawn(move || {
                let result = Loaded::load(engine.buffer.loader.as_ref(), &url, i);
                if duplicate || result.is_err() {
                    let mut s = engine.state.lock().unwrap();
                    match &result {
                        Ok(page) => s.counters.refresh.bytes += page.bytes,
                        Err(_) => s.counters.refresh.failed += 1,
                    }
                }
                let _ = tx.send(result.map(|loaded| (loaded, duplicate)));
            });
        };
        // Both reads share one deadline, including any master-playlist request.
        // Only the winner is returned to the caller for publication.
        let start = Instant::now();
        launch(false);
        let pending = match rx.recv_timeout(delay.saturating_sub(start.elapsed())) {
            Ok(Ok(page)) => return Ok(page),
            Ok(Err(err)) if !retry || start.elapsed() >= limit => return Err(err),
            Ok(Err(_)) => 1,
            Err(_) if retry && start.elapsed() < limit => 2,
            Err(_) => 0,
        };
        if pending != 0 {
            self.state.lock().unwrap().counters.refresh.retries += 1;
            launch(true);
            for left in (0..pending).rev() {
                match rx.recv_timeout(limit.saturating_sub(start.elapsed())) {
                    Ok(Ok(page)) => return Ok(page),
                    Ok(Err(err)) if left == 0 => return Err(err),
                    Ok(Err(_)) => continue,
                    Err(_) => break,
                }
            }
        }
        self.state.lock().unwrap().counters.refresh.timeouts += 1;
        bail!("playlist reload deadline expired")
    }
}
