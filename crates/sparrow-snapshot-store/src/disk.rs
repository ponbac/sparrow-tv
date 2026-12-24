use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

#[cfg(test)]
use std::sync::atomic::AtomicUsize;

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

use chrono::{DateTime, Utc};
use sparrow_core::SnapshotRecoveryReason;
use zstd::stream::{read::Decoder, write::Encoder};

#[cfg(unix)]
use crate::InstanceLock;
use crate::{
    layout::{DiskKind, Layout, MAX_MANIFEST_BYTES, MAX_POINTER_BYTES, Slot, is_transient_name},
    manifest::{
        DiskMetadata, DiskPointer, DiskSource, DiskValidators, ManifestError, PayloadFormat,
        StoredManifest, decode_manifest, decode_pointer, encode_manifest, encode_pointer,
    },
};

const FIRST_TRANSIENT_TOKEN: u64 = 1_024;
const IO_BUFFER_BYTES: usize = 256 * 1024;
const ZSTD_LEVEL: i32 = 3;
/// The window [`ZSTD_LEVEL`] writes. A damaged frame header must not make a
/// 32-bit device allocate more.
const ZSTD_WINDOW_LOG_MAX: u32 = 21;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DiskError {
    Unavailable,
    Capacity,
    Corrupt,
    UnsafeLayout,
    Busy,
    Cancelled,
}

#[derive(Clone)]
pub(crate) struct DiskCandidate {
    pub(crate) slot: Slot,
    pub(crate) metadata: DiskMetadata,
    pub(crate) requires_adoption: bool,
    pub(crate) observed_pointer_epoch: u64,
}

pub(crate) struct DiskScan {
    pub(crate) candidates: Vec<DiskCandidate>,
    pub(crate) diagnostics: Vec<SnapshotRecoveryReason>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FileOperation {
    CreateStage,
    AppendStage,
    SyncPayload,
    WriteManifest,
    SyncManifest,
    InstallPayload,
    InstallManifest,
    SyncPreparedDirectory,
    WritePointer,
    SyncPointer,
    ActivatePointer,
    SyncActivatedDirectory,
    WriteAdoptPointer,
    SyncAdoptPointer,
    AdoptPointer,
    SyncAdoptedDirectory,
    WriteRevalidation,
    SyncRevalidation,
    InstallRevalidation,
    SyncRevalidatedDirectory,
    ReadDiscardPointer,
}

pub(crate) trait FaultInjector: Send + Sync {
    fn check(&self, operation: FileOperation) -> io::Result<()>;
}

struct NoFaults;

impl FaultInjector for NoFaults {
    fn check(&self, _operation: FileOperation) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) struct DiskStore {
    layout: Layout,
    next_token: AtomicU64,
    pointer_epochs: [AtomicU64; 2],
    registry: Mutex<HashMap<u64, StageRecord>>,
    stage_writers: Mutex<HashMap<u64, Encoder<'static, File>>>,
    faults: Arc<dyn FaultInjector>,
    #[cfg(test)]
    verify_payload_reads: AtomicUsize,
    #[cfg(unix)]
    _instance_lock: Option<InstanceLock>,
}

#[derive(Clone)]
struct StageRecord {
    source: DiskSource,
    protected: Option<DiskCandidate>,
    phase: StagePhase,
}

#[derive(Clone, Copy)]
struct DiscardTarget {
    slot: Slot,
    checksum: [u8; 32],
}

#[derive(Clone, Copy)]
enum StagePhase {
    Staged,
    Preparing,
    Installing {
        slot: Slot,
        checksum: [u8; 32],
        payload_installed: bool,
    },
    Prepared {
        slot: Slot,
        checksum: [u8; 32],
    },
    Discarding {
        target: Option<DiscardTarget>,
    },
}

impl DiskStore {
    pub(crate) fn open(root: &Path) -> Result<Self, DiskError> {
        Self::open_with_faults(root, Arc::new(NoFaults))
    }

    #[cfg(unix)]
    pub(crate) fn open_for_instance(
        root: &Path,
        instance_lock: InstanceLock,
    ) -> Result<Self, DiskError> {
        let mut disk = Self::open(root)?;
        disk._instance_lock = Some(instance_lock);
        Ok(disk)
    }

    pub(crate) fn open_with_faults(
        root: &Path,
        faults: Arc<dyn FaultInjector>,
    ) -> Result<Self, DiskError> {
        let layout = Layout::new(root.to_path_buf());
        ensure_private_directory(layout.root())?;
        for kind in [DiskKind::M3u, DiskKind::Epg] {
            let directory = layout.source_dir(kind);
            ensure_private_directory(&directory)?;
            remove_abandoned_transients(&directory)?;
        }
        Ok(Self {
            layout,
            next_token: AtomicU64::new(FIRST_TRANSIENT_TOKEN),
            pointer_epochs: [AtomicU64::new(0), AtomicU64::new(0)],
            registry: Mutex::new(HashMap::new()),
            stage_writers: Mutex::new(HashMap::new()),
            faults,
            #[cfg(test)]
            verify_payload_reads: AtomicUsize::new(0),
            #[cfg(unix)]
            _instance_lock: None,
        })
    }

    pub(crate) fn begin_stage(
        &self,
        source: DiskSource,
        protected: Option<&DiskCandidate>,
    ) -> Result<u64, DiskError> {
        loop {
            self.finish_pending_discard(source.kind)?;
            if let Some(candidate) = protected {
                self.verify_protected_structure(source, candidate)?;
            }
            let token = self.next_token();
            {
                let mut registry = self.registry();
                if registry
                    .values()
                    .any(|record| record.source.kind == source.kind)
                {
                    return Err(DiskError::Busy);
                }
                registry.insert(
                    token,
                    StageRecord {
                        source,
                        protected: protected.cloned(),
                        phase: StagePhase::Staged,
                    },
                );
            }
            let path = self.layout.stage(source.kind, token);
            let creation = self
                .faults
                .check(FileOperation::CreateStage)
                .map_err(map_io)
                .and_then(|()| create_private_file(&path))
                .and_then(|file| Encoder::new(file, ZSTD_LEVEL).map_err(map_io));
            match creation {
                Ok(writer) => {
                    self.stage_writers
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(token, writer);
                    return Ok(token);
                }
                Err(DiskError::Busy) => {
                    self.registry().remove(&token);
                }
                Err(error) => {
                    self.registry().remove(&token);
                    return Err(error);
                }
            }
        }
    }

    /// Writes the end of the zstd frame. The stage accepts no more bytes after this.
    fn finish_stage_writer(&self, token: u64) -> Result<(), DiskError> {
        let writer = self
            .stage_writers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&token);
        if let Some(writer) = writer {
            writer.finish().map_err(map_io)?;
        }
        Ok(())
    }

    pub(crate) fn append(
        &self,
        token: u64,
        source: DiskSource,
        bytes: &[u8],
    ) -> Result<(), DiskError> {
        self.require_stage(token, source, |phase| matches!(phase, StagePhase::Staged))?;
        self.faults
            .check(FileOperation::AppendStage)
            .map_err(map_io)?;
        self.stage_writers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(&token)
            .ok_or(DiskError::Corrupt)?
            .write_all(bytes)
            .map_err(map_io)
    }

    pub(crate) fn open_staged(
        &self,
        token: u64,
        source: DiskSource,
    ) -> Result<Box<dyn BufRead + Send>, DiskError> {
        self.require_stage(token, source, |phase| matches!(phase, StagePhase::Staged))?;
        self.finish_stage_writer(token)?;
        zstd_reader(open_private_regular(
            &self.layout.stage(source.kind, token),
        )?)
    }

    pub(crate) fn prepare(&self, token: u64, metadata: &DiskMetadata) -> Result<(), DiskError> {
        self.prepare_cancellable(token, metadata, &|| false)
    }

    pub(crate) fn prepare_cancellable(
        &self,
        token: u64,
        metadata: &DiskMetadata,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<(), DiskError> {
        if is_cancelled() {
            return Err(DiskError::Cancelled);
        }
        {
            let mut registry = self.registry();
            let record = registry.get_mut(&token).ok_or(DiskError::Corrupt)?;
            if record.source != metadata.source || !matches!(record.phase, StagePhase::Staged) {
                return Err(DiskError::Corrupt);
            }
            record.phase = StagePhase::Preparing;
        }

        let result = self.prepare_inner(token, metadata, is_cancelled);
        let outcome = match result {
            Ok(slot) => {
                let mut registry = self.registry();
                match registry.get_mut(&token) {
                    Some(record)
                        if record.source == metadata.source
                            && matches!(
                                record.phase,
                                StagePhase::Installing {
                                    slot: installed_slot,
                                    checksum,
                                    payload_installed: true,
                                } if installed_slot == slot && checksum == metadata.checksum
                            ) =>
                    {
                        record.phase = StagePhase::Prepared {
                            slot,
                            checksum: metadata.checksum,
                        };
                        Ok(())
                    }
                    _ => Err(DiskError::Corrupt),
                }
            }
            // Keep the record until `discard` so it can make an inactive pair
            // installed before the failure immediately ineligible.
            Err(error) => Err(error),
        };
        if outcome.is_err() {
            // If `discard` already finished and removed the registry entry while
            // this worker was still creating manifest/pointer temps, the worker
            // now owns cleanup of those temps so cancelled runs never leak files.
            let discarded = !self.registry().contains_key(&token);
            if discarded {
                self.remove_stage_transients(token, metadata.source.kind)
                    .ok();
            }
        }
        outcome
    }

    fn prepare_inner(
        &self,
        token: u64,
        metadata: &DiskMetadata,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<Slot, DiskError> {
        self.finish_stage_writer(token)?;
        let kind = metadata.source.kind;
        let stage_path = self.layout.stage(kind, token);
        let stage = open_private_regular(&stage_path)?;
        let manifest = StoredManifest {
            metadata: metadata.clone(),
            format: PayloadFormat::Zstd {
                stored_bytes: stage.metadata().map_err(map_io)?.len(),
            },
        };
        verify_content(&stage, &manifest, is_cancelled)?;
        if is_cancelled() {
            return Err(DiskError::Cancelled);
        }

        self.faults
            .check(FileOperation::SyncPayload)
            .map_err(map_io)?;
        stage.sync_all().map_err(map_io)?;
        if is_cancelled() {
            return Err(DiskError::Cancelled);
        }

        let target = self.target_for_prepare(token, metadata.source, is_cancelled)?;
        if is_cancelled() {
            return Err(DiskError::Cancelled);
        }

        let manifest_bytes = encode_manifest(&manifest).map_err(map_manifest)?;
        if manifest_bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(DiskError::Corrupt);
        }
        let manifest_temp = self.layout.manifest_temp(kind, token);
        write_synced_temp(
            &manifest_temp,
            &manifest_bytes,
            self.faults.as_ref(),
            FileOperation::WriteManifest,
            FileOperation::SyncManifest,
        )?;

        {
            let mut registry = self.registry();
            let record = registry.get_mut(&token).ok_or(DiskError::Corrupt)?;
            if record.source != metadata.source || !matches!(record.phase, StagePhase::Preparing) {
                return Err(DiskError::Corrupt);
            }
            record.phase = StagePhase::Installing {
                slot: target,
                checksum: metadata.checksum,
                payload_installed: false,
            };
        }

        self.faults
            .check(FileOperation::InstallPayload)
            .map_err(map_io)?;
        {
            // Keep discard from observing the filesystem rename without the
            // matching phase transition.
            let mut registry = self.registry();
            let record = registry.get_mut(&token).ok_or(DiskError::Corrupt)?;
            if record.source != metadata.source
                || !matches!(
                    record.phase,
                    StagePhase::Installing {
                        slot,
                        checksum,
                        payload_installed: false,
                    } if slot == target && checksum == metadata.checksum
                )
            {
                return Err(DiskError::Corrupt);
            }
            fs::rename(&stage_path, self.layout.payload(kind, target)).map_err(map_io)?;
            record.phase = StagePhase::Installing {
                slot: target,
                checksum: metadata.checksum,
                payload_installed: true,
            };
        }
        self.faults
            .check(FileOperation::InstallManifest)
            .map_err(map_io)?;
        {
            // Keep discard from removing the slot manifest and racing with a
            // cancelled preparation worker renaming `manifest_temp` into place.
            let registry = self.registry();
            let record = registry.get(&token).ok_or(DiskError::Corrupt)?;
            if record.source != metadata.source
                || !matches!(
                    record.phase,
                    StagePhase::Installing {
                        slot,
                        checksum,
                        payload_installed: true,
                    } if slot == target && checksum == metadata.checksum
                )
            {
                return Err(DiskError::Corrupt);
            }
            fs::rename(&manifest_temp, self.layout.manifest(kind, target)).map_err(map_io)?;
        }
        self.faults
            .check(FileOperation::SyncPreparedDirectory)
            .map_err(map_io)?;
        sync_directory(&self.layout.source_dir(kind))?;

        let pointer_bytes = encode_pointer(target, &metadata.checksum).map_err(map_manifest)?;
        let pointer_temp = self.layout.pointer_temp(kind, token);
        write_synced_temp(
            &pointer_temp,
            &pointer_bytes,
            self.faults.as_ref(),
            FileOperation::WritePointer,
            FileOperation::SyncPointer,
        )?;
        Ok(target)
    }

    pub(crate) fn activate(
        &self,
        token: u64,
        metadata: &DiskMetadata,
    ) -> Result<DiskCandidate, DiskError> {
        let (slot, pointer_epoch) = {
            // Keep activation and discard serialized through the pointer
            // rename. Once discard observes a prepared record, activation
            // must no longer be able to make that slot active.
            let mut registry = self.registry();
            let record = registry.get(&token).ok_or(DiskError::Corrupt)?;
            if record.source != metadata.source {
                return Err(DiskError::Corrupt);
            }
            let slot = match record.phase {
                StagePhase::Prepared { slot, checksum } if checksum == metadata.checksum => slot,
                StagePhase::Staged
                | StagePhase::Preparing
                | StagePhase::Installing { .. }
                | StagePhase::Prepared { .. }
                | StagePhase::Discarding { .. } => return Err(DiskError::Corrupt),
            };

            self.verify_candidate(slot, metadata)?;
            let pointer_temp = self.layout.pointer_temp(metadata.source.kind, token);
            self.faults
                .check(FileOperation::ActivatePointer)
                .map_err(map_io)?;
            fs::rename(&pointer_temp, self.layout.pointer(metadata.source.kind)).map_err(map_io)?;
            let pointer_epoch = self.bump_pointer_epoch(metadata.source.kind);
            registry.remove(&token);
            (slot, pointer_epoch)
        };

        // The pointer rename is the in-process linearization point. Returning
        // an error after it succeeds would make the core retain its old view
        // even though this process now observes the new active candidate.
        // Still attempt the directory sync for crash durability; a crash may
        // then reveal either complete pointer, while this live process must
        // publish the candidate it just activated.
        self.best_effort_sync_after_rename(
            metadata.source.kind,
            FileOperation::SyncActivatedDirectory,
        );
        Ok(DiskCandidate {
            slot,
            metadata: metadata.clone(),
            requires_adoption: false,
            observed_pointer_epoch: pointer_epoch,
        })
    }

    pub(crate) fn discard(&self, token: u64, source: DiskSource) -> Result<(), DiskError> {
        let has_record = {
            let mut registry = self.registry();
            match registry.get_mut(&token) {
                Some(record) if record.source != source => return Err(DiskError::Corrupt),
                Some(record) => {
                    if !matches!(record.phase, StagePhase::Discarding { .. }) {
                        let target = match record.phase {
                            StagePhase::Installing {
                                slot,
                                checksum,
                                payload_installed: true,
                            }
                            | StagePhase::Prepared { slot, checksum } => {
                                Some(DiscardTarget { slot, checksum })
                            }
                            StagePhase::Staged
                            | StagePhase::Preparing
                            | StagePhase::Installing {
                                payload_installed: false,
                                ..
                            } => None,
                            StagePhase::Discarding { .. } => unreachable!(),
                        };
                        record.phase = StagePhase::Discarding { target };
                    }
                    true
                }
                None => false,
            }
        };
        // Dropping an unfinished encoder writes nothing to the stage file we are
        // about to unlink.
        self.stage_writers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&token);

        if has_record {
            self.finish_discard(token, source)
        } else {
            self.remove_stage_transients(token, source.kind)
        }
    }

