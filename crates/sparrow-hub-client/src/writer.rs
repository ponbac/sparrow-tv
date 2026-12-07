//! The writer of what was received through the Hub: the one task that
//! writes the file beside the settings record that holds the viewings
//! received and where reading stands.
//!
//! State is accepted into the model under its lock: a page, a clear, a
//! consent that changed, the read at start-up. Each acceptance that changes
//! what the file should hold asks for a write, and the writer writes what
//! the model holds when the write begins: the latest state, never one taken
//! before something accepted later. So a page accepted before a clear can
//! never be written after it, and pages accepted while a write is under way
//! cost one more write, not one each. The writer makes no request and waits
//! on none, so a clear that waits for it never waits for the network; the
//! worker could not be it, since it may be inside a check.

use std::sync::Arc;

use std::time::Instant;

use sparrow_core::ReceivedViewing;
use sparrow_installed_catalog::{
    Durability, HubCursor, HubReceived, HubSettingsUnavailable, ReceivedFile,
};
use tokio::sync::{oneshot, watch};

use crate::{Model, Shared, worker::Store};

/// How the writes stand. Each is numbered by the acceptance it was asked
/// for after; a write covers every number up to its own.
pub(crate) struct ReceivedWrites {
    file: File,
    /// The last write asked for.
    wanted: u64,
    /// The last write kept durably: the file holds what the model held
    /// then, once it is [`File::Read`].
    written: u64,
    /// The last write that was not kept durably, until one is. It is
    /// tried again once another write is asked for, and at the next start.
    failed: u64,
    /// Clears waiting on the write that covers their number: whether it
    /// was kept durably.
    waiters: Vec<(u64, oneshot::Sender<bool>)>,
    /// Wakes the writer, until it has ended.
    wake: Option<watch::Sender<()>>,
}

/// What this run knows of the file.
enum File {
    /// It is being read at start-up, so what it should hold is not known
    /// yet. `cleared` once a clear was pressed meanwhile: then the read
    /// takes its position and none of its viewings.
    Reading { cleared: bool },
    /// What it should hold is what the model holds: once the writes asked
    /// for are made, it does. A file the read at start-up could not use is
    /// here too, with a write asked for that replaces or removes it, and so
    /// is one it could not read with sharing off, which goes.
    Read,
    /// The settings could not be read, so neither was the file, and what
    /// it should hold is not known: a clear forgets its viewings where
    /// they are, keeping its consent and where reading stands, until a
    /// Save or Remove replaces the saved record, and the file follows the
    /// model from then.
    Unread,
    /// The settings were read and the file, with sharing on, could not
    /// be: it may hold where reading stands under the consent in force.
    /// Nothing is sent or read (see [`crate::HubSharingStatus::device_unknown`])
    /// and nothing written over it; a clear forgets its viewings where they
    /// are, until the consent changes and the file follows the model.
    Unreadable,
}

/// A write the writer makes.
enum ReceivedWrite {
    /// The file holds this from now.
    Save(HubReceived),
    /// There is no file.
    Remove,
    /// The file, unread, keeps its consent and position and no viewing.
    ForgetViewings,
}

impl ReceivedWrites {
    pub(crate) const fn new(wake: watch::Sender<()>) -> Self {
        Self {
            file: File::Reading { cleared: false },
            wanted: 0,
            written: 0,
            failed: 0,
            waiters: Vec::new(),
            wake: Some(wake),
        }
    }
}

impl Model {
    /// Asks for a write of what the model holds when it begins.
    pub(crate) fn want_received_write(&mut self) {
        self.received_writes.wanted += 1;
        self.wake_writer();
    }

    fn wake_writer(&self) {
        if let Some(wake) = &self.received_writes.wake {
            wake.send_replace(());
        }
    }

    /// The read at start-up has ended, beside settings just loaded:
    /// `None` when they could not be read, so neither was the file. From
    /// here the writer writes.
    pub(crate) fn received_loaded(
        &mut self,
        read: Option<Result<ReceivedFile, HubSettingsUnavailable>>,
    ) {
        let File::Reading { cleared } = self.received_writes.file else {
            return;
        };
        // A clear pressed meanwhile already asked for a write.
        self.received_writes.file = match read {
            None => File::Unread,
            Some(Ok(ReceivedFile::Kept(file)))
                if self.settings.consent() == Some(file.sharing()) =>
            {
                self.settings.received_loaded(file, cleared);
                File::Read
            }
            Some(Ok(ReceivedFile::Absent)) => File::Read,
            // Kept under a consent that went, as when a stop came between
            // a change of consent and the removal it asked for, or not what
            // a save writes: it is replaced, or removed, and what it held
            // is received again from the start.
            Some(Ok(ReceivedFile::Kept(_) | ReceivedFile::Unusable)) => {
                self.want_received_write();
                File::Read
            }
            Some(Err(_)) => {
                log::warn!("What was received through the Hub could not be read");
                if self.settings.received_unreadable() {
                    File::Unreadable
                } else {
                    self.want_received_write();
                    File::Read
                }
            }
        };
        self.wake_writer();
    }

    /// A Save or Remove replaced the saved record: `consent_changed` when
    /// it changed the consent, and with it what the file should hold. A
    /// file still unread follows the record from here, so it is written
    /// too, whatever consent it was kept under; one that could not be read
    /// follows it once the consent it may hold a position under goes.
    pub(crate) fn received_record_replaced(&mut self, consent_changed: bool) {
        let follows = match self.received_writes.file {
            File::Unread => true,
            File::Unreadable => consent_changed,
            File::Reading { .. } | File::Read => false,
        };
        if follows {
            self.received_writes.file = File::Read;
        }
        if consent_changed || follows {
            self.want_received_write();
        }
    }

