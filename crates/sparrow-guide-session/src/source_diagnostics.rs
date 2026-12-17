use crate::{FollowsDiagnostics, HubDiagnostics};
use chrono::{DateTime, SecondsFormat, Utc};
use sparrow_core::{
    CatalogGeneration, CatalogStatus, EpgFailureKind, M3uFailureKind, SafeFailure,
    SnapshotOperation, SnapshotRecoveryReason, SourceAccessError, SourceKind, SourceReadError,
    SourceState, StoreError,
};

// The `sparrow-safe-diagnostics/v1` status projection, with counts of the rows
// loaded by this Guide.
// The sheet displays and copies one snapshot captured when Diagnostics opens.
pub fn safe_source_diagnostics(
    status: &CatalogStatus,
    families: usize,
    groups: usize,
    followed: u16,
    follows: FollowsDiagnostics,
    hub: HubDiagnostics,
) -> String {
    let configuration = status.configuration();
    let configured = |present| if present { "configured" } else { "absent" };
    let mut lines = vec![
        "sparrow-safe-diagnostics/v1".to_owned(),
        format!(
            "catalog.generation={}",
            status.generation().map_or_else(
                || "unavailable".to_owned(),
                |generation| generation.get().to_string()
            )
        ),
        format!(
            "configuration.m3u={}",
            configured(configuration.is_configured())
        ),
        format!("configuration.epg={}", configured(configuration.has_epg())),
    ];
    source_diagnostic_lines(&mut lines, "m3u", status.m3u());
    if let Some(epg) = status.epg() {
        source_diagnostic_lines(&mut lines, "epg", epg);
    } else {
        lines.push("epg.state=not-configured".into());
    }
    lines.push(format!("guide.loaded-families={families}"));
    lines.push(format!("guide.loaded-groups={groups}"));
    lines.push(format!("home.followed={followed}"));
    lines.extend(follows.copied_lines());
    lines.extend(hub.copied_lines());
    lines.join("\n")
}

fn source_diagnostic_lines(lines: &mut Vec<String>, prefix: &str, state: &SourceState) {
    let field = |name, value| format!("{prefix}.{name}={value}");
    match state {
        SourceState::Fresh { validated_at } => {
            lines.push(field("state", "fresh".into()));
            lines.push(field(
                "validated-at",
                diagnostic_time(Some(*validated_at), "none"),
            ));
        }
        SourceState::Stale {
            validated_at,
            next_attempt_at,
        } => {
            lines.push(field("state", "stale".into()));
            lines.push(field(
                "validated-at",
                diagnostic_time(Some(*validated_at), "none"),
            ));
            lines.push(field(
                "next-attempt-at",
                diagnostic_time(*next_attempt_at, "unscheduled"),
            ));
        }
        SourceState::Unavailable { failure } => {
            lines.push(field("state", "unavailable".into()));
            if let Some(failure) = failure {
                failure_diagnostic_lines(lines, prefix, failure);
            } else {
                lines.push(field("failure", "none".into()));
            }
        }
        SourceState::Refreshing {
            validated_at,
            started_at,
        } => {
            lines.push(field("state", "refreshing".into()));
            lines.push(field(
                "validated-at",
                diagnostic_time(*validated_at, "none"),
            ));
            lines.push(field(
                "started-at",
                diagnostic_time(Some(*started_at), "none"),
            ));
        }
        SourceState::Deferred {
            validated_at,
            deferred_at,
        } => {
            lines.push(field("state", "deferred".into()));
            lines.push(field(
                "validated-at",
                diagnostic_time(*validated_at, "none"),
            ));
            lines.push(field(
                "deferred-at",
                diagnostic_time(Some(*deferred_at), "none"),
            ));
        }
        SourceState::Failed {
            validated_at,
            next_attempt_at,
            failure,
        } => {
            lines.push(field("state", "failed".into()));
            lines.push(field(
                "validated-at",
                diagnostic_time(*validated_at, "none"),
            ));
            failure_diagnostic_lines(lines, prefix, failure);
            lines.push(field(
                "next-attempt-at",
                diagnostic_time(Some(*next_attempt_at), "none"),
            ));
        }
    }
}

fn diagnostic_time(at: Option<DateTime<Utc>>, absent: &str) -> String {
    at.map_or_else(
        || absent.to_owned(),
        |at| at.to_rfc3339_opts(SecondsFormat::Millis, true),
    )
}