    fn finish_pending_discard(&self, kind: DiskKind) -> Result<(), DiskError> {
        loop {
            let pending = {
                let registry = self.registry();
                match registry
                    .iter()
                    .find(|(_, record)| record.source.kind == kind)
                {
                    Some((&token, record))
                        if matches!(record.phase, StagePhase::Discarding { .. }) =>
                    {
                        Some((token, record.source))
                    }
                    Some(_) => return Err(DiskError::Busy),
                    None => return Ok(()),
                }
            };
            let (token, source) = pending.expect("matching registry entry exists");
            self.finish_discard(token, source)?;
        }
    }

    fn finish_discard(&self, token: u64, source: DiskSource) -> Result<(), DiskError> {
        // Serialize cleanup with other discard retries and same-kind staging.
        // The tombstone stays visible until every logical and physical cleanup
        // step succeeds.
        let mut registry = self.registry();
        let target = match registry.get(&token).cloned() {
            Some(record) if record.source != source => return Err(DiskError::Corrupt),
            Some(StageRecord {
                phase: StagePhase::Discarding { target },
                ..
            }) => target,
            Some(_) => return Err(DiskError::Corrupt),
            None => {
                drop(registry);
                return self.remove_stage_transients(token, source.kind);
            }
        };

        if let Some(DiscardTarget { slot, checksum }) = target {
            self.faults
                .check(FileOperation::ReadDiscardPointer)
                .map_err(map_io)?;
            let is_active = match self.read_pointer(source.kind) {
                Ok(pointer) => pointer
                    .is_some_and(|pointer| pointer.slot == slot && pointer.checksum == checksum),
                Err(DiskError::Corrupt | DiskError::UnsafeLayout) => false,
                Err(error) => return Err(error),
            };
            if !is_active {
                remove_file_if_present(&self.layout.manifest(source.kind, slot))?;
                sync_directory(&self.layout.source_dir(source.kind))?;
            }
        }

        self.remove_stage_transients(token, source.kind)?;
        registry.remove(&token);
        Ok(())
    }

