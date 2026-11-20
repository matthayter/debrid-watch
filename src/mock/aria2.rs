//! A fake aria2 that "downloads" what it is given, in memory.
//!
//! Each added download waits for a couple of seconds, then progresses
//! steadily and completes within about a minute. Its size and speed are made
//! up from its URL, so they stay the same between runs. URLs carrying
//! [`FAIL_MARKER`] (which the mock AllDebrid adds to one magnet's links) fail
//! partway through. GIDs that weren't added since startup are unknown, like a
//! restarted aria2.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

use crate::aria2::{Api, Download, Endpoint, Error, RpcError, Status};

use super::alldebrid::FAIL_MARKER;
use super::{INVALID_CREDENTIAL, masked, stable_hash};

const MB: u64 = 1_000_000;
/// Seconds a new download sits in `waiting`.
const WAITING_SECS: f64 = 2.0;
/// How far (0 to 1) a failing download gets.
const FAIL_AT: f64 = 0.4;

pub struct MockAria2 {
    downloads: Mutex<HashMap<String, MockDownload>>,
}

struct MockDownload {
    added: Instant,
    total: u64,
    /// Seconds from starting to finishing.
    duration: f64,
    fails: bool,
}

impl MockDownload {
    fn new(url: &str) -> Self {
        let h = stable_hash(url);
        Self {
            added: Instant::now(),
            total: 200 * MB + h % (3_000 * MB),
            duration: 20.0 + (h % 40) as f64,
            fails: url.contains(FAIL_MARKER),
        }
    }

    fn status(&self) -> Status {
        let elapsed = self.added.elapsed().as_secs_f64() - WAITING_SECS;
        let total = self.total as f64;
        let speed = total / self.duration;
        let (status, completed, speed, error_message) = if elapsed < 0.0 {
            ("waiting", 0.0, 0.0, None)
        } else if self.fails && elapsed >= self.duration * FAIL_AT {
            let message = "Mock: network problem, connection reset by peer";
            ("error", total * FAIL_AT, 0.0, Some(message.to_string()))
        } else if elapsed >= self.duration {
            ("complete", total, 0.0, None)
        } else {
            ("active", speed * elapsed, speed, None)
        };
        Status {
            status: status.to_string(),
            total_length: self.total,
            completed_length: completed as u64,
            download_speed: speed as u64,
            error_message,
        }
    }
}

impl MockAria2 {
    pub fn new() -> Self {
        Self {
            downloads: Mutex::new(HashMap::new()),
        }
    }