fn failure_diagnostic_lines(lines: &mut Vec<String>, prefix: &str, failure: &SafeFailure) {
    let (tag, kind) = match failure {
        SafeFailure::SourceAccess { kind, .. } => ("source-access", *kind),
        SafeFailure::SourceRead { kind, .. } => ("source-read", *kind),
        SafeFailure::Snapshot { kind, .. } => ("snapshot", *kind),
        SafeFailure::SnapshotRecovery { kind, .. } => ("snapshot-recovery", *kind),
        SafeFailure::DecodedLimitExceeded { kind, .. } => ("decoded-limit-exceeded", *kind),
        SafeFailure::InvalidEncoding { kind } => ("invalid-encoding", *kind),
        SafeFailure::InvalidFormat { .. } => ("invalid-format", SourceKind::M3u),
        SafeFailure::InvalidEpgFormat { .. } => ("invalid-epg-format", SourceKind::Epg),
        SafeFailure::NoPlayableChannels => ("no-playable-channels", SourceKind::M3u),
        SafeFailure::NoEpgChannels => ("no-epg-channels", SourceKind::Epg),
    };
    let field = |name, value| format!("{prefix}.{name}={value}");
    lines.push(field("failure", tag.to_owned()));
    lines.push(field(
        "failure-source",
        match kind {
            SourceKind::M3u => "m3u",
            SourceKind::Epg => "epg",
        }
        .to_owned(),
    ));
    match failure {
        SafeFailure::SourceAccess {
            reason,
            retry_after,
            ..
        } => {
            let reason = match reason {
                SourceAccessError::Unavailable => "unavailable",
                SourceAccessError::Rejected => "rejected",
                SourceAccessError::TimedOut => "timed-out",
                SourceAccessError::InvalidResponse => "invalid-response",
            };
            lines.push(field("failure-reason", reason.into()));
            lines.push(field(
                "retry-after-seconds",
                retry_after.map_or_else(
                    || "none".into(),
                    |delay| {
                        delay
                            .as_secs()
                            .min(CatalogGeneration::MAX_SAFE_INTEGER)
                            .to_string()
                    },
                ),
            ));
        }
        SafeFailure::SourceRead { reason, .. } => {
            let reason = match reason {
                SourceReadError::Interrupted => "interrupted",
                SourceReadError::InvalidBody => "invalid-body",
            };
            lines.push(field("failure-reason", reason.into()));
        }
        SafeFailure::Snapshot {
            operation, reason, ..
        } => {
            let operation = match operation {
                SnapshotOperation::ScanCandidates => "scan-candidates",
                SnapshotOperation::OpenCandidate => "open-candidate",
                SnapshotOperation::AdoptCandidate => "adopt-candidate",
                SnapshotOperation::RevalidateCandidate => "revalidate-candidate",
                SnapshotOperation::BeginStage => "begin-stage",
                SnapshotOperation::WriteStage => "write-stage",
                SnapshotOperation::ReadStage => "read-stage",
                SnapshotOperation::PrepareActivation => "prepare-activation",
                SnapshotOperation::Activate => "activate",
                SnapshotOperation::Discard => "discard",
            };
            let reason = match reason {
                StoreError::Unavailable => "unavailable",
                StoreError::Capacity => "capacity",
                StoreError::Corrupt => "corrupt",
            };
            lines.push(field("failure-operation", operation.into()));
            lines.push(field("failure-reason", reason.into()));
        }
        SafeFailure::SnapshotRecovery { reason, .. } => {
            let reason = match reason {
                SnapshotRecoveryReason::MissingActivePointer => "missing-active-pointer",
                SnapshotRecoveryReason::CorruptActivePointer => "corrupt-active-pointer",
                SnapshotRecoveryReason::MissingManifest => "missing-manifest",
                SnapshotRecoveryReason::CorruptManifest => "corrupt-manifest",
                SnapshotRecoveryReason::MissingPayload => "missing-payload",
                SnapshotRecoveryReason::SourceMismatch => "source-mismatch",
                SnapshotRecoveryReason::LengthMismatch => "length-mismatch",
                SnapshotRecoveryReason::ChecksumMismatch => "checksum-mismatch",
            };
            lines.push(field("failure-reason", reason.into()));
        }
        SafeFailure::DecodedLimitExceeded { limit_bytes, .. } => {
            lines.push(field("limit-bytes", limit_bytes.to_string()));
        }
        SafeFailure::InvalidFormat { entry, reason } => {
            let reason = match reason {
                M3uFailureKind::MissingHeader => "missing-header",
                M3uFailureKind::MalformedMetadata => "malformed-metadata",
                M3uFailureKind::UnterminatedQuote => "unterminated-quote",
                M3uFailureKind::IncompleteEntry => "incomplete-entry",
                M3uFailureKind::EmptyName => "empty-name",
                M3uFailureKind::UnexpectedLocation => "unexpected-location",
                M3uFailureKind::UnsupportedPlaybackSource => "unsupported-playback-source",
            };
            lines.push(field(
                "entry",
                entry.map_or_else(|| "none".into(), |entry| entry.to_string()),
            ));
            lines.push(field("failure-reason", reason.into()));
        }
        SafeFailure::InvalidEpgFormat { reason } => {
            let reason = match reason {
                EpgFailureKind::MalformedXml => "malformed-xml",
            };
            lines.push(field("failure-reason", reason.into()));
        }
        SafeFailure::InvalidEncoding { .. }
        | SafeFailure::NoPlayableChannels
        | SafeFailure::NoEpgChannels => {}
    }
}