    fn remove_stage_transients(&self, token: u64, kind: DiskKind) -> Result<(), DiskError> {
        let paths = [
            self.layout.stage(kind, token),
            self.layout.manifest_temp(kind, token),
            self.layout.pointer_temp(kind, token),
            self.layout.adopt_temp(kind, token),
            self.layout.revalidate_temp(kind, token),
        ];
        let mut failure = None;
        for path in paths {
            if let Err(error) = remove_file_if_present(&path) {
                failure.get_or_insert(error);
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        Ok(())
    }

    fn inactive_slot_for_prepare(&self, source: DiskSource) -> Result<Slot, DiskError> {
        // Normal recovery remains structural so the core can parse and hash in
        // one pass. Refresh is rare and must not overwrite the last usable
        // fallback, so integrity-check both bounded candidates here.
        for candidate in self.scan(source)?.candidates {
            match self.verify_candidate_content(candidate.slot, &candidate.metadata, &|| false) {
                Ok(_) => return Ok(candidate.slot.other()),
                Err(DiskError::Corrupt | DiskError::UnsafeLayout) => {}
                Err(error) => return Err(error),
            }
        }

        let protected = match self.read_pointer(source.kind) {
            Ok(pointer) => pointer.map(|pointer| pointer.slot),
            Err(DiskError::Corrupt | DiskError::UnsafeLayout) => None,
            Err(error) => return Err(error),
        };
        Ok(protected.map_or(Slot::A, Slot::other))
    }

    fn verify_protected_structure(
        &self,
        source: DiskSource,
        protected: &DiskCandidate,
    ) -> Result<(), DiskError> {
        if protected.metadata.source != source {
            return Err(DiskError::Corrupt);
        }
        let manifest = self.layout.manifest(source.kind, protected.slot);
        let payload = self.layout.payload(source.kind, protected.slot);
        if !path_presence(&manifest)? || !path_presence(&payload)? {
            return Err(DiskError::Corrupt);
        }
        self.verify_candidate(protected.slot, &protected.metadata)?;
        Ok(())
    }

    fn target_opposite_protected(
        &self,
        source: DiskSource,
        protected: &DiskCandidate,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<Slot, DiskError> {
        self.verify_protected_structure(source, protected)?;
        self.verify_candidate_content(protected.slot, &protected.metadata, is_cancelled)?;
        Ok(protected.slot.other())
    }

    fn target_for_prepare(
        &self,
        token: u64,
        source: DiskSource,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<Slot, DiskError> {
        let protected = {
            let registry = self.registry();
            let record = registry.get(&token).ok_or(DiskError::Corrupt)?;
            if record.source != source || !matches!(record.phase, StagePhase::Preparing) {
                return Err(DiskError::Corrupt);
            }
            record.protected.clone()
        };
        protected.map_or_else(
            || self.inactive_slot_for_prepare(source),
            |candidate| self.target_opposite_protected(source, &candidate, is_cancelled),
        )
    }

    pub(crate) fn scan(&self, source: DiskSource) -> Result<DiskScan, DiskError> {
        let kind = source.kind;
        // Sample `observed_pointer_epoch` under `registry` BEFORE inspecting
        // `active.json` or slots so any concurrent or subsequent `activate` or
        // `adopt` advances the epoch past what this scan observed.
        let (discarding_slot, observed_pointer_epoch) = {
            let registry = self.registry();
            let discarding_slot = registry.values().find_map(|record| {
                if record.source.kind != kind {
                    return None;
                }
                match record.phase {
                    StagePhase::Discarding {
                        target: Some(target),
                    } => Some(target.slot),
                    StagePhase::Staged
                    | StagePhase::Preparing
                    | StagePhase::Installing { .. }
                    | StagePhase::Prepared { .. }
                    | StagePhase::Discarding { target: None } => None,
                }
            });
            (discarding_slot, self.pointer_epoch(kind))
        };
        let (pointer, pointer_corrupt) = match self.read_pointer(kind) {
            Ok(pointer) => (pointer, false),
            Err(DiskError::Corrupt | DiskError::UnsafeLayout) => (None, true),
            Err(error) => return Err(error),
        };
        let pointer_slot = pointer.map(|pointer| pointer.slot);
        let mut diagnostics = Vec::new();
        if pointer_corrupt {
            push_diagnostic(
                &mut diagnostics,
                SnapshotRecoveryReason::CorruptActivePointer,
            );
        }

        let mut candidates = Vec::with_capacity(2);
        let mut any_slot_artifact = false;
        for slot in Slot::ALL {
            if discarding_slot == Some(slot) {
                continue;
            }
            let inspected = self.inspect_slot(source, slot)?;
            any_slot_artifact |= inspected.had_artifact;
            if let Some(reason) = inspected.diagnostic {
                push_diagnostic(&mut diagnostics, reason);
            }
            if let Some(metadata) = inspected.metadata {
                let pointer_matches = pointer.is_some_and(|pointer| {
                    pointer.slot == slot && pointer.checksum == metadata.checksum
                });
                if pointer_slot == Some(slot) && !pointer_matches {
                    push_diagnostic(
                        &mut diagnostics,
                        SnapshotRecoveryReason::CorruptActivePointer,
                    );
                }
                candidates.push(DiskCandidate {
                    slot,
                    metadata,
                    requires_adoption: !pointer_matches,
                    observed_pointer_epoch,
                });
            }
        }

        if pointer_slot.is_none() && (any_slot_artifact || !candidates.is_empty()) {
            push_diagnostic(
                &mut diagnostics,
                SnapshotRecoveryReason::MissingActivePointer,
            );
        }
        if let Some(slot) = pointer_slot
            && !candidates.iter().any(|candidate| candidate.slot == slot)
            && !diagnostics.contains(&SnapshotRecoveryReason::SourceMismatch)
        {
            push_diagnostic(&mut diagnostics, SnapshotRecoveryReason::MissingManifest);
        }

        candidates.sort_by(|left, right| {
            let left_active = !left.requires_adoption;
            let right_active = !right.requires_adoption;
            right_active
                .cmp(&left_active)
                .then_with(|| right.metadata.validated_at.cmp(&left.metadata.validated_at))
                .then_with(|| left.slot.cmp(&right.slot))
        });
        candidates.truncate(2);
        diagnostics.truncate(4);
        Ok(DiskScan {
            candidates,
            diagnostics,
        })
    }

    fn pointer_epoch_index(kind: DiskKind) -> usize {
        match kind {
            DiskKind::M3u => 0,
            DiskKind::Epg => 1,
        }
    }

    fn pointer_epoch(&self, kind: DiskKind) -> u64 {
        self.pointer_epochs[Self::pointer_epoch_index(kind)].load(Ordering::Acquire)
    }

    fn bump_pointer_epoch(&self, kind: DiskKind) -> u64 {
        self.pointer_epochs[Self::pointer_epoch_index(kind)]
            .fetch_add(1, Ordering::AcqRel)
            .checked_add(1)
            .expect("pointer epoch overflowed")
    }

    /// Computes a stable stat stamp over ONLY the participating snapshot
    /// candidates' stored payload files, plus the newest payload freshness timestamp
    /// (`max(mtime, ctime)` on Unix) among them (used to verify strict
    /// precedence against the pre-verification boundary stored in the sidecar).
    pub(crate) fn candidates_payload_stamp(
        &self,
        candidates: &[DiskCandidate],
    ) -> Option<([u8; 32], Option<FileTimestamp>)> {
        if candidates.is_empty() {
            return None;
        }
        let mut hasher = blake3::Hasher::new();
        hasher.update(PAYLOAD_STAMP_DOMAIN);
        let mut max_freshness: Option<FileTimestamp> = None;
        for candidate in candidates {
            let kind = candidate.metadata.source.kind;
            let manifest = self.candidate_manifest(candidate)?;
            let payload_path = self.layout.payload(kind, candidate.slot);
            let metadata = fs::symlink_metadata(&payload_path).ok()?;
            if !metadata.file_type().is_file() || metadata.len() != manifest.stored_bytes() {
                return None;
            }
            hash_candidate_stat(&mut hasher, candidate, &metadata);
            if let Some(freshness) = file_freshness_key(&metadata) {
                max_freshness = Some(max_freshness.map_or(freshness, |prev| prev.max(freshness)));
            }
        }
        Some((*hasher.finalize().as_bytes(), max_freshness))
    }

    /// Reads the slot's manifest if it still describes the candidate's content.
    /// A revalidation may have changed the other fields since the scan.
    fn candidate_manifest(&self, candidate: &DiskCandidate) -> Option<StoredManifest> {
        let expected = &candidate.metadata;
        let path = self.layout.manifest(expected.source.kind, candidate.slot);
        read_manifest(&path).ok().filter(|manifest| {
            manifest.metadata.decoded_bytes == expected.decoded_bytes
                && manifest.metadata.checksum == expected.checksum
        })
    }

    /// Re-verifies every participating candidate's content checksum on disk
    /// between matching pre- and post-read stat samples, sampling a
    /// same-filesystem timestamp BEFORE hashing so future fast-path opens only
    /// reuse the cache when every participating payload's `mtime` and `ctime`
    /// strictly precede the start of verification.
    pub(crate) fn verified_candidates_payload_stamp(
        &self,
        candidates: &[DiskCandidate],
        is_cancelled: &dyn Fn() -> bool,
    ) -> Option<VerifiedPayloadStamp> {
        if candidates.is_empty() || is_cancelled() {
            return None;
        }
        let verified_before = sample_fs_timestamp(self.layout.root())?;
        let mut stamp_hasher = blake3::Hasher::new();
        stamp_hasher.update(PAYLOAD_STAMP_DOMAIN);
        for candidate in candidates {
            if is_cancelled() {
                return None;
            }
            let manifest = self.candidate_manifest(candidate)?;
            let payload_path = self
                .layout
                .payload(candidate.metadata.source.kind, candidate.slot);
            // Open (and normalize private 0o600 mode if externally restored)
            // before taking the pre-read stat snapshot so our own `chmod`
            // never invalidates the pre/post identity comparison.
            let file = open_private_regular(&payload_path).ok()?;
            let path_before = fs::symlink_metadata(&payload_path).ok()?;
            if !path_before.file_type().is_file() || path_before.len() != manifest.stored_bytes() {
                return None;
            }
            let fd_before = file.metadata().ok()?;
            let before_id = stat_identity(&fd_before);
            if before_id != stat_identity(&path_before) {
                return None;
            }
            #[cfg(test)]
            self.verify_payload_reads.fetch_add(1, Ordering::Relaxed);
            verify_content(&file, &manifest, is_cancelled).ok()?;
            let fd_after = file.metadata().ok()?;
            let path_after = fs::symlink_metadata(&payload_path).ok()?;
            if stat_identity(&fd_after) != before_id || stat_identity(&path_after) != before_id {
                return None;
            }
            hash_candidate_stat(&mut stamp_hasher, candidate, &path_after);
        }
        Some(VerifiedPayloadStamp {
            stamp: *stamp_hasher.finalize().as_bytes(),
            verified_before,
        })
    }

    #[cfg(test)]
    pub(crate) fn verify_payload_reads(&self) -> usize {
        self.verify_payload_reads.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn reset_verify_payload_reads(&self) {
        self.verify_payload_reads.store(0, Ordering::Relaxed);
    }

    pub(crate) fn open_candidate(
        &self,
        candidate: &DiskCandidate,
    ) -> Result<Box<dyn BufRead + Send>, DiskError> {
        let manifest = self.verify_candidate(candidate.slot, &candidate.metadata)?;
        let file = open_private_regular(
            &self
                .layout
                .payload(candidate.metadata.source.kind, candidate.slot),
        )?;
        payload_reader(file, manifest.format)
    }

    pub(crate) fn adopt(&self, candidate: &DiskCandidate) -> Result<DiskCandidate, DiskError> {
        self.verify_candidate(candidate.slot, &candidate.metadata)?;
        let kind = candidate.metadata.source.kind;
        let token = self.next_token();
        let temp = self.layout.adopt_temp(kind, token);
        let pointer =
            encode_pointer(candidate.slot, &candidate.metadata.checksum).map_err(map_manifest)?;
        let result = (|| {
            write_synced_temp(
                &temp,
                &pointer,
                self.faults.as_ref(),
                FileOperation::WriteAdoptPointer,
                FileOperation::SyncAdoptPointer,
            )?;
            self.faults
                .check(FileOperation::AdoptPointer)
                .map_err(map_io)?;
            {
                // Serialize fallback adoption against `activate` (and other
                // adoptions) so delayed recovery can never roll back a pointer
                // that was already updated after recovery scanned the slots.
                let _registry = self.registry();
                if self.pointer_epoch(kind) != candidate.observed_pointer_epoch {
                    return Err(DiskError::Busy);
                }
                self.verify_candidate(candidate.slot, &candidate.metadata)?;
                fs::rename(&temp, self.layout.pointer(kind)).map_err(map_io)?;
                let _ = self.bump_pointer_epoch(kind);
            }
            self.faults
                .check(FileOperation::SyncAdoptedDirectory)
                .map_err(map_io)?;
            sync_directory(&self.layout.source_dir(kind))
        })();
        remove_file_if_present(&temp).ok();
        result?;
        Ok(DiskCandidate {
            slot: candidate.slot,
            metadata: candidate.metadata.clone(),
            requires_adoption: false,
            observed_pointer_epoch: candidate.observed_pointer_epoch,
        })
    }

    pub(crate) fn revalidate(
        &self,
        candidate: &DiskCandidate,
        validated_at: DateTime<Utc>,
        validators: DiskValidators,
    ) -> Result<DiskCandidate, DiskError> {
        let mut manifest =
            self.verify_candidate_content(candidate.slot, &candidate.metadata, &|| false)?;
        manifest.metadata.validated_at = validated_at;
        manifest.metadata.validators = validators;
        let bytes = encode_manifest(&manifest).map_err(map_manifest)?;
        if bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(DiskError::Corrupt);
        }
        let kind = manifest.metadata.source.kind;
        let token = self.next_token();
        let temp = self.layout.revalidate_temp(kind, token);
        let installation = (|| {
            write_synced_temp(
                &temp,
                &bytes,
                self.faults.as_ref(),
                FileOperation::WriteRevalidation,
                FileOperation::SyncRevalidation,
            )?;
            self.faults
                .check(FileOperation::InstallRevalidation)
                .map_err(map_io)?;
            fs::rename(&temp, self.layout.manifest(kind, candidate.slot)).map_err(map_io)
        })();
        remove_file_if_present(&temp).ok();
        installation?;

        // As with activation, the rename is the in-process linearization
        // point. Both possible post-crash manifests describe the same
        // already-validated payload.
        self.best_effort_sync_after_rename(kind, FileOperation::SyncRevalidatedDirectory);
        Ok(DiskCandidate {
            slot: candidate.slot,
            metadata: manifest.metadata,
            requires_adoption: candidate.requires_adoption,
            observed_pointer_epoch: candidate.observed_pointer_epoch,
        })
    }

    fn best_effort_sync_after_rename(&self, kind: DiskKind, operation: FileOperation) {
        let _sync_result = self
            .faults
            .check(operation)
            .map_err(map_io)
            .and_then(|()| sync_directory(&self.layout.source_dir(kind)));
    }

    fn inspect_slot(&self, source: DiskSource, slot: Slot) -> Result<SlotInspection, DiskError> {
        let manifest_path = self.layout.manifest(source.kind, slot);
        let payload_path = self.layout.payload(source.kind, slot);
        let manifest_exists = path_presence(&manifest_path)?;
        let payload_exists = path_presence(&payload_path)?;
        let had_artifact = manifest_exists || payload_exists;

        if !manifest_exists && !payload_exists {
            return Ok(SlotInspection::empty());
        }
        if !manifest_exists {
            return Ok(SlotInspection::damaged(
                had_artifact,
                SnapshotRecoveryReason::MissingManifest,
            ));
        }
        if !payload_exists {
            return Ok(SlotInspection::damaged(
                had_artifact,
                SnapshotRecoveryReason::MissingPayload,
            ));
        }

        let manifest = match read_manifest(&manifest_path) {
            Ok(manifest) => manifest,
            Err(DiskError::Corrupt | DiskError::UnsafeLayout) => {
                return Ok(SlotInspection::damaged(
                    had_artifact,
                    SnapshotRecoveryReason::CorruptManifest,
                ));
            }
            Err(error) => return Err(error),
        };
        if manifest.metadata.source != source {
            return Ok(SlotInspection::damaged(
                had_artifact,
                SnapshotRecoveryReason::SourceMismatch,
            ));
        }

        let payload_metadata = fs::metadata(&payload_path).map_err(map_io)?;
        if payload_metadata.len() != manifest.stored_bytes() {
            return Ok(SlotInspection::damaged(
                had_artifact,
                SnapshotRecoveryReason::LengthMismatch,
            ));
        }
        Ok(SlotInspection {
            metadata: Some(manifest.metadata),
            diagnostic: None,
            had_artifact,
        })
    }

    fn verify_candidate(
        &self,
        slot: Slot,
        expected: &DiskMetadata,
    ) -> Result<StoredManifest, DiskError> {
        let manifest = read_manifest(&self.layout.manifest(expected.source.kind, slot))?;
        if &manifest.metadata != expected {
            return Err(DiskError::Corrupt);
        }
        let payload = self.layout.payload(expected.source.kind, slot);
        let metadata = fs::metadata(&payload).map_err(map_io)?;
        if !metadata.is_file() || metadata.len() != manifest.stored_bytes() {
            return Err(DiskError::Corrupt);
        }
        Ok(manifest)
    }

    fn verify_candidate_content(
        &self,
        slot: Slot,
        expected: &DiskMetadata,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<StoredManifest, DiskError> {
        let manifest = self.verify_candidate(slot, expected)?;
        let file = open_private_regular(&self.layout.payload(expected.source.kind, slot))?;
        verify_content(&file, &manifest, is_cancelled)?;
        Ok(manifest)
    }

    fn read_pointer(&self, kind: DiskKind) -> Result<Option<DiskPointer>, DiskError> {
        let path = self.layout.pointer(kind);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_file() => {
                ensure_private_file_mode(&path)?;
                let bytes = read_bounded(&path, MAX_POINTER_BYTES)?;
                decode_pointer(&bytes).map(Some).map_err(map_manifest)
            }
            Ok(_) => Err(DiskError::UnsafeLayout),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(map_io(error)),
        }
    }

    fn require_stage(
        &self,
        token: u64,
        source: DiskSource,
        predicate: impl FnOnce(StagePhase) -> bool,
    ) -> Result<(), DiskError> {
        let registry = self.registry();
        let record = registry.get(&token).ok_or(DiskError::Corrupt)?;
        if record.source != source || !predicate(record.phase) {
            return Err(DiskError::Corrupt);
        }
        Ok(())
    }

    fn registry(&self) -> std::sync::MutexGuard<'_, HashMap<u64, StageRecord>> {
        self.registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn next_token(&self) -> u64 {
        self.next_token.fetch_add(1, Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn layout(&self) -> &Layout {
        &self.layout
    }
}

struct SlotInspection {
    metadata: Option<DiskMetadata>,
    diagnostic: Option<SnapshotRecoveryReason>,
    had_artifact: bool,
}

impl SlotInspection {
    fn empty() -> Self {
        Self {
            metadata: None,
            diagnostic: None,
            had_artifact: false,
        }
    }

    fn damaged(had_artifact: bool, diagnostic: SnapshotRecoveryReason) -> Self {
        Self {
            metadata: None,
            diagnostic: Some(diagnostic),
            had_artifact,
        }
    }
}

fn push_diagnostic(diagnostics: &mut Vec<SnapshotRecoveryReason>, reason: SnapshotRecoveryReason) {
    if diagnostics.len() < 4 && !diagnostics.contains(&reason) {
        diagnostics.push(reason);
    }
}

const PAYLOAD_STAMP_DOMAIN: &[u8] = b"sparrow-candidates-payload-stamp-v1\0";

#[cfg(unix)]
#[derive(Clone, Copy, Eq, PartialEq)]
struct StatIdentity {
    len: u64,
    dev: u64,
    ino: u64,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
}

#[cfg(not(unix))]
#[derive(Clone, Copy, Eq, PartialEq)]
struct StatIdentity {
    len: u64,
    modified_secs: Option<u64>,
    modified_nanos: Option<u32>,
}

#[cfg(unix)]
fn stat_identity(metadata: &fs::Metadata) -> StatIdentity {
    use std::os::unix::fs::MetadataExt;
    StatIdentity {
        len: metadata.len(),
        dev: metadata.dev(),
        ino: metadata.ino(),
        mtime: metadata.mtime(),
        mtime_nsec: metadata.mtime_nsec(),
        ctime: metadata.ctime(),
        ctime_nsec: metadata.ctime_nsec(),
    }
}

#[cfg(not(unix))]
fn stat_identity(metadata: &fs::Metadata) -> StatIdentity {
    let since_epoch = metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok());
    StatIdentity {
        len: metadata.len(),
        modified_secs: since_epoch.map(|d| d.as_secs()),
        modified_nanos: since_epoch.map(|d| d.subsec_nanos()),
    }
}

fn hash_candidate_stat(
    hasher: &mut blake3::Hasher,
    candidate: &DiskCandidate,
    metadata: &fs::Metadata,
) {
    hasher.update(&[match candidate.metadata.source.kind {
        DiskKind::M3u => 0,
        DiskKind::Epg => 1,
    }]);
    hasher.update(&[match candidate.slot {
        Slot::A => 0,
        Slot::B => 1,
    }]);
    hasher.update(&candidate.metadata.decoded_bytes.to_le_bytes());
    hasher.update(&candidate.metadata.checksum);
    let id = stat_identity(metadata);
    #[cfg(unix)]
    {
        hasher.update(&id.dev.to_le_bytes());
        hasher.update(&id.ino.to_le_bytes());
        hasher.update(&id.mtime.to_le_bytes());
        hasher.update(&id.mtime_nsec.to_le_bytes());
        hasher.update(&id.ctime.to_le_bytes());
        hasher.update(&id.ctime_nsec.to_le_bytes());
    }
    #[cfg(not(unix))]
    if let (Some(secs), Some(nanos)) = (id.modified_secs, id.modified_nanos) {
        hasher.update(&secs.to_le_bytes());
        hasher.update(&nanos.to_le_bytes());
    }
}

/// Platform-uniform filesystem timestamp `(secs, nanos)` relative to Unix epoch.
pub(crate) type FileTimestamp = (i64, i64);

/// Verified participating payload stat stamp paired with a same-filesystem
/// timestamp sampled strictly BEFORE hashing began.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct VerifiedPayloadStamp {
    pub(crate) stamp: [u8; 32],
    pub(crate) verified_before: FileTimestamp,
}

static NEXT_TS_PROBE_SEQ: AtomicU64 = AtomicU64::new(1);

pub(crate) fn sample_fs_timestamp(root: &Path) -> Option<FileTimestamp> {
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = NEXT_TS_PROBE_SEQ.fetch_add(1, Ordering::Relaxed);
        // Matches `catalog_cache::TEMP_PREFIX` + `TEMP_SUFFIX` so any crashed
        // probe is automatically removed on restart.
        let probe = root.join(format!("catalog-cache-v1.ts.{pid}.{seq}.tmp"));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            options.mode(0o600);
            options.custom_flags(libc::O_NOFOLLOW);
        }
        match options.open(&probe) {
            Ok(file) => {
                let ts = file.metadata().ok().and_then(|meta| file_mtime_key(&meta));
                drop(file);
                fs::remove_file(&probe).ok();
                return ts;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    None
}

#[cfg(unix)]
fn file_mtime_key(metadata: &fs::Metadata) -> Option<FileTimestamp> {
    use std::os::unix::fs::MetadataExt;
    Some((metadata.mtime(), metadata.mtime_nsec()))
}

#[cfg(not(unix))]
fn file_mtime_key(metadata: &fs::Metadata) -> Option<FileTimestamp> {
    let since_epoch = metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some((
        i64::try_from(since_epoch.as_secs()).ok()?,
        i64::from(since_epoch.subsec_nanos()),
    ))
}

#[cfg(unix)]
pub(crate) fn file_freshness_key(metadata: &fs::Metadata) -> Option<FileTimestamp> {
    use std::os::unix::fs::MetadataExt;
    Some((metadata.mtime(), metadata.mtime_nsec()).max((metadata.ctime(), metadata.ctime_nsec())))
}

#[cfg(not(unix))]
pub(crate) fn file_freshness_key(metadata: &fs::Metadata) -> Option<FileTimestamp> {
    file_mtime_key(metadata)
}

/// Computes a stat identity digest for a regular cache file so an unchanged
/// immutable inode can skip re-hashing on subsequent cold starts.
pub(crate) fn cache_file_stat_stamp(metadata: &fs::Metadata) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"sparrow-catalog-cache-stat-v1");
    hasher.update(&metadata.len().to_le_bytes());
    let id = stat_identity(metadata);
    #[cfg(unix)]
    {
        hasher.update(&id.dev.to_le_bytes());
        hasher.update(&id.ino.to_le_bytes());
        hasher.update(&id.mtime.to_le_bytes());
        hasher.update(&id.mtime_nsec.to_le_bytes());
        hasher.update(&id.ctime.to_le_bytes());
        hasher.update(&id.ctime_nsec.to_le_bytes());
    }
    #[cfg(not(unix))]
    if let (Some(secs), Some(nanos)) = (id.modified_secs, id.modified_nanos) {
        hasher.update(&secs.to_le_bytes());
        hasher.update(&nanos.to_le_bytes());
    }
    *hasher.finalize().as_bytes()
}

fn read_manifest(path: &Path) -> Result<StoredManifest, DiskError> {
    let bytes = read_bounded(path, MAX_MANIFEST_BYTES)?;
    decode_manifest(&bytes).map_err(map_manifest)
}

/// Reads the content of a slot's payload file.
fn payload_reader<'a>(
    file: impl Read + Send + 'a,
    format: PayloadFormat,
) -> Result<Box<dyn BufRead + Send + 'a>, DiskError> {
    match format {
        PayloadFormat::Raw => Ok(Box::new(BufReader::with_capacity(IO_BUFFER_BYTES, file))),
        PayloadFormat::Zstd { .. } => zstd_reader(file),
    }
}

/// Every stage and every compressed slot is decoded here.
fn zstd_reader<'a>(file: impl Read + Send + 'a) -> Result<Box<dyn BufRead + Send + 'a>, DiskError> {
    let stored = BufReader::with_capacity(IO_BUFFER_BYTES, file);
    let mut decoder = Decoder::with_buffer(stored).map_err(map_io)?;
    decoder
        .window_log_max(ZSTD_WINDOW_LOG_MAX)
        .map_err(map_io)?;
    Ok(Box::new(BufReader::with_capacity(IO_BUFFER_BYTES, decoder)))
}

