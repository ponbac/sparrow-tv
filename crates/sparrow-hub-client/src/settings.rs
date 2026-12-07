use std::time::Instant;

use sparrow_core::ReceivedViewing;
use sparrow_installed_catalog::{
    DeviceId, HubCursor, HubPosition, HubReceived, HubSettings, HubSync, ReceivedViewings,
    SharingId, StoredHub, WatchRecordId,
};

use crate::{
    HubCheck, HubError, HubPermit, HubReceivedViewings, HubRevision, HubSharingStatus,
    upload::HistoryPermit,
};

pub(crate) enum Setup {
    Loading,
    Off,
    Saved {
        stored: StoredHub,
        check: HubCheck,
        last_contact: Option<Instant>,
    },
}

/// How the settings a record replaces with stand checked.
#[derive(Clone, Copy)]
pub(crate) enum Checked {
    /// A check of them succeeded then.
    At(Instant),
    /// Not checked by this change: the last check of these same
    /// settings stands, and other settings are unchecked.
    Not,
}

/// When a check began, as far as refusals go: a success it brings back
/// clears a refusal only if none came since. Only [`Settings`] makes
/// one.
#[derive(Clone, Copy)]
pub(crate) struct CheckBegan(u64);

/// The saved settings record, its last check and its revision, and
/// how sharing under its consent stands in this run. Only the methods
/// here change them.
pub(crate) struct Settings {
    setup: Setup,
    revision: u64,
    /// The Hub refused the saved token, to a check or to a request
    /// beside them. Only different settings or a check that began
    /// after the refusal and succeeded clear it; a check that fails
    /// otherwise leaves it.
    refused: bool,
    /// How many refusals this run has had, so a check can tell whether
    /// one came after it began.
    refusals: u64,
    /// How many refusals a check that succeeded cleared. With the
    /// revision it names the permit, so leave given again for the same
    /// settings is a new permit.
    cleared: u64,
    /// This device's id on a Hub, once it is kept on disk, and only
    /// then: nothing is sent under an id a restart could lose.
    device: Option<DeviceId>,
    /// Sharing under the consent in the saved record: present exactly
    /// while the record holds one.
    sharing: Option<Sharing>,
    /// How many consents this run has followed. With the permit it
    /// names the history permit, so a request asked under another
    /// consent is not this one's.
    consents: u64,
    /// How many times received viewings were taken away in this run:
    /// with a consent that changed, or by a clear. Home applies such a
    /// change at once, and stages one that only adds.
    forgotten: u64,
}

/// Sharing under one consent, in this run.
struct Sharing {
    consent: SharingId,
    /// The last record of this device's Watch History, in append order,
    /// that the Hub has accounted for under this consent.
    through: Option<WatchRecordId>,
    /// When an upload last succeeded, in this run.
    sent_at: Option<Instant>,
    /// Why the last pass failed, until one ends without failing.
    failed: Option<HubError>,
    /// What was received from the owner's other devices under this
    /// consent.
    received: Received,
}

/// The viewings received under one consent, and how reading the Hub's
/// Watch History stands. `after` and `viewings` are what the file beside
/// the settings record holds.
#[derive(Default)]
struct Received {
    /// Where reading stands: every record at or before it has been read.
    after: Option<HubCursor>,
    viewings: ReceivedViewings,
    /// The positions the read pass under way began at and moved to: a
    /// page that would move to one of them again goes round in a cycle.
    /// Each pass starts it again, from where it begins, which is also what
    /// bounds it: a pass reads at most [`crate::pace::READ_PASS_PAGES`].
    pass: Vec<HubCursor>,
    /// When a page was last accepted, in this run.
    read_at: Option<Instant>,
    /// Why the last page failed, until one is accepted.
    failed: Option<HubError>,
    /// The file could not be read at start-up, so it may hold where
    /// reading stands: nothing is sent or read under this consent in this
    /// run.
    unread: bool,
}

impl Settings {
    pub(crate) const LOADING: Self = Self {
        setup: Setup::Loading,
        revision: 0,
        refused: false,
        refusals: 0,
        cleared: 0,
        device: None,
        sharing: None,
        consents: 0,
        forgotten: 0,
    };

    pub(crate) const fn setup(&self) -> &Setup {
        &self.setup
    }

    pub(crate) const fn revision(&self) -> HubRevision {
        HubRevision(self.revision)
    }

    /// Whether `shown` describes the settings saved now.
    pub(crate) const fn showed(&self, shown: HubRevision) -> bool {
        shown.0 == self.revision
    }

