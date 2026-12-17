//! Where the owner's Hub is, the device token it accepts, and whether the
//! owner shares this device's Watch History with it.
//!
//! A Hub is an optional service the owner runs for themselves. Sparrow works
//! fully without one. The settings are stored like the Source locations: in
//! the private directory, mode 0600, never formatted. No OS secret store
//! exists on any platform Sparrow runs on.
//!
//! The consent to share is kept in the same record as the settings it was
//! given for, so a Save of other settings, which replaces the record, and a
//! Remove, which deletes it, take it with them: no second write has to
//! follow, fail or be forgotten.

use std::{
    fmt::{self, Debug, Formatter},
    path::Path,
};

use serde::{Deserialize, Serialize};
use url::{Host, Position, Url};

use std::fs::File;

use crate::{
    config_store::{
        ConfigurationStoreError, activate_private_file, open_private_directory, read_private_file,
        remove_abandoned_pending, sync_private_directory, unlink_private_file,
    },
    hub_draft::HubDraft,
    hub_sync::SharingId,
};

const HUB_FILE: &str = "hub-v1.json";
const PENDING_FILE: &str = ".hub-v1.pending";
const VERSION: u8 = 1;
const MAX_ADDRESS_BYTES: usize = 2048;
/// The Hub accepts a Bearer token of 1 to 512 printable ASCII characters
/// without spaces (`hub/src/auth.ts`).
const MAX_TOKEN_BYTES: usize = 512;
const MAX_RECORD_BYTES: u64 = 4096;
/// The record around its values, a consent's UUID included.
const RECORD_FRAME: &str = r#"{"version":1,"address":"","token":"","sharing":""}"#;
const RECORD_FRAME_BYTES: usize = RECORD_FRAME.len() + 36;
// An address holds no byte JSON escapes, and a token byte escapes to at most
// two, so the longest record fits and `save` never writes what `load`
// refuses.
const _: () = assert!(
    RECORD_FRAME_BYTES + MAX_ADDRESS_BYTES + 2 * MAX_TOKEN_BYTES <= MAX_RECORD_BYTES as usize
);

/// The origin of the owner's Hub: `https://` with a host and an optional
/// port, or `http://` on this device only, for a Hub run locally.
///
/// Plain HTTP to another host would put the device token on the wire, so it
/// is refused. "This device" is the host `localhost` or a loopback IP literal
/// (`127.0.0.0/8`, `::1`), and nothing else.
///
/// What is typed is what is used: the text must already be the origin, in
/// printable ASCII, with a host of letters, digits, `-` and `.` or a
/// bracketed IPv6 literal. Only the case of the scheme and host, one
/// trailing `/` and a typed default port may differ from the origin URL
/// parsing gives. Anything that parsing would repair or drop is refused: a
/// path, query, fragment or user name, a backslash, percent-encoding, and
/// any character outside ASCII (an internationalized name is typed in its
/// `xn--` form). Two addresses are the same Hub only when scheme, host and
/// port all match. It formats as `HubAddress(<private>)`.
#[derive(Clone, Eq, PartialEq)]
pub struct HubAddress(Url);

impl HubAddress {
    /// The address field as typed, its ends trimmed of ASCII whitespace
    /// only: any other character is part of what was typed.
    fn from_draft(text: &str) -> Result<Self, HubDraftError> {
        Self::parse(text.trim_ascii())
    }

    pub(crate) fn is_blank(typed: &str) -> bool {
        typed.trim_ascii().is_empty()
    }

    /// The Hub an address field names as typed: with nothing typed, the saved
    /// one.
    pub(crate) fn in_draft(saved: Option<&Self>, typed: &str) -> Result<Self, HubDraftError> {
        match (Self::is_blank(typed), saved) {
            (false, _) => Self::from_draft(typed),
            (true, Some(saved)) => Ok(saved.clone()),
            (true, None) => Err(HubDraftError::AddressRequired),
        }
    }

    /// A stored address, which `save` wrote in its serialized form.
    fn from_record(text: &str) -> Option<Self> {
        Self::parse(text)
            .ok()
            .filter(|address| address.0.as_str() == text)
    }

