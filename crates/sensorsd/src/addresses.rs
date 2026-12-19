//! The names the box calls, remembered as addresses.
//!
//! A publisher or an event source is usually named, not numbered
//! (`http://seedypod.local:3000`), and on a home network the name is the weak
//! part: an mDNS lookup that takes seconds or fails outright, while the
//! machine behind it hasn't moved. On the first box the readings backed off
//! and the events pull timed out on exactly that.
//!
//! So a name that has resolved once is kept. It is used as it stands for
//! [`FRESH`], asked for again after that, and when the lookup then fails or
//! takes longer than [`LOOKUP_TIMEOUT`] the last addresses are used anyway.
//! They are also written beside the history, so the first call after a
//! restart doesn't wait on the resolver either. A machine that really has
//! moved is found at the next lookup that answers.
//!
//! A url with an address in it never comes here: nothing is looked up.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use tokio::time::Instant;

/// How long a resolved name is used without asking again.
const FRESH: Duration = Duration::from_secs(600);
/// How long a lookup may take before the remembered addresses are used instead.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(3);
/// The file beside the history that carries the addresses over a restart.
const FILE: &str = "addresses.json";

type Looking = Pin<Box<dyn Future<Output = io::Result<Vec<IpAddr>>> + Send>>;
type Lookup = dyn Fn(String) -> Looking + Send + Sync;

struct Entry {
    addrs: Vec<IpAddr>,
    /// When the resolver last gave them; `None` for ones read from the file.
    at: Option<Instant>,
}

pub struct Remembered {
    known: Mutex<HashMap<String, Entry>>,
    file: Mutex<Option<PathBuf>>,
    lookup: Box<Lookup>,
}

/// The system's resolver, off the async workers: it blocks.
fn system(name: String) -> Looking {
    Box::pin(async move {
        tokio::task::spawn_blocking(move || {
            Ok((name.as_str(), 0)
                .to_socket_addrs()?
                .map(|addr| addr.ip())
                .collect())
        })
        .await
        .map_err(io::Error::other)?
    })
}

impl Remembered {
    fn new(lookup: Box<Lookup>) -> Self {
        Self {
            known: Mutex::default(),
            file: Mutex::default(),
            lookup,
        }
    }

    /// Keep the addresses in `dir` from now on, and take up what an earlier run left there.
    fn remember_in(&self, dir: &Path) {
        let path = dir.join(FILE);
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(saved) = serde_json::from_str::<HashMap<String, Vec<IpAddr>>>(&text) {
                let mut known = self.known.lock().unwrap();
                for (name, addrs) in saved {
                    if !addrs.is_empty() {
                        known.entry(name).or_insert(Entry { addrs, at: None });
                    }
                }
            }
        }
        *self.file.lock().unwrap() = Some(path);
    }

    fn save(&self) {
        let Some(path) = self.file.lock().unwrap().clone() else {
            return;
        };
        let saved: HashMap<String, Vec<IpAddr>> = {
            let known = self.known.lock().unwrap();
            known
                .iter()
                .map(|(name, e)| (name.clone(), e.addrs.clone()))
                .collect()
        };
        // Only a convenience for the next start: a card that can't be written costs one lookup.
        let written = serde_json::to_string(&saved)
            .map_err(io::Error::other)
            .and_then(|text| std::fs::write(&path, text));
        if let Err(e) = written {
            tracing::debug!(path = %path.display(), error = %e, "couldn't keep the resolved addresses");
        }
    }

    async fn addresses(&self, name: &str) -> io::Result<Vec<IpAddr>> {
        let held = {
            let known = self.known.lock().unwrap();
            known.get(name).map(|e| (e.addrs.clone(), e.at))
        };
        if let Some((addrs, Some(at))) = &held {
            if at.elapsed() < FRESH {
                return Ok(addrs.clone());
            }
        }
        let found = match tokio::time::timeout(LOOKUP_TIMEOUT, (self.lookup)(name.to_owned())).await {
            Ok(Ok(addrs)) if !addrs.is_empty() => Ok(addrs),
            Ok(Ok(_)) => Err(io::Error::new(io::ErrorKind::NotFound, "the name has no address")),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the lookup took too long",
            )),
        };
        match (found, held) {
            (Ok(addrs), held) => {
                let moved = held.as_ref().is_none_or(|(old, _)| *old != addrs);
                self.known.lock().unwrap().insert(
                    name.to_owned(),
                    Entry {
                        addrs: addrs.clone(),
                        at: Some(Instant::now()),
                    },
                );
                if moved {
                    tracing::info!(name, ?addrs, "resolved; remembered for when the resolver is slow");
                    self.save();
                }
                Ok(addrs)
            }
            (Err(e), Some((addrs, _))) => {
                tracing::debug!(name, error = %e, ?addrs, "the lookup failed; using the addresses it gave before");
                Ok(addrs)
            }
            (Err(e), None) => Err(e),
        }
    }
}