    /// The saved settings record.
    pub(crate) const fn stored(&self) -> Option<&StoredHub> {
        match &self.setup {
            Setup::Saved { stored, .. } => Some(stored),
            Setup::Loading | Setup::Off => None,
        }
    }

    pub(crate) fn saved_settings(&self) -> Option<&HubSettings> {
        self.stored().map(StoredHub::settings)
    }

    /// The one place the saved record changes. The revision advances
    /// when its settings differ from the saved ones. Whether the consent
    /// changed, and with it what was received.
    #[must_use = "true asks for a write of the received file: call it through `Model`, which asks"]
    pub(crate) fn replace(&mut self, stored: Option<StoredHub>, check: Checked) -> bool {
        let kept = match (&self.setup, &stored) {
            (
                Setup::Saved {
                    stored: saved,
                    check,
                    last_contact,
                },
                Some(stored),
            ) if saved.settings() == stored.settings() => Some((*check, *last_contact)),
            (Setup::Off, None) => Some((HubCheck::Unchecked, None)),
            _ => None,
        };
        if kept.is_none() {
            self.revision += 1;
            self.refused = false;
        }
        self.setup = match stored {
            Some(stored) => {
                let (check, last_contact) = match (check, kept) {
                    (Checked::At(answered), _) => (HubCheck::Connected, Some(answered)),
                    (Checked::Not, Some(kept)) => kept,
                    (Checked::Not, None) => (HubCheck::Unchecked, None),
                };
                Setup::Saved {
                    stored,
                    check,
                    last_contact,
                }
            }
            None => Setup::Off,
        };
        self.follow_consent()
    }

    /// The record read at start-up, with what is kept beside it: the
    /// device's id, when it is kept, and how far the Hub accounted for
    /// this device's records, which counts only under the consent it
    /// was made under.
    pub(crate) fn load(
        &mut self,
        stored: Option<StoredHub>,
        device: Option<DeviceId>,
        position: Option<&HubPosition>,
    ) {
        self.device = device;
        let consent = stored.as_ref().and_then(StoredHub::consent);
        let through = position
            .zip(consent)
            .and_then(|(position, consent)| position.under(consent).cloned());
        // What is kept beside the record is read and followed apart:
        // see `Model::received_loaded`.
        let _ = self.replace(stored, Checked::Not);
        if let Some(sharing) = &mut self.sharing {
            sharing.through = through;
        }
    }

    /// Starts sharing anew, with nothing accounted for and nothing
    /// received, when the saved record holds a consent other than the one
    /// followed, and ends it with the consent. Whether it changed.
    fn follow_consent(&mut self) -> bool {
        let consent = self.stored().and_then(StoredHub::consent).cloned();
        if self.consent() == consent.as_ref() {
            return false;
        }
        self.forgotten += 1;
        self.sharing = consent.map(|consent| {
            self.consents += 1;
            Sharing {
                consent,
                through: None,
                sent_at: None,
                failed: None,
                received: Received::default(),
            }
        });
        true
    }

    /// The consent in the saved record.
    pub(crate) fn consent(&self) -> Option<&SharingId> {
        self.sharing.as_ref().map(|sharing| &sharing.consent)
    }

    /// The device's id, once it is kept on disk.
    pub(crate) const fn device(&self) -> Option<&DeviceId> {
        self.device.as_ref()
    }

    /// The device's id is kept on disk.
    pub(crate) fn device_kept(&mut self, device: DeviceId) {
        self.device = Some(device);
    }

    /// The settings of a check beginning now, as refusals go.
    pub(crate) const fn check_begins(&self) -> CheckBegan {
        CheckBegan(self.refusals)
    }

    /// Records a check of the saved settings, which began at `began`.
    /// It cannot change them. A success from a check that began before
    /// the latest refusal is no news about the token now, and changes
    /// nothing. What it established: when the Hub answered, or why it
    /// failed; `None` for a success that changed nothing.
    pub(crate) fn record_check(
        &mut self,
        result: Result<(), HubError>,
        answered: Instant,
        began: CheckBegan,
    ) -> Option<Result<Instant, HubError>> {
        match result {
            Ok(()) if began.0 != self.refusals => None,
            Ok(()) => {
                let Setup::Saved {
                    check,
                    last_contact,
                    ..
                } = &mut self.setup
                else {
                    return None;
                };
                *check = HubCheck::Connected;
                *last_contact = Some(answered);
                if self.refused {
                    self.refused = false;
                    self.cleared += 1;
                }
                Some(Ok(answered))
            }
            Err(HubError::Refused) => {
                self.refusal();
                Some(Err(HubError::Refused))
            }
            Err(error) => {
                if let Setup::Saved { check, .. } = &mut self.setup {
                    *check = HubCheck::Failed(error);
                }
                Some(Err(error))
            }
        }
    }