/// Checks that a payload decodes to the content its manifest describes.
fn verify_content(
    file: impl Read + Send,
    manifest: &StoredManifest,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<(), DiskError> {
    let expected = &manifest.metadata;
    let mut reader = payload_reader(file, manifest.format)?;
    let mut hasher = blake3::Hasher::new();
    loop {
        if is_cancelled() {
            return Err(DiskError::Cancelled);
        }
        let chunk = reader.fill_buf().map_err(map_decode)?;
        if chunk.is_empty() {
            break;
        }
        hasher.update(chunk);
        if hasher.count() > expected.decoded_bytes {
            return Err(DiskError::Corrupt);
        }
        let read = chunk.len();
        reader.consume(read);
    }
    if hasher.count() != expected.decoded_bytes || hasher.finalize() != expected.checksum {
        return Err(DiskError::Corrupt);
    }
    Ok(())
}

fn path_presence(path: &Path) -> Result<bool, DiskError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => {
            ensure_private_file_mode_if_needed(path, &metadata)?;
            Ok(true)
        }
        Ok(_) => Err(DiskError::UnsafeLayout),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(map_io(error)),
    }
}

fn read_bounded(path: &Path, maximum: u64) -> Result<Vec<u8>, DiskError> {
    let mut file = open_private_regular(path)?;
    if file.metadata().map_err(map_io)?.len() > maximum {
        return Err(DiskError::Corrupt);
    }
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(maximum.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(map_io)?;
    if bytes.len() as u64 > maximum {
        return Err(DiskError::Corrupt);
    }
    Ok(bytes)
}

fn write_synced_temp(
    path: &Path,
    bytes: &[u8],
    faults: &dyn FaultInjector,
    write_operation: FileOperation,
    sync_operation: FileOperation,
) -> Result<(), DiskError> {
    faults.check(write_operation).map_err(map_io)?;
    let mut file = create_private_file(path)?;
    let result = (|| {
        file.write_all(bytes).map_err(map_io)?;
        faults.check(sync_operation).map_err(map_io)?;
        file.sync_all().map_err(map_io)
    })();
    if result.is_err() {
        fs::remove_file(path).ok();
    }
    result
}

fn create_private_file(path: &Path) -> Result<File, DiskError> {
    let mut options = OpenOptions::new();
    options.create_new(true).read(true).write(true);
    #[cfg(unix)]
    options.mode(0o600);
    match options.open(path) {
        Ok(file) => {
            ensure_private_file_mode(path)?;
            Ok(file)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(DiskError::Busy),
        Err(error) => Err(map_io(error)),
    }
}

fn open_private_regular(path: &Path) -> Result<File, DiskError> {
    let metadata = fs::symlink_metadata(path).map_err(map_io)?;
    if !metadata.file_type().is_file() {
        return Err(DiskError::UnsafeLayout);
    }
    ensure_private_file_mode_if_needed(path, &metadata)?;
    File::open(path).map_err(map_io)
}

fn ensure_private_directory(path: &Path) -> Result<(), DiskError> {
    fs::create_dir_all(path).map_err(map_io)?;
    let metadata = fs::symlink_metadata(path).map_err(map_io)?;
    if !metadata.file_type().is_dir() {
        return Err(DiskError::UnsafeLayout);
    }
    #[cfg(unix)]
    if (metadata.permissions().mode() & 0o777) != 0o700 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(map_io)?;
    }
    Ok(())
}

fn ensure_private_file_mode(path: &Path) -> Result<(), DiskError> {
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(map_io)?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn ensure_private_file_mode_if_needed(
    path: &Path,
    metadata: &fs::Metadata,
) -> Result<(), DiskError> {
    #[cfg(unix)]
    if (metadata.permissions().mode() & 0o777) != 0o600 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(map_io)?;
    }
    #[cfg(not(unix))]
    let _ = (path, metadata);
    Ok(())
}

fn sync_directory(path: &Path) -> Result<(), DiskError> {
    File::open(path).map_err(map_io)?.sync_all().map_err(map_io)
}

fn remove_abandoned_transients(directory: &Path) -> Result<(), DiskError> {
    let mut removed = false;
    for entry in fs::read_dir(directory).map_err(map_io)? {
        let entry = entry.map_err(map_io)?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if is_transient_name(name) {
            let file_type = entry.file_type().map_err(map_io)?;
            if file_type.is_file() || file_type.is_symlink() {
                fs::remove_file(entry.path()).map_err(map_io)?;
                removed = true;
            } else {
                return Err(DiskError::UnsafeLayout);
            }
        }
    }
    if removed {
        sync_directory(directory)?;
    }
    Ok(())
}

fn remove_file_if_present(path: &Path) -> Result<(), DiskError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(map_io(error)),
    }
}

fn map_manifest(error: ManifestError) -> DiskError {
    match error {
        ManifestError::Invalid => DiskError::Corrupt,
    }
}

/// The decoder reports damaged content without an OS error. A failing disk or
/// exhausted memory says nothing about the payload.
fn map_decode(error: io::Error) -> DiskError {
    if error.raw_os_error().is_some() || error.kind() == io::ErrorKind::OutOfMemory {
        map_io(error)
    } else {
        DiskError::Corrupt
    }
}