pub struct Resolver(Arc<Remembered>);

impl Resolve for Resolver {
    fn resolve(&self, name: Name) -> Resolving {
        let remembered = self.0.clone();
        Box::pin(async move {
            let addrs = remembered.addresses(name.as_str()).await?;
            // The port is the url's; the client sets it.
            Ok(Box::new(addrs.into_iter().map(|ip| SocketAddr::new(ip, 0))) as Addrs)
        })
    }
}

fn shared() -> &'static Arc<Remembered> {
    static SHARED: OnceLock<Arc<Remembered>> = OnceLock::new();
    SHARED.get_or_init(|| Arc::new(Remembered::new(Box::new(system))))
}

/// The resolver every outgoing client of the daemon uses.
pub fn resolver() -> Arc<Resolver> {
    Arc::new(Resolver(shared().clone()))
}

/// Keep resolved addresses in `dir` (the history's directory) across restarts.
pub fn remember_in(dir: &Path) {
    shared().remember_in(dir);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const TOWER: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 2, 177));
    const MOVED: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 2, 178));

    /// A resolver that answers what the test last told it to, and counts the asks.
    fn scripted() -> (Remembered, Arc<Mutex<Option<IpAddr>>>, Arc<AtomicUsize>) {
        let answer = Arc::new(Mutex::new(Some(TOWER)));
        let asked = Arc::new(AtomicUsize::new(0));
        let (a, n) = (answer.clone(), asked.clone());
        let remembered = Remembered::new(Box::new(move |_| {
            n.fetch_add(1, Ordering::SeqCst);
            let now = *a.lock().unwrap();
            Box::pin(async move {
                now.map(|ip| vec![ip])
                    .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Name or service not known"))
            })
        }));
        (remembered, answer, asked)
    }

    #[tokio::test(start_paused = true)]
    async fn a_name_is_asked_for_once_and_then_remembered() {
        let (r, _, asked) = scripted();
        assert_eq!(r.addresses("seedypod.local").await.unwrap(), [TOWER]);
        tokio::time::advance(FRESH - Duration::from_secs(1)).await;
        assert_eq!(r.addresses("seedypod.local").await.unwrap(), [TOWER]);
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_lookup_falls_back_on_the_last_addresses_and_a_new_one_replaces_them() {
        let (r, answer, asked) = scripted();
        r.addresses("seedypod.local").await.unwrap();
        tokio::time::advance(FRESH).await;
        *answer.lock().unwrap() = None;
        assert_eq!(r.addresses("seedypod.local").await.unwrap(), [TOWER]);
        // Not fresh, so the resolver is asked again each time until it answers.
        *answer.lock().unwrap() = Some(MOVED);
        assert_eq!(r.addresses("seedypod.local").await.unwrap(), [MOVED]);
        assert_eq!(asked.load(Ordering::SeqCst), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn a_name_never_resolved_is_an_error() {
        let (r, answer, _) = scripted();
        *answer.lock().unwrap() = None;
        assert!(r.addresses("seedypod.local").await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_lookup_gives_way_to_the_remembered_addresses() {
        let r = Remembered::new(Box::new(|_| {
            Box::pin(async {
                tokio::time::sleep(Duration::from_secs(30)).await;
                Ok(vec![MOVED])
            })
        }));
        r.known.lock().unwrap().insert(
            "seedypod.local".into(),
            Entry {
                addrs: vec![TOWER],
                at: None,
            },
        );
        assert_eq!(r.addresses("seedypod.local").await.unwrap(), [TOWER]);
    }

    #[tokio::test(start_paused = true)]
    async fn addresses_carry_over_a_restart_but_are_asked_for_again() {
        let dir = std::env::temp_dir().join(format!("sensorsd-addresses-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (first, _, _) = scripted();
        first.remember_in(&dir);
        first.addresses("seedypod.local").await.unwrap();

        let (second, answer, asked) = scripted();
        second.remember_in(&dir);
        *answer.lock().unwrap() = None;
        assert_eq!(second.addresses("seedypod.local").await.unwrap(), [TOWER]);
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