    /// The Hub refused the saved token, to a check or to a request
    /// beside them, which marks it refused as a check would.
    pub(crate) fn refusal(&mut self) {
        if let Setup::Saved { check, .. } = &mut self.setup {
            *check = HubCheck::Failed(HubError::Refused);
            self.refused = true;
            self.refusals += 1;
        }
    }

    /// Whether a check of the saved settings succeeded in this run.
    pub(crate) const fn contacted(&self) -> bool {
        matches!(
            self.setup,
            Setup::Saved {
                last_contact: Some(_),
                ..
            }
        )
    }

    /// Leave to ask the saved Hub about Events: a Hub is saved and has
    /// not refused its token. It is the same while those facts hold,
    /// whatever else happens, a Save that fails or saves these same
    /// settings included.
    pub(crate) fn permit(&self) -> Option<HubPermit> {
        self.saved_settings().filter(|_| !self.refused)?;
        Some(HubPermit {
            revision: self.revision(),
            cleared: self.cleared,
        })
    }

    /// The permit, under the consent in force, while sharing is on and
    /// the device's id is kept. Whether a request may run now is the
    /// model's to say.
    pub(crate) fn consented_permit(&self) -> Option<HistoryPermit> {
        self.sharing
            .as_ref()
            .filter(|sharing| !sharing.received.unread)?;
        self.device.as_ref()?;
        Some(HistoryPermit {
            hub: self.permit()?,
            consent: self.consents,
        })
    }

    /// How sharing stands, while it is on. Its reason is its own: why
    /// the last pass or page failed, or a refused token, which pauses
    /// sending and receiving until a check succeeds whatever a later check
    /// found. [`crate::HubState::sharing`] hides it behind the failure the
    /// status line shows.
    pub(crate) fn sharing_status(&self) -> Option<HubSharingStatus> {
        let sharing = self.sharing.as_ref()?;
        let reason = if self.refused {
            Some(HubError::Refused)
        } else {
            sharing.failed.or(sharing.received.failed)
        };
        Some(HubSharingStatus {
            sent_at: sharing.sent_at,
            read_at: sharing.received.read_at,
            failed: reason,
            accounted: sharing.through.is_some(),
            device_unknown: self.device.is_none() || sharing.received.unread,
        })
    }

    /// Where the Hub's account of this device's records ends, and the
    /// device's id, while sharing is on.
    pub(crate) fn upload_position(&self) -> Option<(Option<WatchRecordId>, DeviceId)> {
        let sharing = self.sharing.as_ref()?;
        Some((sharing.through.clone(), self.device.clone()?))
    }

    /// The Hub accounted for every record up to `through`, at `now`.
    pub(crate) fn uploaded(&mut self, through: WatchRecordId, now: Instant) {
        if let Some(sharing) = &mut self.sharing {
            sharing.through = Some(through);
            sharing.sent_at = Some(now);
        }
    }

    /// Records that the Hub accounted for every record up to `through`
    /// without any being sent: each was one this device refuses to
    /// share.
    pub(crate) fn passed(&mut self, through: WatchRecordId) {
        if let Some(sharing) = &mut self.sharing {
            sharing.through = Some(through);
        }
    }

    /// How the last pass ended: `None`, without failing.
    pub(crate) fn pass_ended(&mut self, failed: Option<HubError>) {
        if let Some(sharing) = &mut self.sharing {
            sharing.failed = failed;
        }
    }

    /// The viewings received under the consent in force, as Home ranks
    /// from them, while sharing is on.
    pub(crate) fn received(&self) -> Option<HubReceivedViewings> {
        let sharing = self.sharing.as_ref()?;
        Some(HubReceivedViewings {
            forgotten: self.forgotten,
            viewings: sharing.received.viewings.shared().clone(),
        })
    }

    /// What was kept from an earlier run under the consent in force, read
    /// at start-up: its position, and its viewings unless a clear began
    /// while it was being read.
    pub(crate) fn received_loaded(&mut self, file: HubReceived, cleared: bool) {
        if let Some(sharing) = &mut self.sharing {
            let (after, viewings) = file.into_parts();
            sharing.received.after = after;
            if !cleared {
                sharing.received.viewings = viewings;
            }
        }
    }