fn map_io(error: io::Error) -> DiskError {
    if matches!(error.raw_os_error(), Some(28 | 122)) || error.kind() == io::ErrorKind::WriteZero {
        DiskError::Capacity
    } else {
        DiskError::Unavailable
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        io::Read,
        sync::{Arc, Barrier, Mutex, mpsc},
        thread,
        time::Duration as StdDuration,
    };

    use chrono::{Duration, TimeZone, Utc};
    use tempfile::TempDir;

    use super::*;

    struct PlannedFaults {
        operations: Mutex<VecDeque<(FileOperation, io::ErrorKind)>>,
    }

    impl PlannedFaults {
        fn one(operation: FileOperation, kind: io::ErrorKind) -> Arc<Self> {
            Arc::new(Self {
                operations: Mutex::new(VecDeque::from([(operation, kind)])),
            })
        }

        fn assert_consumed(&self) {
            assert!(
                self.operations
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_empty(),
                "every planned filesystem operation was reached"
            );
        }
    }

    impl FaultInjector for PlannedFaults {
        fn check(&self, operation: FileOperation) -> io::Result<()> {
            let mut operations = self
                .operations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if operations
                .front()
                .is_some_and(|planned| planned.0 == operation)
            {
                let (_, kind) = operations.pop_front().expect("front exists");
                return Err(io::Error::from(kind));
            }
            Ok(())
        }
    }

    struct FailingDisk;

    impl Read for FailingDisk {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::from_raw_os_error(5))
        }
    }

    struct PausingFaults {
        operation: FileOperation,
        reached: Arc<Barrier>,
        release: Arc<Barrier>,
    }

    impl FaultInjector for PausingFaults {
        fn check(&self, operation: FileOperation) -> io::Result<()> {
            if operation == self.operation {
                self.reached.wait();
                self.release.wait();
            }
            Ok(())
        }
    }

    #[test]
    fn restart_recovers_two_bounded_slots_and_private_permissions() {
        let directory = TempDir::new().expect("temporary directory");
        let source = source(DiskKind::M3u, 1);
        let first = activate_payload(
            &DiskStore::open(directory.path()).expect("store opens"),
            source,
            b"first",
            instant(1),
        );
        assert_eq!(first.slot, Slot::A);

        let store = DiskStore::open(directory.path()).expect("store restarts");
        let scan = store.scan(source).expect("snapshot scan succeeds");
        assert_eq!(scan.candidates.len(), 1);
        assert!(!scan.candidates[0].requires_adoption);
        assert_eq!(read_candidate(&store, &scan.candidates[0]), b"first");

        activate_payload(&store, source, b"second", instant(2));
        activate_payload(&store, source, b"third", instant(3));
        let scan = store.scan(source).expect("snapshot scan succeeds");
        assert_eq!(scan.candidates.len(), 2);
        assert_eq!(read_candidate(&store, &scan.candidates[0]), b"third");
        assert_eq!(read_candidate(&store, &scan.candidates[1]), b"second");

        #[cfg(unix)]
        {
            assert_eq!(mode(directory.path()), 0o700);
            for kind in [DiskKind::M3u, DiskKind::Epg] {
                assert_eq!(mode(&store.layout().source_dir(kind)), 0o700);
            }
            for entry in fs::read_dir(store.layout().source_dir(DiskKind::M3u))
                .expect("source directory reads")
            {
                assert_eq!(mode(&entry.expect("entry reads").path()), 0o600);
            }
        }
        assert!(persistent_file_count(&store, DiskKind::M3u) <= 5);
    }

    #[test]
    fn corrupt_active_payload_falls_back_and_adopt_repairs_the_pointer() {
        let directory = TempDir::new().expect("temporary directory");
        let store = DiskStore::open(directory.path()).expect("store opens");
        let source = source(DiskKind::M3u, 2);
        activate_payload(&store, source, b"fallback", instant(1));
        let active = activate_payload(&store, source, b"active", instant(2));
        fs::write(
            store.layout().payload(source.kind, active.slot),
            b"broken-long",
        )
        .expect("active payload corrupts");

        let scan = store.scan(source).expect("snapshot scan succeeds");
        assert_eq!(scan.candidates.len(), 1);
        assert!(scan.candidates[0].requires_adoption);
        assert!(
            scan.diagnostics
                .contains(&SnapshotRecoveryReason::LengthMismatch)
        );
        assert_eq!(read_candidate(&store, &scan.candidates[0]), b"fallback");
        store.adopt(&scan.candidates[0]).expect("fallback adopts");

        let repaired = store.scan(source).expect("snapshot scan succeeds");
        assert!(!repaired.candidates[0].requires_adoption);
        assert_eq!(read_candidate(&store, &repaired.candidates[0]), b"fallback");
    }

    #[test]
    fn corrupt_pointer_prefers_newest_structural_candidate_with_slot_tie_break() {
        let directory = TempDir::new().expect("temporary directory");
        let store = DiskStore::open(directory.path()).expect("store opens");
        let source = source(DiskKind::M3u, 3);
        activate_payload(&store, source, b"older", instant(1));
        activate_payload(&store, source, b"newer", instant(2));
        fs::write(store.layout().pointer(source.kind), b"{not-json").expect("pointer corrupts");

        let scan = store.scan(source).expect("snapshot scan succeeds");
        assert_eq!(read_candidate(&store, &scan.candidates[0]), b"newer");
        assert!(scan.candidates[0].requires_adoption);
        assert!(
            scan.diagnostics
                .contains(&SnapshotRecoveryReason::CorruptActivePointer)
        );
    }

    #[test]
    fn pointer_checksum_must_bind_the_selected_manifest() {
        let directory = TempDir::new().expect("temporary directory");
        let store = DiskStore::open(directory.path()).expect("store opens");
        let source = source(DiskKind::M3u, 30);
        let active = activate_payload(&store, source, b"payload", instant(1));
        let stale = encode_pointer(active.slot, &[0x55; 32]).expect("stale pointer encodes");
        fs::write(store.layout().pointer(source.kind), stale).expect("pointer becomes stale");

        let scan = store.scan(source).expect("snapshot scan succeeds");
        assert_eq!(scan.candidates.len(), 1);
        assert!(scan.candidates[0].requires_adoption);
        assert!(
            scan.diagnostics
                .contains(&SnapshotRecoveryReason::CorruptActivePointer)
        );
    }

    #[test]
    fn restart_removes_only_bounded_known_transients() {
        let directory = TempDir::new().expect("temporary directory");
        let initial = DiskStore::open(directory.path()).expect("store opens");
        let source_dir = initial.layout().source_dir(DiskKind::M3u);
        drop(initial);
        let transients = [
            ".stage-9000.payload",
            ".manifest-9000.tmp",
            ".pointer-9000.tmp",
            ".adopt-9000.tmp",
            ".revalidate-9000.tmp",
        ];
        for name in transients {
            fs::write(source_dir.join(name), b"abandoned").expect("transient writes");
        }
        fs::write(source_dir.join("unrelated-canary"), b"keep").expect("canary writes");

        let _restarted = DiskStore::open(directory.path()).expect("store restarts");
        for name in transients {
            assert!(!source_dir.join(name).exists());
        }
        assert!(source_dir.join("unrelated-canary").exists());
    }

    #[test]
    fn concurrent_stages_for_one_kind_are_single_flight() {
        let directory = TempDir::new().expect("temporary directory");
        let store = Arc::new(DiskStore::open(directory.path()).expect("store opens"));
        let source = source(DiskKind::M3u, 31);
        let barrier = Arc::new(Barrier::new(8));
        let handles = (0..8)
            .map(|_| {
                let store = Arc::clone(&store);
                let barrier = Arc::clone(&barrier);
                thread::spawn(move || {
                    barrier.wait();
                    store.begin_stage(source, None)
                })
            })
            .collect::<Vec<_>>();
        let results = handles
            .into_iter()
            .map(|handle| handle.join().expect("stage thread completes"))
            .collect::<Vec<_>>();

        let token = results
            .iter()
            .find_map(|result| result.as_ref().ok().copied())
            .expect("one stage reserves the source kind");
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert!(
            results
                .iter()
                .filter_map(|result| result.as_ref().err())
                .all(|error| *error == DiskError::Busy)
        );
        store
            .discard(token, source)
            .expect("reserved stage discards");
    }

    #[test]
    fn source_kinds_and_keys_recover_independently() {
        let directory = TempDir::new().expect("temporary directory");
        let store = DiskStore::open(directory.path()).expect("store opens");
        let m3u = source(DiskKind::M3u, 4);
        let epg = source(DiskKind::Epg, 5);
        activate_payload(&store, m3u, b"channels", instant(1));
        activate_payload(&store, epg, b"guide", instant(2));

        assert_eq!(
            read_candidate(&store, &store.scan(m3u).expect("M3U scans").candidates[0]),
            b"channels"
        );
        assert_eq!(
            read_candidate(&store, &store.scan(epg).expect("EPG scans").candidates[0]),
            b"guide"
        );
        let changed = source(DiskKind::M3u, 99);
        let changed_scan = store.scan(changed).expect("changed source scans");
        assert!(changed_scan.candidates.is_empty());
        assert!(
            changed_scan
                .diagnostics
                .contains(&SnapshotRecoveryReason::SourceMismatch)
        );
    }

    #[test]
    fn preparation_faults_never_replace_the_old_active_snapshot() {
        for operation in [
            FileOperation::SyncPayload,
            FileOperation::WriteManifest,
            FileOperation::SyncManifest,
            FileOperation::InstallPayload,
            FileOperation::InstallManifest,
            FileOperation::SyncPreparedDirectory,
            FileOperation::WritePointer,
            FileOperation::SyncPointer,
        ] {
            let directory = TempDir::new().expect("temporary directory");
            let source = source(DiskKind::M3u, 6);
            activate_payload(
                &DiskStore::open(directory.path()).expect("store opens"),
                source,
                b"retained",
                instant(1),
            );
            let faults = PlannedFaults::one(operation, io::ErrorKind::Other);
            let store =
                DiskStore::open_with_faults(directory.path(), faults).expect("faulted store opens");
            let token = stage_payload(&store, source, b"candidate");
            let metadata = metadata(source, b"candidate", instant(2));
            assert!(store.prepare(token, &metadata).is_err(), "{operation:?}");
            store.discard(token, source).expect("discard is idempotent");

            let restarted = DiskStore::open(directory.path()).expect("store restarts");
            let scan = restarted.scan(source).expect("snapshot scan succeeds");
            assert_eq!(scan.candidates.len(), 1, "{operation:?}");
            assert_eq!(read_candidate(&restarted, &scan.candidates[0]), b"retained");
        }
    }

    #[test]
    fn checksum_corrupt_active_is_not_protected_over_the_last_valid_fallback() {
        let directory = TempDir::new().expect("temporary directory");
        let source = source(DiskKind::M3u, 32);
        let initial = DiskStore::open(directory.path()).expect("store opens");
        activate_payload(&initial, source, b"old-old!", instant(1));
        activate_payload(&initial, source, b"fallback", instant(2));
        let corrupt_active = activate_payload(&initial, source, b"active-a", instant(3));
        assert_eq!(corrupt_active.slot, Slot::A);
        corrupt_payload(&initial, &corrupt_active);
        drop(initial);

        let faults = PlannedFaults::one(FileOperation::WritePointer, io::ErrorKind::Other);
        let store =
            DiskStore::open_with_faults(directory.path(), faults).expect("faulted store opens");
        let token = stage_payload(&store, source, b"candidate");
        let metadata = metadata(source, b"candidate", instant(4));
        assert!(store.prepare(token, &metadata).is_err());
        store
            .discard(token, source)
            .expect("failed preparation discards");

        let restarted = DiskStore::open(directory.path()).expect("store restarts");
        let scan = restarted.scan(source).expect("snapshot scan succeeds");
        assert_eq!(scan.candidates.len(), 1);
        assert_eq!(scan.candidates[0].slot, Slot::B);
        assert_eq!(read_candidate(&restarted, &scan.candidates[0]), b"fallback");
    }

    #[test]
    fn protected_refresh_preserves_the_core_validated_fallback_when_adoption_failed() {
        for fault in [
            FileOperation::WritePointer,
            FileOperation::ActivatePointer,
            FileOperation::SyncActivatedDirectory,
        ] {
            let directory = TempDir::new().expect("temporary directory");
            let source = source(DiskKind::M3u, 39);
            let initial = DiskStore::open(directory.path()).expect("store opens");
            let fallback = activate_payload(
                &initial,
                source,
                b"#EXTM3U\n#EXTINF:-1,Valid\nhttps://media.invalid/valid\n",
                instant(1),
            );
            let invalid_active = activate_payload(
                &initial,
                source,
                b"checksum-valid but not an m3u document",
                instant(2),
            );
            assert_eq!(fallback.slot.other(), invalid_active.slot);
            drop(initial);

            // Model the core parsing the pointer-selected candidate, rejecting
            // it, accepting the fallback, and then being unable to repair the
            // pointer. Refresh must trust that semantic decision instead of
            // protecting the merely checksum-valid pointer selection.
            let faults = Arc::new(PlannedFaults {
                operations: Mutex::new(VecDeque::from([
                    (FileOperation::AdoptPointer, io::ErrorKind::Other),
                    (fault, io::ErrorKind::Other),
                ])),
            });
            let store =
                DiskStore::open_with_faults(directory.path(), faults).expect("faulted store opens");
            let scan = store.scan(source).expect("snapshot scan succeeds");
            let retained = scan
                .candidates
                .iter()
                .find(|candidate| candidate.slot == fallback.slot)
                .expect("parse-valid fallback remains eligible")
                .clone();
            assert!(retained.requires_adoption);
            assert!(matches!(
                store.adopt(&retained),
                Err(DiskError::Unavailable)
            ));

            let token = store
                .begin_stage(source, Some(&retained))
                .expect("protected refresh begins");
            let replacement = b"#EXTM3U\n#EXTINF:-1,Replacement\nhttps://media.invalid/new\n";
            store
                .append(token, source, replacement)
                .expect("replacement appends");
            let metadata = metadata(source, replacement, instant(3));
            match fault {
                FileOperation::WritePointer => {
                    assert_eq!(store.prepare(token, &metadata), Err(DiskError::Unavailable));
                }
                FileOperation::ActivatePointer => {
                    store.prepare(token, &metadata).expect("refresh prepares");
                    assert!(matches!(
                        store.activate(token, &metadata),
                        Err(DiskError::Unavailable)
                    ));
                }
                FileOperation::SyncActivatedDirectory => {
                    store.prepare(token, &metadata).expect("refresh prepares");
                    let activated = store
                        .activate(token, &metadata)
                        .expect("pointer rename completes activation before directory sync");
                    assert!(activated.metadata == metadata);
                }
                _ => unreachable!("the fixture covers prepare and activation faults"),
            }
            store
                .discard(token, source)
                .expect("refresh cleanup is idempotent");

            let restarted = DiskStore::open(directory.path()).expect("store restarts");
            let recovered = restarted.scan(source).expect("snapshot scan succeeds");
            let retained = recovered
                .candidates
                .iter()
                .find(|candidate| candidate.slot == fallback.slot)
                .expect("core-validated fallback survives the refresh fault");
            assert_eq!(
                read_candidate(&restarted, retained),
                b"#EXTM3U\n#EXTINF:-1,Valid\nhttps://media.invalid/valid\n"
            );
        }
    }

    #[test]
    fn protected_stage_fails_closed_for_a_different_or_stale_source_candidate() {
        let directory = TempDir::new().expect("temporary directory");
        let store = DiskStore::open(directory.path()).expect("store opens");
        let expected_source = source(DiskKind::M3u, 40);
        let retained = activate_payload(&store, expected_source, b"retained", instant(1));

        let different_source = source(DiskKind::M3u, 41);
        assert_eq!(
            store.begin_stage(different_source, Some(&retained)),
            Err(DiskError::Corrupt)
        );

        let mut stale = retained.clone();
        stale.metadata.validated_at = instant(2);
        assert_eq!(
            store.begin_stage(expected_source, Some(&stale)),
            Err(DiskError::Corrupt)
        );

        let token = store
            .begin_stage(expected_source, Some(&retained))
            .expect("the exact retained candidate protects its slot");
        store
            .discard(token, expected_source)
            .expect("stage discards");

        fs::remove_file(store.layout().manifest(expected_source.kind, retained.slot))
            .expect("retained manifest removes");
        assert_eq!(
            store.begin_stage(expected_source, Some(&retained)),
            Err(DiskError::Corrupt)
        );
    }

    #[test]
    fn begin_stage_rejects_wrong_length_protected_payload_structurally() {
        let directory = TempDir::new().expect("temporary directory");
        let store = DiskStore::open(directory.path()).expect("store opens");
        let expected_source = source(DiskKind::M3u, 43);
        let retained = activate_payload(&store, expected_source, b"retained", instant(1));

        fs::write(
            store.layout().payload(expected_source.kind, retained.slot),
            b"short",
        )
        .expect("truncated payload writes");
        assert_eq!(
            store.begin_stage(expected_source, Some(&retained)),
            Err(DiskError::Corrupt)
        );
    }

    #[test]
    fn protected_candidate_is_reverified_immediately_before_slot_installation() {
        for change_manifest in [false, true] {
            let directory = TempDir::new().expect("temporary directory");
            let store = DiskStore::open(directory.path()).expect("store opens");
            let source = source(DiskKind::M3u, 42);
            let retained = activate_payload(&store, source, b"retained", instant(1));
            let token = store
                .begin_stage(source, Some(&retained))
                .expect("protected refresh begins");
            store
                .append(token, source, b"replacement")
                .expect("replacement appends");

            if change_manifest {
                store
                    .revalidate(
                        &retained,
                        instant(2),
                        DiskValidators::new(Some("changed".to_owned()), None)
                            .expect("validator is valid"),
                    )
                    .expect("manifest changes after reservation");
            } else {
                corrupt_payload(&store, &retained);
            }

            let replacement = metadata(source, b"replacement", instant(3));
            assert_eq!(store.prepare(token, &replacement), Err(DiskError::Corrupt));
            store
                .discard(token, source)
                .expect("failed protected stage discards");
        }
    }

    #[test]
    fn preinstall_failure_preserves_both_existing_complete_slots() {
        let directory = TempDir::new().expect("temporary directory");
        let source = source(DiskKind::M3u, 34);
        let initial = DiskStore::open(directory.path()).expect("store opens");
        activate_payload(&initial, source, b"fallback", instant(1));
        activate_payload(&initial, source, b"active", instant(2));
        drop(initial);

        let faults = PlannedFaults::one(FileOperation::InstallPayload, io::ErrorKind::Other);
        let store =
            DiskStore::open_with_faults(directory.path(), faults).expect("faulted store opens");
        let token = stage_payload(&store, source, b"candidate");
        let metadata = metadata(source, b"candidate", instant(3));
        assert!(store.prepare(token, &metadata).is_err());
        store.discard(token, source).expect("failed stage discards");

        let restarted = DiskStore::open(directory.path()).expect("store restarts");
        let scan = restarted.scan(source).expect("snapshot scan succeeds");
        assert_eq!(scan.candidates.len(), 2);
        assert_eq!(read_candidate(&restarted, &scan.candidates[0]), b"active");
        assert_eq!(read_candidate(&restarted, &scan.candidates[1]), b"fallback");
    }

    #[test]
    fn discarding_a_prepared_stage_immediately_removes_its_eligibility() {
        let directory = TempDir::new().expect("temporary directory");
        let source = source(DiskKind::M3u, 33);
        let store = DiskStore::open(directory.path()).expect("store opens");
        activate_payload(&store, source, b"active", instant(1));
        let token = stage_payload(&store, source, b"prepared");
        let metadata = metadata(source, b"prepared", instant(2));
        store.prepare(token, &metadata).expect("candidate prepares");
        assert_eq!(
            store.scan(source).expect("scan succeeds").candidates.len(),
            2
        );

        store
            .discard(token, source)
            .expect("prepared stage discards");
        let scan = store.scan(source).expect("scan succeeds");
        assert_eq!(scan.candidates.len(), 1);
        assert_eq!(read_candidate(&store, &scan.candidates[0]), b"active");
    }

    #[test]
    fn discard_tombstone_hides_candidate_until_next_stage_retries_cleanup() {
        let directory = TempDir::new().expect("temporary directory");
        let source = source(DiskKind::M3u, 35);
        activate_payload(
            &DiskStore::open(directory.path()).expect("store opens"),
            source,
            b"active",
            instant(1),
        );
        let faults = PlannedFaults::one(FileOperation::ReadDiscardPointer, io::ErrorKind::Other);
        let store =
            DiskStore::open_with_faults(directory.path(), faults).expect("faulted store opens");
        let token = stage_payload(&store, source, b"prepared");
        let metadata = metadata(source, b"prepared", instant(2));
        store.prepare(token, &metadata).expect("candidate prepares");
        assert_eq!(store.discard(token, source), Err(DiskError::Unavailable));

        let tombstoned = store.scan(source).expect("snapshot scan succeeds");
        assert_eq!(tombstoned.candidates.len(), 1);
        assert_eq!(read_candidate(&store, &tombstoned.candidates[0]), b"active");

        let next = store
            .begin_stage(source, None)
            .expect("next stage retries the one-shot discard failure");
        let cleaned = store.scan(source).expect("snapshot scan succeeds");
        assert_eq!(cleaned.candidates.len(), 1);
        assert_eq!(read_candidate(&store, &cleaned.candidates[0]), b"active");
        store.discard(next, source).expect("next stage discards");
    }

    #[test]
    fn discard_waits_for_activation_pointer_rename_to_finish() {
        let directory = TempDir::new().expect("temporary directory");
        let source = source(DiskKind::M3u, 36);
        activate_payload(
            &DiskStore::open(directory.path()).expect("store opens"),
            source,
            b"old",
            instant(1),
        );

        let activation_reached = Arc::new(Barrier::new(2));
        let activation_release = Arc::new(Barrier::new(2));
        let faults = Arc::new(PausingFaults {
            operation: FileOperation::ActivatePointer,
            reached: Arc::clone(&activation_reached),
            release: Arc::clone(&activation_release),
        });
        let store = Arc::new(
            DiskStore::open_with_faults(directory.path(), faults).expect("faulted store opens"),
        );
        let token = stage_payload(&store, source, b"new");
        let metadata = metadata(source, b"new", instant(2));
        store.prepare(token, &metadata).expect("candidate prepares");

        let activation_store = Arc::clone(&store);
        let activation_metadata = metadata.clone();
        let activation =
            thread::spawn(move || activation_store.activate(token, &activation_metadata));
        activation_reached.wait();

        let (discard_started_tx, discard_started_rx) = mpsc::sync_channel(0);
        let (discard_finished_tx, discard_finished_rx) = mpsc::channel();
        let discard_store = Arc::clone(&store);
        let discard = thread::spawn(move || {
            discard_started_tx
                .send(())
                .expect("discard start is observed");
            let result = discard_store.discard(token, source);
            discard_finished_tx
                .send(())
                .expect("discard completion is observed");
            result
        });
        discard_started_rx.recv().expect("discard thread starts");
        let early_discard = discard_finished_rx.recv_timeout(StdDuration::from_millis(100));

        activation_release.wait();
        let activated = activation.join().expect("activation thread completes");
        let discarded = discard.join().expect("discard thread completes");

        assert!(
            matches!(early_discard, Err(mpsc::RecvTimeoutError::Timeout)),
            "discard must not pass the activation registry lock"
        );
        activated.expect("activation succeeds");
        discarded.expect("post-activation discard is idempotent");
        let scan = store.scan(source).expect("snapshot scan succeeds");
        assert!(!scan.candidates[0].requires_adoption);
        assert_eq!(read_candidate(&store, &scan.candidates[0]), b"new");
    }

    #[test]
    fn activation_failure_before_pointer_rename_preserves_the_old_active_snapshot() {
        let directory = TempDir::new().expect("temporary directory");
        let source = source(DiskKind::M3u, 7);
        activate_payload(
            &DiskStore::open(directory.path()).expect("store opens"),
            source,
            b"old",
            instant(1),
        );
        let faults = PlannedFaults::one(FileOperation::ActivatePointer, io::ErrorKind::Other);
        let store = DiskStore::open_with_faults(directory.path(), faults.clone())
            .expect("faulted store opens");
        let token = stage_payload(&store, source, b"new");
        let metadata = metadata(source, b"new", instant(2));
        store.prepare(token, &metadata).expect("candidate prepares");

        assert!(matches!(
            store.activate(token, &metadata),
            Err(DiskError::Unavailable)
        ));
        faults.assert_consumed();
        store
            .discard(token, source)
            .expect("failed activation discards");

        let restarted = DiskStore::open(directory.path()).expect("store restarts");
        let scan = restarted.scan(source).expect("snapshot scan succeeds");
        assert_eq!(read_candidate(&restarted, &scan.candidates[0]), b"old");
        assert!(
            scan.candidates
                .iter()
                .all(|candidate| restarted.open_candidate(candidate).is_ok())
        );
    }

    #[test]
    fn activation_reports_success_after_pointer_rename_when_directory_sync_fails() {
        let directory = TempDir::new().expect("temporary directory");
        let source = source(DiskKind::M3u, 43);
        activate_payload(
            &DiskStore::open(directory.path()).expect("store opens"),
            source,
            b"old",
            instant(1),
        );
        let faults =
            PlannedFaults::one(FileOperation::SyncActivatedDirectory, io::ErrorKind::Other);
        let store = DiskStore::open_with_faults(directory.path(), faults.clone())
            .expect("faulted store opens");
        let token = stage_payload(&store, source, b"new");
        let metadata = metadata(source, b"new", instant(2));
        store.prepare(token, &metadata).expect("candidate prepares");

        let activated = store
            .activate(token, &metadata)
            .expect("pointer rename is the activation linearization point");
        faults.assert_consumed();
        assert_eq!(activated.slot, Slot::B);
        assert!(activated.metadata == metadata);
        assert!(!activated.requires_adoption);
        let next = store
            .begin_stage(source, Some(&activated))
            .expect("returned activation handle matches the installed candidate");
        store
            .discard(next, source)
            .expect("follow-up protected stage discards");

        let scan = store.scan(source).expect("snapshot scan succeeds");
        assert_eq!(read_candidate(&store, &scan.candidates[0]), b"new");
        assert!(!scan.candidates[0].requires_adoption);
    }

    #[test]
    fn append_capacity_failure_leaves_only_the_old_complete_snapshot() {
        let directory = TempDir::new().expect("temporary directory");
        let source = source(DiskKind::M3u, 8);
        activate_payload(
            &DiskStore::open(directory.path()).expect("store opens"),
            source,
            b"old",
            instant(1),
        );
        let faults = PlannedFaults::one(FileOperation::AppendStage, io::ErrorKind::WriteZero);
        let store =
            DiskStore::open_with_faults(directory.path(), faults).expect("faulted store opens");
        let token = store.begin_stage(source, None).expect("stage begins");
        assert_eq!(
            store.append(token, source, b"new"),
            Err(DiskError::Capacity)
        );
        store.discard(token, source).expect("stage discards");
        assert_eq!(
            read_candidate(
                &store,
                &store.scan(source).expect("scan succeeds").candidates[0]
            ),
            b"old"
        );
    }

    #[test]
    fn revalidation_is_manifest_only_and_interruption_is_atomic() {
        for fault in [
            None,
            Some(FileOperation::WriteRevalidation),
            Some(FileOperation::SyncRevalidation),
            Some(FileOperation::InstallRevalidation),
            Some(FileOperation::SyncRevalidatedDirectory),
        ] {
            let directory = TempDir::new().expect("temporary directory");
            let source = source(DiskKind::M3u, 9);
            let original_store = DiskStore::open(directory.path()).expect("store opens");
            let original = activate_payload(&original_store, source, b"unchanged", instant(1));
            let payload_path = original_store.layout().payload(source.kind, original.slot);
            let before = fs::read(&payload_path).expect("payload reads");
            drop(original_store);

            let store = match fault {
                Some(operation) => DiskStore::open_with_faults(
                    directory.path(),
                    PlannedFaults::one(operation, io::ErrorKind::Other),
                )
                .expect("faulted store opens"),
                None => DiskStore::open(directory.path()).expect("store opens"),
            };
            let candidate = store.scan(source).expect("scan succeeds").candidates[0].clone();
            let updated = store.revalidate(
                &candidate,
                instant(2),
                DiskValidators::new(Some("new-validator".to_owned()), None)
                    .expect("validator is valid"),
            );
            if fault.is_none() || fault == Some(FileOperation::SyncRevalidatedDirectory) {
                let updated = updated.expect("revalidation succeeds");
                assert_eq!(updated.metadata.validated_at, instant(2));
                let token = store
                    .begin_stage(source, Some(&updated))
                    .expect("the returned exact handle protects the revalidated slot");
                store
                    .discard(token, source)
                    .expect("protected stage discards");
            } else {
                assert!(updated.is_err());
            }
            assert_eq!(fs::read(&payload_path).expect("payload reads"), before);

            let restarted = DiskStore::open(directory.path()).expect("store restarts");
            let recovered = &restarted.scan(source).expect("scan succeeds").candidates[0];
            assert!(
                recovered.metadata.validated_at == instant(1)
                    || recovered.metadata.validated_at == instant(2)
            );
            if recovered.metadata.validated_at == instant(2) {
                assert_eq!(
                    recovered.metadata.validators.etag.as_deref(),
                    Some("new-validator")
                );
            } else {
                assert!(recovered.metadata.validators.etag.is_none());
            }
            assert_eq!(read_candidate(&restarted, recovered), b"unchanged");
        }
    }

    #[test]
    fn revalidation_refuses_to_bless_same_length_corrupt_payload_bytes() {
        let directory = TempDir::new().expect("temporary directory");
        let source = source(DiskKind::M3u, 36);
        let store = DiskStore::open(directory.path()).expect("store opens");
        let active = activate_payload(&store, source, b"original", instant(1));
        corrupt_payload(&store, &active);
        let candidate = store
            .scan(source)
            .expect("structural scan succeeds")
            .candidates[0]
            .clone();

        assert!(matches!(
            store.revalidate(
                &candidate,
                instant(2),
                DiskValidators::new(Some("must-not-stick".to_owned()), None)
                    .expect("validator is valid"),
            ),
            Err(DiskError::Corrupt)
        ));
        let manifest = read_manifest(&store.layout().manifest(source.kind, active.slot))
            .expect("original manifest remains readable");
        assert_eq!(manifest.metadata.validated_at, instant(1));
        assert!(manifest.metadata.validators.etag.is_none());
    }

    #[test]
    fn missing_active_manifest_or_payload_falls_back_without_losing_the_alternate() {
        for missing_manifest in [true, false] {
            let directory = TempDir::new().expect("temporary directory");
            let source = source(DiskKind::M3u, if missing_manifest { 37 } else { 38 });
            let store = DiskStore::open(directory.path()).expect("store opens");
            activate_payload(&store, source, b"fallback", instant(1));
            let active = activate_payload(&store, source, b"active", instant(2));
            let removed = if missing_manifest {
                store.layout().manifest(source.kind, active.slot)
            } else {
                store.layout().payload(source.kind, active.slot)
            };
            fs::remove_file(removed).expect("active artifact removes");

            let scan = store.scan(source).expect("snapshot scan succeeds");
            assert_eq!(scan.candidates.len(), 1);
            assert_eq!(read_candidate(&store, &scan.candidates[0]), b"fallback");
            let expected = if missing_manifest {
                SnapshotRecoveryReason::MissingManifest
            } else {
                SnapshotRecoveryReason::MissingPayload
            };
            assert!(scan.diagnostics.contains(&expected));
        }
    }

    #[test]
    fn oversized_and_torn_metadata_are_safely_classified() {
        let directory = TempDir::new().expect("temporary directory");
        let store = DiskStore::open(directory.path()).expect("store opens");
        let source = source(DiskKind::M3u, 10);
        let active = activate_payload(&store, source, b"payload", instant(1));
        fs::write(
            store.layout().manifest(source.kind, active.slot),
            vec![b'x'; (MAX_MANIFEST_BYTES + 1) as usize],
        )
        .expect("manifest corrupts");
        let scan = store.scan(source).expect("scan succeeds");
        assert!(scan.candidates.is_empty());
        assert!(
            scan.diagnostics
                .contains(&SnapshotRecoveryReason::CorruptManifest)
        );

        fs::write(
            store.layout().pointer(source.kind),
            vec![b'x'; (MAX_POINTER_BYTES + 1) as usize],
        )
        .expect("pointer corrupts");
        let scan = store.scan(source).expect("scan succeeds");
        assert!(
            scan.diagnostics
                .contains(&SnapshotRecoveryReason::CorruptActivePointer)
        );
    }

    #[test]
    fn discarding_stage_paused_at_manifest_install_prevents_recovery() {
        use std::sync::{
            Condvar, Mutex as StdMutex,
            atomic::{AtomicBool, Ordering as AtomicOrdering},
        };

        struct PauseAtInstallManifest {
            entered: StdMutex<bool>,
            entered_cv: Condvar,
            release: StdMutex<bool>,
            release_cv: Condvar,
            fail_discard_pointer: AtomicBool,
        }

        impl FaultInjector for PauseAtInstallManifest {
            fn check(&self, operation: FileOperation) -> io::Result<()> {
                if operation == FileOperation::InstallManifest {
                    *self.entered.lock().unwrap() = true;
                    self.entered_cv.notify_all();
                    let guard = self.release.lock().unwrap();
                    let _guard = self
                        .release_cv
                        .wait_while(guard, |released| !*released)
                        .unwrap();
                } else if operation == FileOperation::ReadDiscardPointer
                    && self
                        .fail_discard_pointer
                        .swap(false, AtomicOrdering::AcqRel)
                {
                    return Err(io::Error::other("injected pending discard fault"));
                }
                Ok(())
            }
        }

        let directory = TempDir::new().expect("temporary directory");
        let source = source(DiskKind::M3u, 77);
        let initial = DiskStore::open(directory.path()).expect("store opens");
        activate_payload(&initial, source, b"retained", instant(1));
        drop(initial);

        let gate = Arc::new(PauseAtInstallManifest {
            entered: StdMutex::new(false),
            entered_cv: Condvar::new(),
            release: StdMutex::new(false),
            release_cv: Condvar::new(),
            fail_discard_pointer: AtomicBool::new(true),
        });
        let store = Arc::new(
            DiskStore::open_with_faults(directory.path(), Arc::clone(&gate) as _)
                .expect("faulted store opens"),
        );
        let token = stage_payload(&store, source, b"cancelled");
        let meta = metadata(source, b"cancelled", instant(2));

        let prepare_handle = {
            let store = Arc::clone(&store);
            let meta = meta.clone();
            std::thread::spawn(move || store.prepare(token, &meta))
        };

        // Wait until `prepare` has installed the payload and is paused right
        // before installing the manifest.
        {
            let guard = gate.entered.lock().unwrap();
            let _guard = gate
                .entered_cv
                .wait_while(guard, |entered| !*entered)
                .unwrap();
        }

        // First discard transitions the record to `Discarding` and fails on
        // `ReadDiscardPointer`, deliberately leaving `manifest_temp` on disk
        // when `prepare` resumes.
        assert!(store.discard(token, source).is_err());
        assert!(store.layout().manifest_temp(source.kind, token).exists());

        // Release the paused preparation worker; the registry phase guard MUST
        // reject the cancelled stage even though `manifest_temp` still exists.
        *gate.release.lock().unwrap() = true;
        gate.release_cv.notify_all();
        assert_eq!(
            prepare_handle.join().expect("prepare thread joins"),
            Err(DiskError::Corrupt)
        );
        // Complete the pending discard and reopen: only `"retained"` exists.
        store
            .discard(token, source)
            .expect("discard retry succeeds");
        drop(store);

        let reopened = DiskStore::open(directory.path()).expect("store reopens");
        let scan = reopened.scan(source).expect("scan succeeds");
        assert_eq!(scan.candidates.len(), 1);
        assert_eq!(read_candidate(&reopened, &scan.candidates[0]), b"retained");
    }

    #[test]
    fn cancelled_prepare_cleans_up_recreated_temps_after_discard_completes() {
        use std::sync::{Condvar, Mutex as StdMutex};

        struct PauseAtOp {
            target: FileOperation,
            entered: StdMutex<bool>,
            entered_cv: Condvar,
            release: StdMutex<bool>,
            release_cv: Condvar,
        }

        impl FaultInjector for PauseAtOp {
            fn check(&self, operation: FileOperation) -> io::Result<()> {
                if operation == self.target {
                    *self.entered.lock().unwrap() = true;
                    self.entered_cv.notify_all();
                    let guard = self.release.lock().unwrap();
                    let _guard = self
                        .release_cv
                        .wait_while(guard, |released| !*released)
                        .unwrap();
                }
                Ok(())
            }
        }

        for pause_op in [FileOperation::WriteManifest, FileOperation::WritePointer] {
            let directory = TempDir::new().expect("temporary directory");
            let source = source(DiskKind::M3u, 88);
            let initial = DiskStore::open(directory.path()).expect("store opens");
            activate_payload(&initial, source, b"retained", instant(1));
            drop(initial);

            let gate = Arc::new(PauseAtOp {
                target: pause_op,
                entered: StdMutex::new(false),
                entered_cv: Condvar::new(),
                release: StdMutex::new(false),
                release_cv: Condvar::new(),
            });
            let store = Arc::new(
                DiskStore::open_with_faults(directory.path(), Arc::clone(&gate) as _)
                    .expect("faulted store opens"),
            );
            let token = stage_payload(&store, source, b"cancelled");
            let meta = metadata(source, b"cancelled", instant(2));

            let prepare_handle = {
                let store = Arc::clone(&store);
                let meta = meta.clone();
                std::thread::spawn(move || store.prepare(token, &meta))
            };
            {
                let guard = gate.entered.lock().unwrap();
                let _guard = gate
                    .entered_cv
                    .wait_while(guard, |entered| !*entered)
                    .unwrap();
            }

            // Discard finishes completely and removes the registry entry BEFORE
            // `prepare` creates its temp file.
            store.discard(token, source).expect("discard succeeds");

            *gate.release.lock().unwrap() = true;
            gate.release_cv.notify_all();
            assert_eq!(
                prepare_handle.join().expect("prepare thread joins"),
                Err(DiskError::Corrupt)
            );

            // Worker must clean up the manifest/pointer temporary it recreated.
            let remaining_transients: Vec<_> = fs::read_dir(store.layout().source_dir(source.kind))
                .expect("source dir reads")
                .filter_map(Result::ok)
                .filter(|entry| entry.file_name().to_str().is_some_and(is_transient_name))
                .collect();
            assert!(
                remaining_transients.is_empty(),
                "pause_op={pause_op:?} leaked transients: {remaining_transients:?}"
            );
        }
    }

    #[test]
    fn repetitive_content_takes_less_space_on_disk_and_reads_back_unchanged() {
        let directory = TempDir::new().expect("temporary directory");
        let store = DiskStore::open(directory.path()).expect("store opens");
        let source = source(DiskKind::M3u, 50);
        let playlist = b"#EXTINF:-1,Channel\nhttps://media.invalid/live\n".repeat(100);
        let active = activate_payload(&store, source, &playlist, instant(1));
        assert_eq!(read_candidate(&store, &active), playlist);
        let stored = fs::metadata(store.layout().payload(source.kind, active.slot))
            .expect("payload metadata reads")
            .len();
        assert!(stored < playlist.len() as u64 / 10, "stored {stored} bytes");

        let empty = activate_payload(&store, source, b"", instant(2));
        assert_eq!(read_candidate(&store, &empty), b"");
    }

    #[test]
    fn a_stage_opened_for_reading_rejects_more_bytes_and_still_activates() {
        let directory = TempDir::new().expect("temporary directory");
        let store = DiskStore::open(directory.path()).expect("store opens");
        let source = source(DiskKind::M3u, 51);
        let token = stage_payload(&store, source, b"complete");
        assert_eq!(
            store.append(token, source, b"late"),
            Err(DiskError::Corrupt)
        );
        let metadata = metadata(source, b"complete", instant(1));
        store.prepare(token, &metadata).expect("stage prepares");
        let active = store.activate(token, &metadata).expect("stage activates");
        assert_eq!(read_candidate(&store, &active), b"complete");
    }

    #[test]
    fn another_source_cannot_discard_or_prepare_a_stage() {
        let directory = TempDir::new().expect("temporary directory");
        let store = DiskStore::open(directory.path()).expect("store opens");
        let owner = source(DiskKind::M3u, 56);
        let other = source(DiskKind::M3u, 57);
        let token = store.begin_stage(owner, None).expect("stage begins");
        store
            .append(token, owner, b"first ")
            .expect("chunk appends");

        assert_eq!(store.discard(token, other), Err(DiskError::Corrupt));
        store
            .append(token, owner, b"second ")
            .expect("chunk appends");
        assert_eq!(
            store.prepare(token, &metadata(other, b"first second ", instant(1))),
            Err(DiskError::Corrupt)
        );
        store.append(token, owner, b"third").expect("chunk appends");

        let metadata = metadata(owner, b"first second third", instant(1));
        store.prepare(token, &metadata).expect("stage prepares");
        let active = store.activate(token, &metadata).expect("stage activates");
        assert_eq!(read_candidate(&store, &active), b"first second third");
    }

    #[test]
    fn a_raw_slot_from_an_older_version_stays_raw_until_a_refresh_replaces_it() {
        let directory = TempDir::new().expect("temporary directory");
        let store = DiskStore::open(directory.path()).expect("store opens");
        let source = source(DiskKind::M3u, 52);
        let payload_path = store.layout().payload(source.kind, Slot::A);
        let manifest_path = store.layout().manifest(source.kind, Slot::A);
        let key = blake3::Hash::from_bytes(source.key).to_hex();
        let checksum = blake3::hash(b"legacy").to_hex();
        fs::write(&payload_path, b"legacy").expect("raw payload writes");
        fs::write(
            &manifest_path,
            format!(
                r#"{{"version":1,"source_kind":"m3u","source_key":"{key}","decoded_bytes":6,"checksum":"{checksum}","validated_at":"2026-08-29T01:00:00Z"}}"#
            ),
        )
        .expect("version 1 manifest writes");
        fs::write(
            store.layout().pointer(source.kind),
            format!(r#"{{"version":1,"slot":"a","checksum":"{checksum}"}}"#),
        )
        .expect("pointer writes");

        let legacy = store.scan(source).expect("scan succeeds").candidates[0].clone();
        assert!(!legacy.requires_adoption);
        assert_eq!(read_candidate(&store, &legacy), b"legacy");

        let revalidated = store
            .revalidate(&legacy, instant(2), DiskValidators::default())
            .expect("raw slot revalidates");
        assert_eq!(fs::read(&payload_path).expect("payload reads"), b"legacy");
        assert_eq!(read_candidate(&store, &revalidated), b"legacy");
        // The candidate scanned before the revalidation still has the same content.
        for candidate in [legacy, revalidated.clone()] {
            let (stamp, _) = store
                .candidates_payload_stamp(std::slice::from_ref(&candidate))
                .expect("raw payload is stamped");
            let verified = store
                .verified_candidates_payload_stamp(&[candidate], &|| false)
                .expect("raw payload verifies");
            assert_eq!(verified.stamp, stamp);
        }

        let mut protected = revalidated;
        for (payload, hour) in [(b"second", 3), (b"third!", 4)] {
            let token = store
                .begin_stage(source, Some(&protected))
                .expect("refresh begins");
            store.append(token, source, payload).expect("chunk appends");
            let metadata = metadata(source, payload, instant(hour));
            store.prepare(token, &metadata).expect("refresh prepares");
            let refreshed = store.activate(token, &metadata).expect("refresh activates");
            assert_eq!(refreshed.slot, protected.slot.other());
            assert_eq!(read_candidate(&store, &protected).len(), 6);
            protected = refreshed;
        }
        assert_eq!(protected.slot, Slot::A);
        assert_eq!(read_candidate(&store, &protected), b"third!");
        let stored = fs::read(&payload_path).expect("payload reads");
        assert_eq!(
            zstd::decode_all(stored.as_slice()).expect("payload is a zstd frame"),
            b"third!"
        );
    }

    #[test]
    fn damaged_compressed_content_is_corrupt_and_does_not_block_the_next_refresh() {
        type Damage = fn(&[u8]) -> Vec<u8>;
        let content = b"active content";
        let damage: [(&str, Damage); 5] = [
            ("a window of 128 MiB", |frame| {
                // The window descriptor follows the magic number and the frame
                // header descriptor. Its top five bits hold the window log minus 10.
                assert_eq!(frame[5], (21 - 10) << 3);
                let mut frame = frame.to_vec();
                frame[5] = (27 - 10) << 3;
                frame
            }),
            ("not a frame", |frame| vec![0; frame.len()]),
            ("truncated", |frame| frame[..frame.len() - 4].to_vec()),
            ("trailing garbage", |frame| [frame, b"garbage"].concat()),
            ("more content than the manifest declares", |frame| {
                [frame, frame].concat()
            }),
        ];
        for (case, damaged) in damage {
            let directory = TempDir::new().expect("temporary directory");
            let store = DiskStore::open(directory.path()).expect("store opens");
            let source = source(DiskKind::M3u, 53);
            activate_payload(&store, source, b"fallback", instant(1));
            let active = activate_payload(&store, source, content, instant(2));
            let payload_path = store.layout().payload(source.kind, active.slot);
            let payload = damaged(&fs::read(&payload_path).expect("payload reads"));
            // Keep the stored length consistent so that only decoding can tell.
            let manifest = StoredManifest {
                metadata: active.metadata.clone(),
                format: PayloadFormat::Zstd {
                    stored_bytes: payload.len() as u64,
                },
            };
            fs::write(payload_path, payload).expect("damaged payload writes");
            fs::write(
                store.layout().manifest(source.kind, active.slot),
                encode_manifest(&manifest).expect("manifest encodes"),
            )
            .expect("manifest writes");

            assert_eq!(
                store
                    .revalidate(&active, instant(3), DiskValidators::default())
                    .err(),
                Some(DiskError::Corrupt),
                "{case}"
            );
            activate_payload(&store, source, b"refreshed", instant(4));
            let contents = store
                .scan(source)
                .expect("scan succeeds")
                .candidates
                .iter()
                .map(|candidate| read_candidate(&store, candidate))
                .collect::<Vec<_>>();
            assert_eq!(
                contents,
                [b"refreshed".to_vec(), b"fallback".to_vec()],
                "{case}"
            );
        }
    }

    #[test]
    fn verification_stops_at_the_declared_length() {
        let manifest = StoredManifest {
            metadata: metadata(source(DiskKind::M3u, 54), b"short", instant(1)),
            format: PayloadFormat::Raw,
        };
        // Reading past the first buffer fails with another error.
        let content = io::repeat(0)
            .take(IO_BUFFER_BYTES as u64)
            .chain(FailingDisk);
        assert_eq!(
            verify_content(content, &manifest, &|| false),
            Err(DiskError::Corrupt)
        );
    }

    #[test]
    fn a_failing_disk_or_exhausted_memory_is_not_reported_as_corruption() {
        for format in [PayloadFormat::Raw, PayloadFormat::Zstd { stored_bytes: 9 }] {
            let manifest = StoredManifest {
                metadata: metadata(source(DiskKind::M3u, 55), b"content", instant(1)),
                format,
            };
            assert_eq!(
                verify_content(FailingDisk, &manifest, &|| false),
                Err(DiskError::Unavailable)
            );
        }
        assert_eq!(
            map_decode(io::ErrorKind::OutOfMemory.into()),
            DiskError::Unavailable
        );
    }

    /// Changes the content without changing the payload's length.
    fn corrupt_payload(store: &DiskStore, candidate: &DiskCandidate) {
        let path = store
            .layout()
            .payload(candidate.metadata.source.kind, candidate.slot);
        let mut payload = fs::read(&path).expect("payload reads");
        *payload.last_mut().expect("payload has bytes") ^= 0xff;
        fs::write(path, payload).expect("damaged payload writes");
    }

    fn activate_payload(
        store: &DiskStore,
        source: DiskSource,
        payload: &[u8],
        validated_at: DateTime<Utc>,
    ) -> DiskCandidate {
        let token = stage_payload(store, source, payload);
        let metadata = metadata(source, payload, validated_at);
        store.prepare(token, &metadata).expect("stage prepares");
        store.activate(token, &metadata).expect("stage activates")
    }

    fn stage_payload(store: &DiskStore, source: DiskSource, payload: &[u8]) -> u64 {
        let token = store.begin_stage(source, None).expect("stage begins");
        for chunk in payload.chunks(2) {
            store.append(token, source, chunk).expect("chunk appends");
        }
        let mut staged = store.open_staged(token, source).expect("stage reopens");
        let mut observed = Vec::new();
        staged.read_to_end(&mut observed).expect("stage reads");
        assert_eq!(observed, payload);
        token
    }

    fn metadata(source: DiskSource, payload: &[u8], validated_at: DateTime<Utc>) -> DiskMetadata {
        DiskMetadata {
            source,
            decoded_bytes: payload.len() as u64,
            checksum: *blake3::hash(payload).as_bytes(),
            validated_at,
            validators: DiskValidators::default(),
        }
    }

    fn source(kind: DiskKind, discriminator: u8) -> DiskSource {
        DiskSource {
            kind,
            key: [discriminator; 32],
        }
    }

    fn instant(hour: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 8, 29, hour as u32, 0, 0)
            .single()
            .expect("fixture timestamp")
            + Duration::milliseconds(hour)
    }

    fn read_candidate(store: &DiskStore, candidate: &DiskCandidate) -> Vec<u8> {
        let mut reader = store.open_candidate(candidate).expect("candidate opens");
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).expect("candidate reads");
        bytes
    }

    fn persistent_file_count(store: &DiskStore, kind: DiskKind) -> usize {
        fs::read_dir(store.layout().source_dir(kind))
            .expect("source directory reads")
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| !is_transient_name(name))
            })
            .count()
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        fs::metadata(path)
            .expect("metadata reads")
            .permissions()
            .mode()
            & 0o777
    }
}