    fn parse(text: &str) -> Result<Self, HubDraftError> {
        // `Url::parse` drops a tab or line break inside the text, so a token
        // pasted after a line break would join the host and be looked up.
        if text.len() > MAX_ADDRESS_BYTES || !text.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(HubDraftError::AddressInvalid);
        }
        let url = Url::parse(text).map_err(|_| HubDraftError::AddressInvalid)?;
        // The serialized form is what is stored and sent.
        if url.as_str().len() > MAX_ADDRESS_BYTES {
            return Err(HubDraftError::AddressInvalid);
        }
        let loopback = match url.host() {
            Some(Host::Domain(domain)) => {
                if !domain
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'.')
                {
                    return Err(HubDraftError::AddressInvalid);
                }
                domain == "localhost"
            }
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            None => return Err(HubDraftError::AddressInvalid),
        };
        if !Self::typed_as_origin(text, &url) {
            return Err(HubDraftError::AddressInvalid);
        }
        match url.scheme() {
            "https" => Ok(Self(url)),
            "http" if loopback => Ok(Self(url)),
            "http" => Err(HubDraftError::AddressInsecure),
            _ => Err(HubDraftError::AddressInvalid),
        }
    }

    /// Whether `text` is the origin `url` parsed to, but for the case of its
    /// scheme and host, one trailing `/` and a typed default port.
    fn typed_as_origin(text: &str, url: &Url) -> bool {
        let text = text.strip_suffix('/').unwrap_or(text);
        let Some((scheme, authority)) = text.split_once("://") else {
            return false;
        };
        let default_port = match url.scheme() {
            "https" => ":443",
            "http" => ":80",
            _ => return false,
        };
        let authority = authority.to_ascii_lowercase();
        let authority = authority.strip_suffix(default_port).unwrap_or(&authority);
        // The serialized URL is the origin and a `/` path.
        url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
            && url.origin().ascii_serialization()
                == format!("{}://{authority}", scheme.to_ascii_lowercase())
    }

    /// The host, and the port when it is not the scheme's own, for the
    /// Sources sheet. Nothing else may show or log it.
    pub fn host(&self) -> &str {
        &self.0[Position::BeforeHost..Position::AfterPort]
    }

    /// The scheme, host and port, for the Sources sheet, where `http` and
    /// `https` on this device must be told apart. Nothing else may show or
    /// log it.
    pub fn origin(&self) -> &str {
        &self.0[..Position::AfterPort]
    }

    /// The URL of a route on this Hub, from an absolute path.
    pub fn route(&self, path: &str) -> Url {
        let mut url = self.0.clone();
        url.set_path(path);
        url
    }
}

impl Debug for HubAddress {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("HubAddress(<private>)")
    }
}

/// The device token the Hub accepts: 1 to 512 characters from `!` to `~`.
/// Only the header that carries it reads it. It formats as
/// `HubToken(<private>)`.
#[derive(Clone, Eq, PartialEq)]
pub struct HubToken(String);

impl HubToken {
    /// The token field as typed. Spaces are easily copied with a token, so
    /// surrounding ASCII whitespace is trimmed.
    fn from_draft(text: &str) -> Result<Self, HubDraftError> {
        Self::parse(text.trim_ascii())
    }

    fn parse(text: &str) -> Result<Self, HubDraftError> {
        if text.is_empty()
            || text.len() > MAX_TOKEN_BYTES
            || !text.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
        {
            return Err(HubDraftError::TokenInvalid);
        }
        Ok(Self(text.to_owned()))
    }

    /// The `Authorization` header's value. Mark the header sensitive.
    pub fn authorization(&self) -> String {
        format!("Bearer {}", self.0)
    }
}

impl Debug for HubToken {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("HubToken(<private>)")
    }
}

/// A Hub's address and the device token entered for it. Two are equal when
/// the origin and the token are.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HubSettings {
    address: HubAddress,
    token: HubToken,
}

