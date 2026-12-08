//! How a device's Follows meet the Hub's: the order in which the Hub picks
//! one version of a Follow over another, what an item of the Hub's list is
//! to this device, and what a Follow is on the wire.
//!
//! Only the merge in this module tree decides which version wins, so the
//! order and the views it takes are private to it.

use std::{
    cmp::Ordering,
    fmt::{self, Debug, Formatter},
};

use serde::Serialize;
use serde_json::Value;

use super::{
    Follow, FollowStamp, FollowState, FollowTarget, FollowText, HubMark, Identity, Kind, Offer,
    RAW_BYTES, Revision, follow_text,
};
use crate::domain::hub::received::whole_number;

/// One version of a Follow, as the Hub compares two: borrowed, so an item
/// this device cannot keep can still be compared with one it can.
#[derive(Clone, Copy)]
pub(super) struct HubVersion<'a> {
    pub(super) state: FollowState,
    pub(super) revision: u64,
    pub(super) updated_at: &'a str,
    pub(super) value: &'a str,
}

impl Debug for HubVersion<'_> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("HubVersion")
            .field("state", &self.state)
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}

/// The order in which the Hub keeps versions of one Follow: `Greater` when
/// the Hub, holding `b`, replaces it with `a`; `Equal` only for the very
/// same version. It is the `WHERE` of the Hub's merge (`hub/src/follows.ts`,
/// `mergeFollows`): the higher revision; on an equal one a removal over a
/// Follow; then the later `updatedAt`; then the greater value. Text
/// compares bytewise, which is `str` order and SQLite's BINARY collation on
/// UTF-8, so this agrees with the SQL byte for byte.
pub(super) fn hub_order(a: HubVersion<'_>, b: HubVersion<'_>) -> Ordering {
    let removed = |version: HubVersion<'_>| version.state == FollowState::Removed;
    (a.revision.cmp(&b.revision))
        .then_with(|| removed(a).cmp(&removed(b)))
        .then_with(|| (a.updated_at, a.value).cmp(&(b.updated_at, b.value)))
}

/// Whether the Hub, holding `held`, replaces it with `offered`. Equal
/// versions give false, as the SQL updates nothing.
pub(super) fn hub_prefers(offered: HubVersion<'_>, held: HubVersion<'_>) -> bool {
    hub_order(offered, held) == Ordering::Greater
}

impl Follow {
    /// Its version as the Hub compares it. A Follow no Hub was offered is
    /// active at revision 1.
    pub(super) fn hub_version(&self) -> HubVersion<'_> {
        HubVersion {
            state: self.state(),
            revision: self.revision().get(),
            updated_at: self.updated_at.as_str(),
            value: self.value(),
        }
    }

    /// The text the Hub stores as its `value`.
    pub(super) fn value(&self) -> &str {
        match &self.target {
            FollowTarget::Team(text) | FollowTarget::Phrase(text) => text.as_str(),
            FollowTarget::Sport(id) => id.as_str(),
            FollowTarget::Channel { name, .. } => name.as_str(),
        }
    }
}

/// One Follow as an item of a POST to the Hub: the one place this device
/// spells the Hub's fields, beside [`read_fields`], which reads them back.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WireFollow<'a> {
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    group: Option<&'a str>,
    value: &'a str,
    state: &'static str,
    revision: u64,
    updated_at: &'a str,
}

impl Follow {
    /// This Follow as one item of a POST to the Hub, as JSON text.
    pub fn hub_item(&self) -> String {
        let (kind, group) = match &self.target {
            FollowTarget::Team(_) => ("team", None),
            FollowTarget::Phrase(_) => ("phrase", None),
            FollowTarget::Sport(_) => ("sport", None),
            FollowTarget::Channel { group, .. } => ("channel", Some(group.as_str())),
        };
        let item = WireFollow {
            kind,
            group,
            value: self.value(),
            state: match self.state() {
                FollowState::Active => "active",
                FollowState::Removed => "removed",
            },
            revision: self.revision().get(),
            updated_at: self.updated_at.as_str(),
        };
        serde_json::to_string(&item).expect("strings and an integer serialize")
    }
}

/// One item of the Hub's list of Follows, or of a POST's reply, as this
/// device reads it. Each is read alone, so an item the device cannot keep
/// spoils only itself. `Debug` shows what it was read as, never its text.
#[derive(Clone)]
pub struct HubFollow {
    read: Read,
}

#[derive(Clone)]
enum Read {
    /// A team or title this device keeps exactly as the Hub holds it,
    /// marked [`HubMark::Held`]. The only form the device ever adopts, and
    /// it adopts it whole.
    Kept(Follow),
    /// A team or title whose identity is known but which this build would
    /// not keep as it is: a value from older, wider limits, a stamp in
    /// another form, a group on a team. Its state is read alone, so a row
    /// that says it is removed is known removed even when its version
    /// cannot be compared.
    Unrepresentable {
        identity: Identity,
        state: Option<FollowState>,
        /// `None` unless every field of its version can be compared.
        seen: Option<Seen>,
    },
    /// A team or title, or an item of no readable kind, whose identity
    /// cannot be told: it may be any Follow the device holds. A value
    /// longer than the outbound screen reads is one, refused before it is
    /// normalized, so one item cannot make a read costly.
    Unreadable,
    /// A Sport, a Channel or a kind this build does not know: never one
    /// identity with a team or a title.
    Other,
}

