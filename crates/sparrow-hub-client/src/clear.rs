//! A clear of Watch History: the guard that holds uploads and reads back
//! while it runs, and what forgets the viewings received through the
//! Hub, by the Hub's writer or, in a run whose Hub did not start, here.

use std::{
    fmt::{self, Debug, Formatter},
    future::Future,
    sync::Arc,
};

use sparrow_installed_catalog::{Durability, InstalledCatalog};
use tokio::sync::oneshot;

use crate::{Hub, Shared};

/// A clear of Watch History under way, from [`Hub::clearing`] until it
/// drops: no upload pass or read runs meanwhile.
pub struct HistoryClear {
    shared: Arc<Shared>,
    /// Resolves once the viewings received are forgotten on disk too.
    received: Option<oneshot::Receiver<bool>>,
}

impl HistoryClear {
    /// Whether the viewings received through the Hub were forgotten on
    /// disk, durably: the file beside the settings record was written
    /// without them, or is known to hold none. Never waits for the
    /// network: only for the writer of that file, which makes no request.
    /// The clear holds until this resolves.
    pub async fn received_forgotten(mut self) -> bool {
        match self.received.take() {
            Some(written) => written.await.unwrap_or(false),
            None => true,
        }
    }
}

impl Debug for HistoryClear {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("HistoryClear")
    }
}

impl Drop for HistoryClear {
    fn drop(&mut self) {
        let mut model = self.shared.model();
        model.clearing -= 1;
        self.shared.publish(&model);
    }
}

/// What [`Hub::start`] gives instead of a Hub in a run whose Hub did not
/// start. Nothing owns what an earlier run received through the Hub then,
/// so a clear of Watch History forgets it through this. Only a failed
/// start makes one, so it never writes beside a Hub's writer.
pub struct NoHub {
    catalog: Arc<InstalledCatalog>,
}

impl NoHub {
    pub(crate) const fn new(catalog: Arc<InstalledCatalog>) -> Self {
        Self { catalog }
    }

    /// A run that decides it has no Hub.
    #[cfg(feature = "test-support")]
    pub const fn for_tests(catalog: Arc<InstalledCatalog>) -> Self {
        Self::new(catalog)
    }

    /// What a clear of Watch History does with what an earlier run
    /// received, as a Hub's clear would: its viewings are forgotten on
    /// disk and its consent and where reading stands kept, so they are not
    /// read again. Whether that is durable, or there was nothing to forget.
    /// Never waits for the network.
    pub fn received_forgotten(&self) -> impl Future<Output = bool> + Send + 'static {
        let catalog = Arc::clone(&self.catalog);
        async move {
            #[expect(
                clippy::disallowed_methods,
                reason = "with no Hub in this run, nothing else writes the file"
            )]
            let forgotten = catalog.forget_hub_received_viewings().await;
            forgotten == Ok(Durability::Durable)
        }
    }
}

impl Debug for NoHub {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("NoHub")
    }
}

impl Hub {
    /// A clear of Watch History begins: an upload pass or a read running
    /// ends at once, and none runs until the returned guard drops, which
    /// the clear holds from the press that confirms it until it has
    /// finished. The viewings received through the Hub leave Home at once
    /// and are forgotten on disk too, where reading stands is kept, so they
    /// are not read again; [`HistoryClear::received_forgotten`] says when
    /// that is written. Never waits: it takes only the model's lock, which
    /// no request holds across I/O. A batch already dispatched may still
    /// reach the Hub, and a page under way is read again later.
    pub fn clearing(&self) -> HistoryClear {
        let mut model = self.sides.shared.model();
        model.clearing += 1;
        model.end_stale_requests();
        let received = model.clear_received();
        self.sides.shared.publish(&model);
        HistoryClear {
            shared: Arc::clone(&self.sides.shared),
            received,
        }
    }
}