    /// A page was read up to `cursor`, at `now`, with `received`: the file
    /// is written when what it should hold changed.
    pub(crate) fn page_read(
        &mut self,
        cursor: HubCursor,
        received: Vec<ReceivedViewing>,
        now: Instant,
    ) {
        if self.settings.page_read(cursor, received, now) {
            self.want_received_write();
        }
    }

    /// The Hub no longer knows where reading stands: it is forgotten, and
    /// the file written when that changed what it should hold.
    pub(crate) fn forget_read_position(&mut self) {
        if self.settings.forget_read_position() {
            self.want_received_write();
        }
    }

    /// A clear of Watch History forgets what was received, keeping where
    /// reading stands. What resolves once that is on disk: true when it
    /// was kept durably. `None` when the file is known to hold what the
    /// model holds, which has nothing to forget.
    pub(crate) fn clear_received(&mut self) -> Option<oneshot::Receiver<bool>> {
        let forgot = self.settings.clear_received();
        let writes = &mut self.received_writes;
        match &mut writes.file {
            File::Reading { cleared } => *cleared = true,
            File::Read if !forgot && writes.wanted == writes.written => return None,
            File::Read | File::Unread | File::Unreadable => {}
        }
        self.want_received_write();
        let writes = &mut self.received_writes;
        let (waiter, written) = oneshot::channel();
        // With the writer gone, the waiter drops at once: the clear fails.
        if writes.wake.is_some() {
            writes.waiters.push((writes.wanted, waiter));
        }
        Some(written)
    }

    /// The write the writer should make now, and its number: `None` while
    /// none is asked for since the last one made.
    fn received_job(&self) -> Option<(u64, ReceivedWrite)> {
        let writes = &self.received_writes;
        (writes.wanted > writes.written.max(writes.failed)).then(|| {
            let write = match (&writes.file, self.settings.received_file()) {
                (File::Unread | File::Unreadable, _) => ReceivedWrite::ForgetViewings,
                (_, Some(file)) => ReceivedWrite::Save(file),
                (_, None) => ReceivedWrite::Remove,
            };
            (writes.wanted, write)
        })
    }

    /// The write numbered `number` ended with `result`.
    fn received_written(
        &mut self,
        number: u64,
        result: Result<Durability, HubSettingsUnavailable>,
    ) {
        let kept = result == Ok(Durability::Durable);
        let writes = &mut self.received_writes;
        if kept {
            writes.written = number;
        } else {
            // Once, until a write is kept again: the file is the same
            // file, and the disk says no more by being asked again.
            if writes.failed <= writes.written {
                log::warn!("What was received through the Hub could not be kept");
            }
            writes.failed = number;
        }
        let (done, waiting) = std::mem::take(&mut writes.waiters)
            .into_iter()
            .partition::<Vec<_>, _>(|(waiting, _)| *waiting <= number);
        writes.waiters = waiting;
        for (_, waiter) in done {
            let _ = waiter.send(kept);
        }
    }

    /// Resolves once the writes asked for so far are made, kept or not.
    #[cfg(test)]
    pub(crate) fn writes_made(&mut self) -> oneshot::Receiver<bool> {
        let writes = &mut self.received_writes;
        let (waiter, written) = oneshot::channel();
        if writes.wanted > writes.written.max(writes.failed) {
            writes.waiters.push((writes.wanted, waiter));
        } else {
            let _ = waiter.send(writes.wanted == writes.written);
        }
        written
    }

    /// The worker has ended: the writer makes what was asked for and ends.
    pub(crate) fn writer_ends(&mut self) {
        self.received_writes.wake = None;
    }
}

/// Ends the writer's part in the model however it ends, even unpolled, as
/// when its runtime stops first: no clear waits on it from then on. Made
/// before the writer is spawned, and moved into it.
pub(crate) struct WriterPart(Arc<Shared>);

impl WriterPart {
    pub(crate) const fn new(shared: Arc<Shared>) -> Self {
        Self(shared)
    }
}

impl Drop for WriterPart {
    fn drop(&mut self) {
        let mut model = self.0.model();
        model.received_writes.wake = None;
        model.received_writes.waiters.clear();
    }
}

/// The writer. It runs on the catalog's runtime, holding the store, and
/// ends once the worker has ended and every write asked for is made.
pub(crate) async fn run(part: WriterPart, store: Arc<dyn Store>, mut woken: watch::Receiver<()>) {
    let shared = &part.0;
    // What the file should hold is not known until it is read.
    while matches!(shared.model().received_writes.file, File::Reading { .. }) {
        if woken.changed().await.is_err() {
            return;
        }
    }
    loop {
        // Marked seen before the model is read, so a write asked for after
        // the read wakes this again.
        woken.borrow_and_update();
        let job = shared.model().received_job();
        let Some((number, write)) = job else {
            if woken.changed().await.is_err() {
                return;
            }
            continue;
        };
        let result = match write {
            ReceivedWrite::Save(file) => store.save_received(file).await,
            ReceivedWrite::Remove => store.remove_received().await,
            ReceivedWrite::ForgetViewings => store.forget_received_viewings().await,
        };
        shared.model().received_written(number, result);
    }
}
