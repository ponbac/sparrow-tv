//! Name lookups for icon hosts, off the runtime's few shared blocking threads.

use std::{
    collections::HashMap,
    io,
    net::{SocketAddr, ToSocketAddrs},
    sync::{Arc, Mutex},
    thread,
};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use tokio::sync::watch;

/// Without a network every lookup can hang, and scrolling keeps asking for new hosts.
const MAX_LOOKUPS: usize = 32;

type Lookup = dyn Fn(&str) -> io::Result<Vec<SocketAddr>> + Send + Sync;

/// A system lookup can hang for many seconds and cannot be cancelled. Each host
/// gets one thread at most: requests join the lookup already running, even when
/// the request that started it is gone. Finished answers are not kept.
pub(crate) struct SharedLookups {
    lookup: Arc<Lookup>,
    running: Arc<Mutex<HashMap<String, watch::Receiver<Vec<SocketAddr>>>>>,
}

impl SharedLookups {
    pub(crate) fn system() -> Self {
        Self::new(|host| Ok((host, 0).to_socket_addrs()?.collect()))
    }

    fn new(lookup: impl Fn(&str) -> io::Result<Vec<SocketAddr>> + Send + Sync + 'static) -> Self {
        Self {
            lookup: Arc::new(lookup),
            running: Arc::default(),
        }
    }

    fn join(&self, host: &str) -> io::Result<watch::Receiver<Vec<SocketAddr>>> {
        let mut running = self.running.lock().unwrap();
        if let Some(answer) = running.get(host) {
            return Ok(answer.clone());
        }
        if running.len() == MAX_LOOKUPS {
            return Err(io::Error::other("too many icon hosts are being looked up"));
        }
        let (send, answer) = watch::channel(Vec::new());
        let lookup = Arc::clone(&self.lookup);
        let shared = Arc::clone(&self.running);
        let name = host.to_owned();
        thread::Builder::new()
            .name("icon-lookup".into())
            .spawn(move || {
                let found = lookup(&name);
                shared.lock().unwrap().remove(&name);
                // A failed lookup closes the channel, which fails every waiter.
                if let Ok(addresses) = found {
                    send.send(addresses).ok();
                }
            })?;
        running.insert(host.to_owned(), answer.clone());
        Ok(answer)
    }
}

impl Resolve for SharedLookups {
    fn resolve(&self, name: Name) -> Resolving {
        let answer = self.join(name.as_str());
        Box::pin(async move {
            let mut answer = answer?;
            answer.changed().await?;
            let addresses = answer.borrow().clone();
            Ok(Box::new(addresses.into_iter()) as Addrs)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
        time::Duration,
    };

    use tokio::time::timeout;

    use super::*;

    const ADDRESS: SocketAddr =
        SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 0);

    #[tokio::test]
    async fn a_hanging_lookup_is_shared_and_blocks_no_other_host() {
        let (release, released) = mpsc::channel::<()>();
        let released = Mutex::new(released);
        let slow_lookups = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&slow_lookups);
        let lookups = SharedLookups::new(move |host| {
            if host == "slow.invalid" {
                count.fetch_add(1, Ordering::Relaxed);
                released.lock().unwrap().recv().ok();
            }
            Ok(vec![ADDRESS])
        });
        let resolve = |host: &str| lookups.resolve(host.parse().unwrap());

        // The first request gives up, as it does when its icon scrolls away.
        let abandoned = timeout(Duration::from_millis(20), resolve("slow.invalid")).await;
        assert!(abandoned.is_err());
        let waiting = [resolve("slow.invalid"), resolve("slow.invalid")];

        let other = timeout(Duration::from_secs(5), resolve("fast.invalid")).await;
        assert_eq!(other.unwrap().unwrap().collect::<Vec<_>>(), [ADDRESS]);

        release.send(()).unwrap();
        for request in waiting {
            let answer = timeout(Duration::from_secs(5), request).await;
            assert_eq!(answer.unwrap().unwrap().collect::<Vec<_>>(), [ADDRESS]);
        }
        assert_eq!(slow_lookups.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn at_the_limit_new_hosts_fail_and_running_ones_are_still_shared() {
        let (release, released) = mpsc::channel::<()>();
        let released = Mutex::new(released);
        let lookups = SharedLookups::new(move |_| {
            released.lock().unwrap().recv().ok();
            Ok(vec![ADDRESS])
        });
        let resolve = |host: usize| lookups.resolve(format!("{host}.invalid").parse().unwrap());
        let first = resolve(0);
        let _others: Vec<_> = (1..MAX_LOOKUPS).map(resolve).collect();

        assert!(resolve(MAX_LOOKUPS).await.is_err());
        let shared = resolve(0);
        drop(release);
        assert!(first.await.is_ok());
        assert!(shared.await.is_ok());
    }

    #[tokio::test]
    async fn a_failed_lookup_fails_its_request_and_the_next_one_tries_again() {
        let calls = AtomicUsize::new(0);
        let lookups = SharedLookups::new(move |_| match calls.fetch_add(1, Ordering::Relaxed) {
            0 => Err(io::ErrorKind::NotFound.into()),
            _ => Ok(vec![ADDRESS]),
        });
        assert!(
            lookups
                .resolve("host.invalid".parse().unwrap())
                .await
                .is_err()
        );
        assert!(
            lookups
                .resolve("host.invalid".parse().unwrap())
                .await
                .is_ok()
        );
    }
}