    fn downloads(&self) -> std::sync::MutexGuard<'_, HashMap<String, MockDownload>> {
        self.downloads.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Api for MockAria2 {
    fn version(&self, endpoint: &Endpoint) -> Result<String, Error> {
        let result = check_secret(endpoint).map(|()| "1.37.0-mock".to_string());
        match &result {
            Ok(v) => log::info!("aria2.version({}) -> {v}", describe(endpoint)),
            Err(e) => log::info!("aria2.version({}) -> error: {e}", describe(endpoint)),
        }
        result
    }

    fn add_uris(
        &self,
        endpoint: &Endpoint,
        downloads: &[Download],
    ) -> Result<Vec<Result<String, RpcError>>, Error> {
        log::info!("aria2.add_uris({}, {} download(s))", describe(endpoint), downloads.len());
        if let Err(e) = check_secret(endpoint) {
            log::info!("aria2.add_uris -> error: {e}");
            return Err(e);
        }
        let mut known = self.downloads();
        let results = downloads
            .iter()
            .map(|d| {
                let result = if d.url.is_empty() {
                    Err(RpcError {
                        code: 1,
                        message: "No URI to download.".to_string(),
                    })
                } else {
                    let gid = format!("{:016x}", 0x2089_b05e_0000_0000_u64 + known.len() as u64 + 1);
                    known.insert(gid.clone(), MockDownload::new(d.url));
                    Ok(gid)
                };
                match &result {
                    Ok(gid) => log::info!(
                        "aria2.add_uris:   url={} dir={} out={} -> gid {gid}",
                        d.url,
                        d.dir,
                        d.out
                    ),
                    Err(e) => log::info!(
                        "aria2.add_uris:   url={} dir={} out={} -> error: {e}",
                        d.url,
                        d.dir,
                        d.out
                    ),
                }
                result
            })
            .collect();
        Ok(results)
    }

    fn statuses(
        &self,
        endpoint: &Endpoint,
        gids: &[&str],
    ) -> Result<Vec<Result<Status, RpcError>>, Error> {
        if let Err(e) = check_secret(endpoint) {
            log::info!("aria2.statuses({}, gids={gids:?}) -> error: {e}", describe(endpoint));
            return Err(e);
        }
        let known = self.downloads();
        let results: Vec<Result<Status, RpcError>> = gids
            .iter()
            .map(|gid| match known.get(*gid) {
                Some(d) => Ok(d.status()),
                None => Err(RpcError {
                    code: 1,
                    message: format!("GID {gid} is not found"),
                }),
            })
            .collect();
        let summary: Vec<String> = gids
            .iter()
            .zip(&results)
            .map(|(gid, r)| match r {
                Ok(s) => {
                    let percent = s.completed_length * 100 / s.total_length.max(1);
                    format!("{gid} {} {percent}%", s.status)
                }
                Err(e) => format!("{gid} error: {e}"),
            })
            .collect();
        log::info!("aria2.statuses({}) -> {}", describe(endpoint), summary.join(", "));
        Ok(results)
    }
}

fn check_secret(endpoint: &Endpoint) -> Result<(), Error> {
    if endpoint.secret == Some(INVALID_CREDENTIAL) {
        return Err(Error::Rpc(RpcError {
            code: 1,
            message: "Unauthorized".to_string(),
        }));
    }
    Ok(())
}

fn describe(endpoint: &Endpoint) -> String {
    match endpoint.secret {
        Some(secret) => format!("url={}, secret={}", endpoint.url, masked(secret)),
        None => format!("url={}", endpoint.url),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENDPOINT: Endpoint = Endpoint {
        url: "http://mock/jsonrpc",
        secret: None,
    };

    #[test]
    fn adds_and_reports_downloads() {
        let mock = MockAria2::new();
        let added = mock
            .add_uris(
                &ENDPOINT,
                &[
                    Download { url: "https://x/a.mkv", dir: "/d", out: "a.mkv" },
                    Download { url: "", dir: "/d", out: "b.mkv" },
                ],
            )
            .unwrap();
        let gid = added[0].as_ref().unwrap();
        assert!(added[1].is_err());

        let statuses = mock.statuses(&ENDPOINT, &[gid, "unknown"]).unwrap();
        assert_eq!(statuses[0].as_ref().unwrap().status, "waiting");
        assert!(statuses[1].as_ref().unwrap_err().message.contains("not found"));
    }

    #[test]
    fn progresses_and_fails() {
        let mut d = MockDownload::new("https://x/a.mkv");
        d.added = Instant::now() - std::time::Duration::from_secs(120);
        assert_eq!(d.status().status, "complete");
        assert_eq!(d.status().completed_length, d.total);

        let mut d = MockDownload::new(&format!("https://x/a.mkv?{FAIL_MARKER}"));
        d.added = Instant::now() - std::time::Duration::from_secs(120);
        let s = d.status();
        assert_eq!(s.status, "error");
        assert!(s.error_message.is_some());
        assert!(s.completed_length < d.total);
    }

    #[test]
    fn rejects_invalid_secret() {
        let endpoint = Endpoint {
            url: "http://mock/jsonrpc",
            secret: Some(INVALID_CREDENTIAL),
        };
        assert!(matches!(MockAria2::new().version(&endpoint), Err(Error::Rpc(_))));
    }
}