    /// The file of what was received could not be read at start-up: while
    /// sharing is on under this consent, nothing is sent or read in this
    /// run, as if the device's id were unknown. Whether sharing is on.
    pub(crate) fn received_unreadable(&mut self) -> bool {
        let Some(sharing) = &mut self.sharing else {
            return false;
        };
        sharing.received.unread = true;
        true
    }

    /// Starts a page: where reading the Hub's Watch History stands, and
    /// the device's id, whose own records are passed over, while sharing
    /// is on. The `first` page of a pass starts the pass there.
    pub(crate) fn start_page(&mut self, first: bool) -> Option<(Option<HubCursor>, DeviceId)> {
        let device = self.device.clone()?;
        let received = &mut self.sharing.as_mut()?.received;
        if first {
            received.pass = received.after.iter().cloned().collect();
        }
        Some((received.after.clone(), device))
    }

    /// Whether this pass began at or moved to `cursor` already.
    pub(crate) fn read_before(&self, cursor: &HubCursor) -> bool {
        (self.sharing.as_ref()).is_some_and(|sharing| sharing.received.pass.contains(cursor))
    }

    /// A page was read up to `cursor`, at `now`, and `received` came with
    /// it: they are kept, but for the ids already kept. Whether what the
    /// file holds changed.
    #[must_use = "true asks for a write of the received file: call it through `Model`, which asks"]
    pub(crate) fn page_read(
        &mut self,
        cursor: HubCursor,
        received: Vec<ReceivedViewing>,
        now: Instant,
    ) -> bool {
        let Some(sharing) = &mut self.sharing else {
            return false;
        };
        let received_here = &mut sharing.received;
        let kept = received_here.viewings.keep(received);
        let moved = received_here.after.as_ref() != Some(&cursor);
        if moved {
            received_here.pass.push(cursor.clone());
        }
        received_here.after = Some(cursor);
        received_here.read_at = Some(now);
        received_here.failed = None;
        kept || moved
    }

    /// The Hub no longer knows where reading stands: it starts over, and
    /// the pass with it. Whether what the file holds changed.
    #[must_use = "true asks for a write of the received file: call it through `Model`, which asks"]
    pub(crate) fn forget_read_position(&mut self) -> bool {
        let Some(sharing) = &mut self.sharing else {
            return false;
        };
        sharing.received.pass.clear();
        sharing.received.after.take().is_some()
    }

    /// Why the last page failed.
    pub(crate) fn read_failed(&mut self, error: HubError) {
        if let Some(sharing) = &mut self.sharing {
            sharing.received.failed = Some(error);
        }
    }

    /// A clear of Watch History forgets the viewings received, and keeps
    /// where reading stands, so they are not read again. Whether there were
    /// any.
    #[must_use = "true asks for a write of the received file: call it through `Model`, which asks"]
    pub(crate) fn clear_received(&mut self) -> bool {
        let Some(sharing) = &mut self.sharing else {
            return false;
        };
        if sharing.received.viewings.is_empty() {
            return false;
        }
        sharing.received.viewings = ReceivedViewings::default();
        self.forgotten += 1;
        true
    }

    /// What the file beside the settings record should hold: what was
    /// received under the consent in force, or no file at all while sharing
    /// is off or nothing is kept.
    pub(crate) fn received_file(&self) -> Option<HubReceived> {
        let sharing = self.sharing.as_ref()?;
        let received = &sharing.received;
        (received.after.is_some() || !received.viewings.is_empty()).then(|| {
            HubReceived::new(
                sharing.consent.clone(),
                received.after.clone(),
                received.viewings.clone(),
            )
        })
    }

    /// When a check of the saved settings last succeeded, in this run.
    pub(crate) const fn last_contact(&self) -> Option<Instant> {
        match self.setup {
            Setup::Saved { last_contact, .. } => last_contact,
            Setup::Loading | Setup::Off => None,
        }
    }

    /// What is kept beside the record: the device's id, and the Hub's
    /// account under the consent in force. Written only once the id is
    /// kept, so it never writes over one it could not read.
    pub(crate) fn sync(&self) -> Option<HubSync> {
        let device = self.device.clone()?;
        Some(HubSync::new(
            device,
            self.sharing.as_ref().and_then(|sharing| {
                Some(HubPosition::new(
                    sharing.consent.clone(),
                    sharing.through.clone()?,
                ))
            }),
        ))
    }
}