/// What, beside its state, can be compared of an item this build does not
/// keep.
#[derive(Clone)]
struct Seen {
    revision: u64,
    updated_at: String,
    value: String,
}

impl Seen {
    fn version(&self, state: FollowState) -> HubVersion<'_> {
        HubVersion {
            state,
            revision: self.revision,
            updated_at: &self.updated_at,
            value: &self.value,
        }
    }
}

/// What an item of the Hub's list was read as, with nothing of its text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HubFollowKind {
    Kept,
    Unrepresentable,
    Unreadable,
    Other,
}

impl HubFollow {
    /// One item as JSON text, read on its own as the Hub's list holds it:
    /// a field this build does not name is passed over, never refused.
    ///
    /// It is read as a JSON value, not a typed struct, so that one field of
    /// the wrong type spoils only what needs that field: a `state` of `1`
    /// still leaves the item's identity known.
    pub fn read(item: &str) -> Self {
        let read = match serde_json::from_str::<Value>(item) {
            Ok(Value::Object(fields)) => read_fields(&fields),
            _ => Read::Unreadable,
        };
        Self { read }
    }

    pub fn kind(&self) -> HubFollowKind {
        match self.read {
            Read::Kept(_) => HubFollowKind::Kept,
            Read::Unrepresentable { .. } => HubFollowKind::Unrepresentable,
            Read::Unreadable => HubFollowKind::Unreadable,
            Read::Other => HubFollowKind::Other,
        }
    }

    /// The Follow it holds, when this device keeps it.
    pub(super) fn kept(&self) -> Option<&Follow> {
        match &self.read {
            Read::Kept(follow) => Some(follow),
            _ => None,
        }
    }

    /// Its version, when every field of it can be compared.
    pub(super) fn version(&self) -> Option<HubVersion<'_>> {
        match &self.read {
            Read::Kept(follow) => Some(follow.hub_version()),
            Read::Unrepresentable {
                state: Some(state),
                seen: Some(seen),
                ..
            } => Some(seen.version(*state)),
            Read::Unrepresentable { .. } => None,
            Read::Unreadable | Read::Other => None,
        }
    }

    /// Whether it says it is removed, whatever else of it can be read.
    pub(super) fn removed(&self) -> bool {
        match &self.read {
            Read::Kept(follow) => follow.state() == FollowState::Removed,
            Read::Unrepresentable { state, .. } => *state == Some(FollowState::Removed),
            Read::Unreadable | Read::Other => false,
        }
    }

    /// Whether it is known to have `follow`'s identity.
    pub(super) fn is_of(&self, follow: &Follow) -> bool {
        self.identity() == Some(&follow.identity)
    }

    /// The identity it has, when it can be told.
    pub(super) fn identity(&self) -> Option<&Identity> {
        match &self.read {
            Read::Kept(follow) => Some(&follow.identity),
            Read::Unrepresentable { identity, .. } => Some(identity),
            Read::Unreadable | Read::Other => None,
        }
    }
}

impl Debug for HubFollow {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "HubFollow({:?})", self.kind())
    }
}

fn read_fields(fields: &serde_json::Map<String, Value>) -> Read {
    let (kind, target): (Kind, fn(FollowText) -> FollowTarget) =
        match fields.get("kind").and_then(Value::as_str) {
            Some("team") => (Kind::Team, FollowTarget::Team),
            Some("phrase") => (Kind::Phrase, FollowTarget::Phrase),
            Some(_) => return Read::Other,
            None => return Read::Unreadable,
        };
    let Some(value) =
        (fields.get("value").and_then(Value::as_str)).filter(|value| value.len() <= RAW_BYTES)
    else {
        return Read::Unreadable;
    };
    let state = match fields.get("state").and_then(Value::as_str) {
        Some("active") => Some(FollowState::Active),
        Some("removed") => Some(FollowState::Removed),
        _ => None,
    };
    // A whole number as the Hub's `z.number().int()` takes it, `1.0`
    // included; an integer above the device's ceiling is still read, so
    // it can be compared.
    let number = fields.get("revision").and_then(Value::as_number);
    let revision = number.and_then(|number| number.as_u64().or_else(|| whole_number(number)));
    // Kept only as the Hub writes it, an integer: a fraction or an
    // exponent can round while it is parsed (`0.9999999999999999` reads
    // as 1).
    let written = number.and_then(serde_json::Number::as_u64);
    let updated_at = fields.get("updatedAt").and_then(Value::as_str);
    let kept = (|| {
        if fields.contains_key("group") {
            return None;
        }
        let offer = Offer {
            state: state?,
            revision: Revision::new(written?)?,
            mark: HubMark::Held,
        };
        Some(Follow::offered(
            target(FollowText::stored(value)?),
            offer,
            FollowStamp::stored(updated_at?)?,
        ))
    })();
    match kept {
        Some(follow) => Read::Kept(follow),
        None => Read::Unrepresentable {
            identity: Identity {
                kind,
                group: String::new(),
                key: follow_text(value),
            },
            state,
            seen: revision.zip(updated_at).map(|(revision, updated_at)| Seen {
                revision,
                updated_at: updated_at.to_owned(),
                value: value.to_owned(),
            }),
        },
    }
}