impl HubSettings {
    /// The settings a Save would send and store, from the fields as typed.
    /// Nothing else makes them, so a token is sent nowhere but to the Hub it
    /// was typed for, whatever the caller believes: see [`HubDraft`].
    ///
    /// An address field that is empty or holds only ASCII whitespace keeps
    /// the saved address. Only an empty token field keeps the saved token,
    /// and only for the address it was entered for. A token field holding
    /// only spaces is an invalid token.
    pub fn from_draft(saved: Option<&Self>, draft: &HubDraft) -> Result<Self, HubDraftError> {
        let address = HubAddress::in_draft(saved.map(Self::address), draft.address())?;
        let token = match (draft.token_for(&address)?, saved) {
            (Some(typed), _) => HubToken::from_draft(typed)?,
            (None, Some(saved)) if saved.address == address => saved.token.clone(),
            (None, Some(_)) => return Err(HubDraftError::TokenForNewAddress),
            (None, None) => return Err(HubDraftError::TokenRequired),
        };
        Ok(Self { address, token })
    }

    pub const fn address(&self) -> &HubAddress {
        &self.address
    }

    pub const fn token(&self) -> &HubToken {
        &self.token
    }
}

/// The Hub settings record: the saved settings, and the owner's consent to
/// share this device's Watch History with them, when given. Only these
/// methods make one, and none carries a consent over to other settings.
/// `Debug` shows neither the token, the host nor the consent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredHub {
    settings: HubSettings,
    sharing: Option<SharingId>,
}

impl StoredHub {
    /// Settings saved where none were: nothing is shared with them.
    pub const fn new(settings: HubSettings) -> Self {
        Self {
            settings,
            sharing: None,
        }
    }

    /// The record a Save of `settings` writes in place of this one. The
    /// consent stays only when they are these same settings.
    #[must_use]
    pub fn replaced_by(&self, settings: HubSettings) -> Self {
        Self {
            sharing: self.sharing.clone().filter(|_| settings == self.settings),
            settings,
        }
    }

    /// The record with sharing turned on, under a new consent unless it
    /// already is, or off.
    #[must_use]
    pub fn share(&self, on: bool) -> Self {
        Self {
            settings: self.settings.clone(),
            sharing: on.then(|| self.sharing.clone().unwrap_or_else(SharingId::random)),
        }
    }

    pub const fn settings(&self) -> &HubSettings {
        &self.settings
    }

    /// The consent in force, while sharing is on.
    pub const fn consent(&self) -> Option<&SharingId> {
        self.sharing.as_ref()
    }
}

/// What is wrong with the Hub fields as typed. Holds no typed text.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum HubDraftError {
    #[error("the Hub address is missing")]
    AddressRequired,
    #[error("the Hub address is not an origin")]
    AddressInvalid,
    #[error("the Hub address uses plain HTTP to another device")]
    AddressInsecure,
    #[error("the device token is missing")]
    TokenRequired,
    /// No token was typed for this address: none at all, or one typed for
    /// another.
    #[error("a new Hub address needs its device token")]
    TokenForNewAddress,
    #[error("the device token has characters the Hub does not accept")]
    TokenInvalid,
}

/// The Hub settings could not be read or written. Holds no path or value.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("the Hub settings storage is unavailable")]
pub struct HubSettingsUnavailable;

impl From<ConfigurationStoreError> for HubSettingsUnavailable {
    fn from(_: ConfigurationStoreError) -> Self {
        Self
    }
}

/// Whether a Save or Remove that reached the disk is known to survive a
/// crash. Either way the change is in place and in use.
#[must_use]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Durability {
    Durable,
    /// Confirming the change failed: a crash now could undo it.
    Uncertain,
}

