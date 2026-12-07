use std::time::Instant;

use sparrow_installed_catalog::{
    DeviceId, HubPosition, HubSettings, HubSync, SharingId, StoredHub, WatchRecordId,
};

use crate::{HubCheck, HubError, HubPermit, HubRevision, HubSharingStatus, upload::UploadPermit};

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
    /// names the upload permit, so a pass asked under another consent
    /// is not this one's.
    consents: u64,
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
    /// when its settings differ from the saved ones.
    pub(crate) fn replace(&mut self, stored: Option<StoredHub>, check: Checked) {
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
        self.follow_consent();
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
        self.replace(stored, Checked::Not);
        if let Some(sharing) = &mut self.sharing {
            sharing.through = through;
        }
    }

    /// Starts sharing anew, with nothing accounted for, when the saved
    /// record holds a consent other than the one followed, and ends it
    /// with the consent.
    fn follow_consent(&mut self) {
        let consent = self.stored().and_then(StoredHub::consent);
        if self.sharing.as_ref().map(|sharing| &sharing.consent) == consent {
            return;
        }
        self.sharing = consent.cloned().map(|consent| {
            self.consents += 1;
            Sharing {
                consent,
                through: None,
                sent_at: None,
                failed: None,
            }
        });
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
    /// the device's id is kept. Whether a pass may run now is the
    /// model's to say.
    pub(crate) fn consented_permit(&self) -> Option<UploadPermit> {
        self.sharing.as_ref()?;
        self.device.as_ref()?;
        Some(UploadPermit {
            hub: self.permit()?,
            consent: self.consents,
        })
    }

    /// How sharing stands, while it is on. Its reason is its own: why
    /// the last pass failed, or a refused token, which pauses sending
    /// until a check succeeds whatever a later check found.
    /// [`crate::HubState::sharing`] hides it behind the failure the
    /// status line shows.
    pub(crate) fn sharing_status(&self) -> Option<HubSharingStatus> {
        let sharing = self.sharing.as_ref()?;
        let reason = if self.refused {
            Some(HubError::Refused)
        } else {
            sharing.failed
        };
        Some(HubSharingStatus {
            sent_at: sharing.sent_at,
            failed: reason,
            accounted: sharing.through.is_some(),
            device_unknown: self.device.is_none(),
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