impl Durability {
    pub(crate) fn of(synced: Result<(), ConfigurationStoreError>) -> Self {
        match synced {
            Ok(()) => Self::Durable,
            Err(_) => Self::Uncertain,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HubRecord {
    version: u8,
    address: String,
    token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sharing: Option<String>,
}

/// A record that does not hold valid settings in their stored form is corrupt.
/// A pending record a killed process left behind holds a token, so it goes.
pub(crate) fn load(root: &Path) -> Result<Option<StoredHub>, ConfigurationStoreError> {
    remove_abandoned_pending(&root.join(PENDING_FILE))?;
    let Some(bytes) = read_private_file(&root.join(HUB_FILE), MAX_RECORD_BYTES)? else {
        return Ok(None);
    };
    let record: HubRecord =
        serde_json::from_slice(&bytes).map_err(|_| ConfigurationStoreError::Corrupt)?;
    if record.version != VERSION {
        return Err(ConfigurationStoreError::Corrupt);
    }
    let address = HubAddress::from_record(&record.address);
    let token = HubToken::parse(&record.token);
    let sharing = match record.sharing {
        Some(id) => Some(SharingId::parse(&id).ok_or(ConfigurationStoreError::Corrupt)?),
        None => None,
    };
    match (address, token) {
        (Some(address), Ok(token)) => Ok(Some(StoredHub {
            settings: HubSettings { address, token },
            sharing,
        })),
        _ => Err(ConfigurationStoreError::Corrupt),
    }
}

/// How a write makes the private directory durable. Tests fail it.
pub(crate) type SyncDirectory = fn(&File) -> Result<(), ConfigurationStoreError>;

/// Once the record is renamed into place it is the saved settings, whatever
/// the directory sync says after.
pub(crate) fn save(root: &Path, stored: &StoredHub) -> Result<Durability, ConfigurationStoreError> {
    save_with_directory_sync(root, stored, sync_private_directory)
}

fn save_with_directory_sync(
    root: &Path,
    stored: &StoredHub,
    sync: SyncDirectory,
) -> Result<Durability, ConfigurationStoreError> {
    let settings = &stored.settings;
    // The compile-time bound above keeps this within `MAX_RECORD_BYTES`.
    let bytes = serde_json::to_vec(&HubRecord {
        version: VERSION,
        // The serialized form, which `from_record` reads back.
        address: settings.address.0.as_str().to_owned(),
        token: settings.token.0.clone(),
        sharing: stored.sharing.as_ref().map(|id| id.stored().to_owned()),
    })
    .map_err(|_| ConfigurationStoreError::Corrupt)?;
    let directory = activate_private_file(root, HUB_FILE, PENDING_FILE, &bytes)?;
    Ok(Durability::of(sync(&directory)))
}

/// Deletes the record and any pending one, which holds a token too.
pub(crate) fn remove(root: &Path) -> Result<Durability, ConfigurationStoreError> {
    remove_with_directory_sync(root, sync_private_directory)
}

fn remove_with_directory_sync(
    root: &Path,
    sync: SyncDirectory,
) -> Result<Durability, ConfigurationStoreError> {
    let pending = unlink_private_file(root, PENDING_FILE)?;
    let active = unlink_private_file(root, HUB_FILE)?;
    let directory = match active.or(pending) {
        Some(directory) => directory,
        // Nothing to unlink. An earlier removal whose sync failed may not be
        // durable yet, so the directory is synced again.
        None => match open_private_directory(root) {
            Ok(directory) => directory,
            Err(_) if !root.exists() => return Ok(Durability::Durable),
            Err(error) => return Err(error),
        },
    };
    Ok(Durability::of(sync(&directory)))
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt};

    use tempfile::TempDir;

    use super::*;

    const TOKEN: &str = "tok-3f9a!~private";

    fn fresh(address: &str, token: &str) -> Result<HubSettings, HubDraftError> {
        HubSettings::from_draft(None, &HubDraft::filled(None, address, token))
    }

    fn over(saved: &HubSettings, address: &str, token: &str) -> Result<HubSettings, HubDraftError> {
        let draft = HubDraft::filled(Some(saved.address()), address, token);
        HubSettings::from_draft(Some(saved), &draft)
    }

    fn settings(address: &str, token: &str) -> HubSettings {
        fresh(address, token).expect("valid settings")
    }

    #[test]
    fn an_address_is_an_https_origin_or_http_on_this_device() {
        for (typed, host) in [
            ("https://hub.example.invalid", "hub.example.invalid"),
            (" https://hub.example.invalid/ ", "hub.example.invalid"),
            (
                "https://HUB.example.invalid:8443",
                "hub.example.invalid:8443",
            ),
            ("http://127.0.0.1:8787", "127.0.0.1:8787"),
            ("http://localhost:8787/", "localhost:8787"),
            ("http://[::1]:8787", "[::1]:8787"),
            ("http://127.8.9.10", "127.8.9.10"),
            ("http://LOCALHOST", "localhost"),
        ] {
            let address = HubAddress::from_draft(typed).expect(typed);
            assert_eq!(address.host(), host, "{typed}");
            assert_eq!(
                address.origin(),
                format!(
                    "{}://{host}",
                    &typed.trim()[..typed.trim().find(':').unwrap()]
                ),
                "{typed}"
            );
            assert_eq!(
                address.route("/v1/events/enrich").path(),
                "/v1/events/enrich"
            );
        }
        for (typed, error) in [
            ("http://hub.example.invalid", HubDraftError::AddressInsecure),
            ("http://192.168.1.20:8787", HubDraftError::AddressInsecure),
            ("hub.example.invalid", HubDraftError::AddressInvalid),
            (
                "https://hub.example.invalid/v1",
                HubDraftError::AddressInvalid,
            ),
            (
                "https://hub.example.invalid/?a=1",
                HubDraftError::AddressInvalid,
            ),
            (
                "https://hub.example.invalid/#a",
                HubDraftError::AddressInvalid,
            ),
            (
                "https://user@hub.example.invalid",
                HubDraftError::AddressInvalid,
            ),
            (
                "https://u:p@hub.example.invalid",
                HubDraftError::AddressInvalid,
            ),
            ("ftp://hub.example.invalid", HubDraftError::AddressInvalid),
            ("file:///tmp", HubDraftError::AddressInvalid),
            // Only `localhost` and loopback IP literals are this device.
            (
                "http://localhost.example.invalid",
                HubDraftError::AddressInsecure,
            ),
            (
                "http://127.0.0.1.example.invalid",
                HubDraftError::AddressInsecure,
            ),
            ("http://localhost.", HubDraftError::AddressInsecure),
            ("http://0.0.0.0:8787", HubDraftError::AddressInsecure),
            ("http://[::ffff:127.0.0.1]", HubDraftError::AddressInvalid),
            ("http://user@127.0.0.1", HubDraftError::AddressInvalid),
            // `Url::parse` would drop these and join what follows to the host.
            (
                "https://hub.example.invalid\ntok-3f9a",
                HubDraftError::AddressInvalid,
            ),
            (
                "https://hub.example.invalid\r\ntok-3f9a",
                HubDraftError::AddressInvalid,
            ),
            (
                "https://hub.\texample.invalid",
                HubDraftError::AddressInvalid,
            ),
            ("https://hub example.invalid", HubDraftError::AddressInvalid),
        ] {
            assert_eq!(
                HubAddress::from_draft(typed).err(),
                Some(error),
                "{typed:?}"
            );
        }
    }

    /// What is typed is what is used: text that parsing would repair, drop
    /// or reinterpret is refused, whatever it would have become.
    #[test]
    fn an_address_is_typed_as_its_origin() {
        for (typed, origin) in [
            ("HTTPS://Hub.Example.invalid", "https://hub.example.invalid"),
            (
                "https://hub.example.invalid:443/",
                "https://hub.example.invalid",
            ),
            ("http://127.0.0.1:80", "http://127.0.0.1"),
            ("http://[::1]:80/", "http://[::1]"),
            (
                "https://xn--bcher-kva.example.invalid",
                "https://xn--bcher-kva.example.invalid",
            ),
            (
                "https://hub-1.example.invalid:8443",
                "https://hub-1.example.invalid:8443",
            ),
        ] {
            let address = HubAddress::from_draft(typed).expect(typed);
            assert_eq!(address.origin(), origin, "{typed}");
        }
        for typed in [
            // A path, including ones that normalize away.
            "https://hub.example.invalid//",
            "https://hub.example.invalid/.",
            "https://hub.example.invalid/a/..",
            "https://hub.example.invalid/%2e",
            // A query or a fragment, even an empty one.
            "https://hub.example.invalid?",
            "https://hub.example.invalid/#",
            // User information, even empty.
            "https://@hub.example.invalid",
            "https://:@hub.example.invalid",
            // A backslash, which parsing reads as a slash.
            "https:\\hub.example.invalid",
            "https://hub.example.invalid\\",
            // Percent-encoding.
            "https://%68ub.example.invalid",
            "https://hub%2Eexample.invalid",
            // Anything outside printable ASCII.
            "https://hub\u{200b}.example.invalid",
            "https://bücher.example.invalid",
            "https://hub.example.invalid\u{7f}",
            // A host or port that parsing rewrites.
            "http://0x7f.1",
            "http://127.1",
            "http://[0:0:0:0:0:0:0:1]",
            "https://hub.example.invalid:0443",
            "https://hub_1.example.invalid",
            "https:hub.example.invalid",
            "https:/hub.example.invalid",
        ] {
            assert_eq!(
                HubAddress::from_draft(typed).err(),
                Some(HubDraftError::AddressInvalid),
                "{typed:?}"
            );
        }
    }

    #[test]
    fn an_address_is_bounded_as_stored() {
        // The bound holds for the serialized address, which adds the `/`.
        let host = |length: usize| "a".repeat(length);
        let typed = format!("https://{}", host(MAX_ADDRESS_BYTES - 9));
        assert_eq!(typed.len(), MAX_ADDRESS_BYTES - 1);
        assert!(HubAddress::from_draft(&typed).is_ok());
        let typed = format!("https://{}", host(MAX_ADDRESS_BYTES - 8));
        assert_eq!(typed.len(), MAX_ADDRESS_BYTES);
        assert_eq!(
            HubAddress::from_draft(&typed).err(),
            Some(HubDraftError::AddressInvalid)
        );
    }

    #[test]
    fn a_token_is_one_to_512_printable_characters_without_spaces() {
        assert!(HubToken::parse("!").is_ok());
        assert!(HubToken::parse(&"~".repeat(512)).is_ok());
        assert!(
            HubToken::from_draft(&format!(" {TOKEN}\r\n")).is_ok(),
            "trimmed"
        );
        assert!(
            HubToken::parse(&format!("{TOKEN}\n")).is_err(),
            "stored as is"
        );
        for typed in [
            String::new(),
            "a".repeat(513),
            "two words".to_owned(),
            "tab\there".to_owned(),
            "naïve".to_owned(),
        ] {
            assert_eq!(
                HubToken::parse(&typed).err(),
                Some(HubDraftError::TokenInvalid)
            );
        }
        assert_eq!(
            settings("https://hub.example.invalid", TOKEN)
                .token()
                .authorization(),
            format!("Bearer {TOKEN}")
        );
    }

    #[test]
    fn a_new_address_needs_its_token_and_empty_fields_keep_what_is_saved() {
        let saved = settings("https://hub.example.invalid", TOKEN);
        let draft = |address: &str, token: &str| {
            over(&saved, address, token).map(|kept| {
                (
                    kept.address().host().to_owned(),
                    kept.token().authorization(),
                )
            })
        };
        let kept = Ok(("hub.example.invalid".to_owned(), format!("Bearer {TOKEN}")));
        assert_eq!(draft("", ""), kept, "both fields empty");
        assert_eq!(
            draft("https://hub.example.invalid/", ""),
            kept,
            "same origin"
        );
        assert_eq!(
            draft("", " \n"),
            Err(HubDraftError::TokenInvalid),
            "only an empty field keeps the token"
        );
        assert_eq!(
            draft("https://other.example.invalid", ""),
            Err(HubDraftError::TokenForNewAddress)
        );
        assert_eq!(
            draft("https://hub.example.invalid:8443", ""),
            Err(HubDraftError::TokenForNewAddress),
            "another port is another origin"
        );
        assert_eq!(
            draft("https://other.example.invalid", "new-token"),
            Ok((
                "other.example.invalid".to_owned(),
                "Bearer new-token".to_owned()
            ))
        );
        assert_eq!(
            draft("", "new-token"),
            Ok((
                "hub.example.invalid".to_owned(),
                "Bearer new-token".to_owned()
            ))
        );

        let local = settings("http://127.0.0.1:8787", TOKEN);
        assert_eq!(
            over(&local, "https://127.0.0.1:8787", "").err(),
            Some(HubDraftError::TokenForNewAddress),
            "another scheme is another origin"
        );

        assert_eq!(fresh("", TOKEN).err(), Some(HubDraftError::AddressRequired));
        assert_eq!(
            fresh("https://hub.example.invalid", "").err(),
            Some(HubDraftError::TokenRequired)
        );
    }

    /// Only ASCII whitespace is blank or trimmed: a no-break space is part
    /// of what was typed, so it is refused rather than reusing the saved
    /// origin or disappearing.
    #[test]
    fn only_ascii_whitespace_is_blank_or_trimmed() {
        let saved = settings("https://hub.example.invalid", TOKEN);
        let draft = |address: &str| {
            over(&saved, address, "new-token").map(|kept| kept.address().host().to_owned())
        };
        assert_eq!(draft(" \t\r\n"), Ok("hub.example.invalid".to_owned()));
        assert_eq!(draft("\u{a0}"), Err(HubDraftError::AddressInvalid));
        assert_eq!(
            draft("\u{a0}https://other.example.invalid"),
            Err(HubDraftError::AddressInvalid)
        );
        assert_eq!(
            draft("\t https://other.example.invalid \n"),
            Ok("other.example.invalid".to_owned())
        );
    }

    #[test]
    fn settings_round_trip_privately_and_removal_leaves_nothing() {
        let directory = TempDir::new().expect("temporary directory");
        let root = directory.path();
        fs::set_permissions(root, fs::Permissions::from_mode(0o700)).expect("private root");
        assert!(load(root).expect("nothing saved loads").is_none());

        assert!(matches!(
            save(
                root,
                &StoredHub::new(settings("http://127.0.0.1:8787", TOKEN))
            )
            .expect("saves"),
            Durability::Durable
        ));
        let loaded = load(root).expect("loads").expect("saved");
        assert_eq!(loaded.consent(), None, "nothing shared");
        let loaded = loaded.settings();
        assert_eq!(loaded.address().host(), "127.0.0.1:8787");
        assert_eq!(loaded.token().authorization(), format!("Bearer {TOKEN}"));
        let path = root.join(HUB_FILE);
        assert_eq!(
            fs::metadata(&path).expect("file").permissions().mode() & 0o777,
            0o600
        );
        assert!(!root.join(PENDING_FILE).exists());

        // A process killed before its rename leaves a pending record, which
        // holds a token: Remove deletes it with the record.
        let pending = root.join(PENDING_FILE);
        let abandon = || {
            fs::write(&pending, b"{}").expect("pending writes");
            fs::set_permissions(&pending, fs::Permissions::from_mode(0o600)).expect("private");
        };
        abandon();
        assert!(matches!(
            remove(root).expect("removes"),
            Durability::Durable
        ));
        assert!(!path.exists());
        assert!(!pending.exists());
        assert!(load(root).expect("loads").is_none());
        assert_eq!(remove(root), Ok(Durability::Durable), "removing nothing");

        // Reading the settings deletes one too.
        abandon();
        assert!(load(root).expect("loads").is_none());
        assert!(!pending.exists());
    }

    /// A rename or unlink that reached the disk is the saved state, however
    /// the directory sync went; a later Remove syncs again.
    #[test]
    fn a_failed_directory_sync_leaves_the_change_in_place_and_uncertain() {
        let directory = TempDir::new().expect("temporary directory");
        let root = directory.path();
        fs::set_permissions(root, fs::Permissions::from_mode(0o700)).expect("private root");
        let failing: SyncDirectory = |_| Err(ConfigurationStoreError::Capacity);

        let saved = save_with_directory_sync(
            root,
            &StoredHub::new(settings("https://hub.example.invalid", TOKEN)),
            failing,
        );
        assert_eq!(saved, Ok(Durability::Uncertain));
        assert!(load(root).expect("loads").is_some(), "in place");

        assert_eq!(
            remove_with_directory_sync(root, failing),
            Ok(Durability::Uncertain)
        );
        assert!(load(root).expect("loads").is_none(), "gone");
        // Nothing is left to unlink, but the earlier sync failed.
        assert_eq!(
            remove_with_directory_sync(root, failing),
            Ok(Durability::Uncertain)
        );
        assert_eq!(remove(root), Ok(Durability::Durable));
    }

    /// The longest record `save` can write is one `load` reads.
    #[test]
    fn the_longest_settings_round_trip() {
        let directory = TempDir::new().expect("temporary directory");
        let root = directory.path();
        fs::set_permissions(root, fs::Permissions::from_mode(0o700)).expect("private root");
        let address = format!("https://{}", "a".repeat(MAX_ADDRESS_BYTES - 9));
        let token = "\"".repeat(MAX_TOKEN_BYTES);
        let longest = StoredHub::new(settings(&address, &token)).share(true);
        assert_eq!(
            longest.settings().address().0.as_str().len(),
            MAX_ADDRESS_BYTES
        );
        assert_eq!(save(root, &longest), Ok(Durability::Durable));
        let loaded = load(root).expect("loads").expect("saved");
        assert_eq!(loaded, longest);
        let written = fs::metadata(root.join(HUB_FILE)).expect("file").len();
        assert_eq!(
            written,
            (RECORD_FRAME_BYTES + MAX_ADDRESS_BYTES + 2 * MAX_TOKEN_BYTES) as u64,
            "the bound is exact"
        );
    }

    #[test]
    fn a_record_that_does_not_hold_valid_settings_is_corrupt() {
        for record in [
            r#"{"version":2,"address":"https://hub.example.invalid/","token":"t"}"#,
            r#"{"version":1,"address":"http://hub.example.invalid/","token":"t"}"#,
            r#"{"version":1,"address":"https://hub.example.invalid/","token":"a b"}"#,
            r#"{"version":1,"address":"https://hub.example.invalid/","token":"t","x":1}"#,
            // Not what `save` writes.
            r#"{"version":1,"address":"https://hub.example.invalid","token":"t"}"#,
            r#"{"version":1,"address":"https://HUB.example.invalid/","token":"t"}"#,
            r#"{"version":1,"address":" https://hub.example.invalid/","token":"t"}"#,
            r#"{"version":1,"address":"https://hub.example.invalid/","token":" t"}"#,
            r#"{"version":1,"address":"https://hub.example.invalid/","token":"t\n"}"#,
            r#"{"version":1,"address":"https://hub.example.invalid/","token":"t","sharing":"x"}"#,
            "not json",
        ] {
            let directory = TempDir::new().expect("temporary directory");
            let path = directory.path().join(HUB_FILE);
            fs::write(&path, record).expect("fixture writes");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("private");
            assert_eq!(
                load(directory.path()).err(),
                Some(ConfigurationStoreError::Corrupt),
                "{record}"
            );
        }
    }

    /// The consent is the record's: a Save of other settings drops it,
    /// and a Remove deletes it with the settings.
    #[test]
    fn the_consent_to_share_belongs_to_the_settings_it_was_given_for() {
        let directory = TempDir::new().expect("temporary directory");
        let root = directory.path();
        fs::set_permissions(root, fs::Permissions::from_mode(0o700)).expect("private root");
        let alpha = settings("https://hub.example.invalid", TOKEN);
        let shared = StoredHub::new(alpha.clone()).share(true);
        let consent = shared.consent().cloned().expect("on");
        assert_eq!(shared.share(true).consent(), Some(&consent), "already on");
        assert_eq!(shared.share(false).consent(), None);
        assert_ne!(
            shared.share(false).share(true).consent(),
            Some(&consent),
            "turned on again: a new consent"
        );

        assert_eq!(save(root, &shared), Ok(Durability::Durable));
        assert_eq!(load(root), Ok(Some(shared.clone())));
        assert_eq!(
            shared.replaced_by(alpha.clone()).consent(),
            Some(&consent),
            "the same settings"
        );
        for other in [
            settings("https://hub.example.invalid", "tok-other"),
            settings("https://other.example.invalid", TOKEN),
        ] {
            let replaced = shared.replaced_by(other.clone());
            assert_eq!(replaced.consent(), None, "other settings");
            assert_eq!(replaced.settings(), &other);
        }
        assert_eq!(remove(root), Ok(Durability::Durable));
        assert_eq!(load(root), Ok(None));
    }

    #[test]
    fn formatting_shows_neither_the_token_nor_the_host() {
        let settings = settings("https://hub.example.invalid", TOKEN);
        let stored = StoredHub::new(settings.clone()).share(true);
        let consent = stored.consent().unwrap().stored().to_owned();
        let mut rendered = format!(
            "{settings:?} {stored:?} {:?} {:?} {HubSettingsUnavailable:?} {HubSettingsUnavailable}",
            settings.address(),
            settings.token()
        );
        assert!(!rendered.contains(&consent));
        for error in [
            HubDraftError::AddressRequired,
            HubDraftError::AddressInvalid,
            HubDraftError::AddressInsecure,
            HubDraftError::TokenRequired,
            HubDraftError::TokenForNewAddress,
            HubDraftError::TokenInvalid,
        ] {
            rendered.push_str(&format!(" {error:?} {error}"));
        }
        assert!(!rendered.contains(TOKEN));
        assert!(!rendered.contains("example"));
        assert!(rendered.contains("HubAddress(<private>)"));
    }
}
