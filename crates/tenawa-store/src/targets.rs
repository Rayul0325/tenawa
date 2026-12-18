//! Alert targets: where alerts are sent (`webhook`), typed (`terminal`) or
//! handed over under a name (`channel`).
//!
//! The kinds are a closed set, and a later version may know one more. An
//! entry of the file whose `kind` is a word this version does not know is
//! no target here: it is skipped, and every rewrite of the file keeps it
//! as it was read. Any other mistake in the file is damage, as it always
//! was: the file is reported and left alone.
//!
//! A webhook's key has to be sent to the receiver later, so it is stored as
//! given, in the owner-only targets file, and nowhere else. Outside the store
//! there is only "present / absent" (`has_key`): no listing, result, error or
//! debug output contains the key. A webhook address can carry a secret too,
//! so what is listed and printed is its shown form, never the address itself.

use crate::alerts::AlertKind;
use crate::error::Result;
use crate::secret::{self, Secret};
use crate::{Store, fsio};
use chrono::{DateTime, Utc};
use serde::de::{Error as _, IntoDeserializer, MapAccess, Visitor};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::fmt;

pub(crate) const TARGETS_FILE: &str = "alert-targets.json";
const ID_PREFIX: &str = "t_";

/// How an alert reaches a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    /// POST to an address.
    Webhook,
    /// Typed into the session of the agent that directs the others.
    Terminal,
    /// Handed to whatever waits under a name.
    Channel,
}

/// Why the last delivery to a target failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DeliveryError {
    #[serde(rename = "refused")]
    Refused,
    #[serde(rename = "http_4xx")]
    Http4xx,
    #[serde(rename = "http_5xx")]
    Http5xx,
    #[serde(rename = "timeout")]
    Timeout,
    #[serde(rename = "unreachable")]
    Unreachable,
    #[serde(rename = "blocked")]
    Blocked,
    #[serde(rename = "gone")]
    Gone,
    #[serde(rename = "failed")]
    Failed,
}

/// One alert target, without its key.
///
/// Serializing it gives the listed form
/// `{target_id, kind, value_shown, kinds, has_key, added_at, added_by, last_ok_at, last_error}`;
/// neither that nor `Debug` contains the full `value`.
#[derive(Clone, PartialEq, Eq)]
pub struct AlertTarget {
    pub target_id: String,
    pub kind: TargetKind,
    /// The webhook address, the terminal's session id or the channel's
    /// name, in full. Needed to deliver; show [`AlertTarget::value_shown`]
    /// instead.
    pub value: String,
    /// The alert kinds this target receives.
    pub kinds: BTreeSet<AlertKind>,
    /// Whether a key is stored for it.
    pub has_key: bool,
    pub added_at: DateTime<Utc>,
    /// The caller that added it.
    pub added_by: String,
    pub last_ok_at: Option<DateTime<Utc>>,
    pub last_error: Option<DeliveryError>,
}

impl AlertTarget {
    /// The form of `value` that may be shown: for a webhook its host name,
    /// `…` and the last 4 characters, after `http://` when the address is
    /// not encrypted; for a terminal the session id; for a channel its name
    /// (a name is no secret: whoever adds the target checks its shape).
    pub fn value_shown(&self) -> String {
        match self.kind {
            TargetKind::Terminal | TargetKind::Channel => self.value.clone(),
            TargetKind::Webhook => {
                let skip = self.value.chars().count().saturating_sub(4);
                let tail: String = self.value.chars().skip(skip).collect();
                let plain = self.value.get(..7).is_some_and(|scheme| scheme.eq_ignore_ascii_case("http://"));
                let scheme = if plain { "http://" } else { "" };
                format!("{scheme}{}…{tail}", webhook_host(&self.value))
            }
        }
    }
}

/// The host name inside a webhook address (no scheme, login, port or path).
fn webhook_host(address: &str) -> &str {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    if host.starts_with('[') {
        // An IPv6 address keeps its brackets and loses only the port.
        return host.find(']').map_or(host, |end| &host[..=end]);
    }
    host.split_once(':').map_or(host, |(name, _)| name)
}

impl Serialize for AlertTarget {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut listed = serializer.serialize_struct("AlertTarget", 9)?;
        listed.serialize_field("target_id", &self.target_id)?;
        listed.serialize_field("kind", &self.kind)?;
        listed.serialize_field("value_shown", &self.value_shown())?;
        listed.serialize_field("kinds", &self.kinds)?;
        listed.serialize_field("has_key", &self.has_key)?;
        listed.serialize_field("added_at", &self.added_at)?;
        listed.serialize_field("added_by", &self.added_by)?;
        listed.serialize_field("last_ok_at", &self.last_ok_at)?;
        listed.serialize_field("last_error", &self.last_error)?;
        listed.end()
    }
}

impl fmt::Debug for AlertTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AlertTarget")
            .field("target_id", &self.target_id)
            .field("kind", &self.kind)
            .field("value_shown", &self.value_shown())
            .field("kinds", &self.kinds)
            .field("has_key", &self.has_key)
            .field("added_at", &self.added_at)
            .field("added_by", &self.added_by)
            .field("last_ok_at", &self.last_ok_at)
            .field("last_error", &self.last_error)
            .finish()
    }
}

/// A target to add. (Deliberately without `Debug`: it holds the full address.)
#[derive(Clone)]
pub struct NewTarget {
    pub kind: TargetKind,
    /// The webhook address, the terminal's session id or the channel's name.
    pub value: String,
    /// The alert kinds it receives. The caller fills in the default kinds
    /// when the request names none.
    pub kinds: BTreeSet<AlertKind>,
    /// The key the receiver asks for, if any.
    pub key: Option<Secret>,
    /// The caller that adds it.
    pub added_by: String,
}

/// A target as the file holds it. No `Debug`: it holds the key.
#[derive(Serialize, Deserialize)]
struct Stored {
    target_id: String,
    kind: TargetKind,
    value: String,
    kinds: BTreeSet<AlertKind>,
    #[serde(default)]
    key: Option<String>,
    added_at: DateTime<Utc>,
    added_by: String,
    #[serde(default)]
    last_ok_at: Option<DateTime<Utc>>,
    #[serde(default)]
    last_error: Option<DeliveryError>,
}

impl Stored {
    fn listed(&self) -> AlertTarget {
        AlertTarget {
            target_id: self.target_id.clone(),
            kind: self.kind,
            value: self.value.clone(),
            kinds: self.kinds.clone(),
            has_key: self.key.is_some(),
            added_at: self.added_at,
            added_by: self.added_by.clone(),
            last_ok_at: self.last_ok_at,
            last_error: self.last_error,
        }
    }
}

/// One entry of the targets file. No `Debug`: either form can hold a key.
#[derive(Serialize)]
#[serde(untagged)]
enum Entry {
    /// A target of a kind this version knows.
    Known(Stored),
    /// An entry whose `kind` is a word this version does not know, with
    /// every field it was read with. It is no target here.
    Unread(Map<String, Value>),
}

impl Entry {
    fn known(&self) -> Option<&Stored> {
        match self {
            Entry::Known(stored) => Some(stored),
            Entry::Unread(_) => None,
        }
    }

    fn known_mut(&mut self) -> Option<&mut Stored> {
        match self {
            Entry::Known(stored) => Some(stored),
            Entry::Unread(_) => None,
        }
    }

    /// The entry's id, when it has one.
    fn target_id(&self) -> Option<&str> {
        match self {
            Entry::Known(stored) => Some(&stored.target_id),
            Entry::Unread(fields) => fields.get("target_id").and_then(Value::as_str),
        }
    }
}

/// Whether `word` has the shape kind words have: lowercase ASCII letters,
/// digits and `_`, the first a letter.
fn is_kind_word(word: &str) -> bool {
    word.starts_with(|c: char| c.is_ascii_lowercase())
        && word.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Whether `id` has the shape of the ids this version makes: `t_` and 8
/// lowercase hex digits.
fn is_target_id(id: &str) -> bool {
    id.strip_prefix(ID_PREFIX)
        .is_some_and(|digits| digits.len() == 8 && digits.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')))
}

/// Whether `fields` are an entry that is read past: an object that names
/// its kind with a word of the shape of kind words that is no
/// [`TargetKind`] of this version, and has an id of the shape of ids. Its
/// other fields are not judged: a later version knows them. (That its id is
/// its own is judged by [`TargetsFile::skipped_ids_are_their_own`].) Any
/// other entry that is not of a known kind is a mistake.
fn is_entry_of_a_later_kind(fields: &Map<String, Value>) -> bool {
    let Some(Value::String(word)) = fields.get("kind") else {
        return false;
    };
    let known: std::result::Result<TargetKind, serde::de::value::Error> =
        TargetKind::deserialize(word.as_str().into_deserializer());
    is_kind_word(word)
        && known.is_err()
        && fields.get("target_id").and_then(Value::as_str).is_some_and(is_target_id)
}

/// Reads one entry: a map whose fields are collected without letting a
/// field be given twice (a plain `Value` would keep the last one, and that
/// is a mistake the strict reading reports), then told apart by its `kind` and its id.
struct EntryVisitor;

impl<'de> Visitor<'de> for EntryVisitor {
    type Value = Entry;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an alert target")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Entry, A::Error> {
        // Never the reader's own words: they can quote a value.
        let mistake = || A::Error::custom("an entry that is no alert target");
        let mut fields = Map::new();
        while let Some((name, value)) = map.next_entry::<String, Value>()? {
            if fields.insert(name, value).is_some() {
                return Err(mistake());
            }
        }
        if is_entry_of_a_later_kind(&fields) {
            return Ok(Entry::Unread(fields));
        }
        Stored::deserialize(Value::Object(fields)).map(Entry::Known).map_err(|_| mistake())
    }
}

impl<'de> Deserialize<'de> for Entry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Entry, D::Error> {
        deserializer.deserialize_map(EntryVisitor)
    }
}

/// The targets file as it reads when every entry is of a known kind.
#[derive(Deserialize)]
struct KnownTargets {
    targets: Vec<Stored>,
}

#[derive(Default, Serialize, Deserialize)]
struct TargetsFile {
    targets: Vec<Entry>,
}

impl TargetsFile {
    fn known(&self) -> impl Iterator<Item = &Stored> {
        self.targets.iter().filter_map(Entry::known)
    }

    fn known_mut(&mut self) -> impl Iterator<Item = &mut Stored> {
        self.targets.iter_mut().filter_map(Entry::known_mut)
    }

    /// How many entries are of a kind this version does not know.
    fn unread(&self) -> usize {
        self.targets.iter().filter(|entry| entry.known().is_none()).count()
    }

    /// Whether no entry that is skipped has the id of another entry, skipped
    /// or not. An id that is shared is a mistake, not a later version.
    fn skipped_ids_are_their_own(&self) -> bool {
        self.targets.iter().all(|entry| match entry {
            Entry::Known(_) => true,
            Entry::Unread(_) => {
                let id = entry.target_id();
                self.targets.iter().filter(|other| other.target_id() == id).count() == 1
            }
        })
    }

    /// Whether an entry has this id: a target, or an entry this version
    /// skips (a new target must not take the id of either).
    fn has_id(&self, id: &str) -> bool {
        self.targets.iter().any(|entry| entry.target_id() == Some(id))
    }
}

/// An id that no entry of `file` has, from the first draw that is none. A
/// new target must not take the id of an entry this version skips either.
fn unused_id(file: &TargetsFile, mut draw: impl FnMut() -> Result<String>) -> Result<String> {
    loop {
        let id = draw()?;
        if !file.has_id(&id) {
            return Ok(id);
        }
    }
}

/// The targets file from its bytes.
///
/// It is read first the way it always was, with every entry a target of a
/// known kind: a file that reads so is taken so, and a file with a mistake
/// is reported with that reading's error. Only a file that does not read so
/// is read once more entry by entry. That second reading differs in one
/// thing: an entry of a kind this version does not know is let through, when
/// it has the shape of such an entry and an id of its own (see
/// [`is_entry_of_a_later_kind`]); every other mistake is still one there.
fn parse(bytes: &[u8]) -> serde_json::Result<TargetsFile> {
    match serde_json::from_slice::<KnownTargets>(bytes) {
        Ok(file) => Ok(TargetsFile { targets: file.targets.into_iter().map(Entry::Known).collect() }),
        Err(refused) => match serde_json::from_slice::<TargetsFile>(bytes) {
            Ok(file) if file.skipped_ids_are_their_own() => Ok(file),
            _ => Err(refused),
        },
    }
}

impl Store {
    fn read_targets(&self) -> Result<TargetsFile> {
        fsio::read_json_with(&self.data_file(TARGETS_FILE), parse)
    }

    /// Every alert target, oldest first, without keys. An entry of a kind
    /// this version does not know is not among them.
    pub fn alert_targets(&self) -> Result<Vec<AlertTarget>> {
        Ok(self.alert_targets_and_unread()?.0)
    }

    /// [`Store::alert_targets`], and how many entries of the file are of a
    /// kind this version does not know. Those get no alert, cannot be
    /// listed, tested or removed here, and stay in the file.
    pub fn alert_targets_and_unread(&self) -> Result<(Vec<AlertTarget>, usize)> {
        let file = self.read_targets()?;
        Ok((file.known().map(Stored::listed).collect(), file.unread()))
    }

    /// Add a target. Returns it and whether it is new. Adding the same kind
    /// and value again changes only its `kinds` and its key: a given key
    /// replaces the stored one, and no key leaves the stored one in place.
    pub fn add_alert_target(&self, new: NewTarget, now: DateTime<Utc>) -> Result<(AlertTarget, bool)> {
        let _lock = self.lock()?;
        let mut file = self.read_targets()?;
        let key = new.key.map(|key| key.expose().to_string());
        let existing = file.known_mut().find(|stored| stored.kind == new.kind && stored.value == new.value);
        let (listed, created) = match existing {
            Some(stored) => {
                stored.kinds = new.kinds;
                if key.is_some() {
                    stored.key = key;
                }
                (stored.listed(), false)
            }
            None => {
                let target_id = unused_id(&file, || secret::new_id(ID_PREFIX, |_| false))?;
                let stored = Stored {
                    target_id,
                    kind: new.kind,
                    value: new.value,
                    kinds: new.kinds,
                    key,
                    added_at: now,
                    added_by: new.added_by,
                    last_ok_at: None,
                    last_error: None,
                };
                let listed = stored.listed();
                file.targets.push(Entry::Known(stored));
                (listed, true)
            }
        };
        fsio::write_json(&self.data_file(TARGETS_FILE), &file)?;
        Ok((listed, created))
    }

    /// The key to send along with a delivery to this target, if it has one.
    /// Only the code that performs the delivery may ask for it.
    pub fn alert_target_key(&self, target_id: &str) -> Result<Option<Secret>> {
        let file = self.read_targets()?;
        let stored = file.known().find(|stored| stored.target_id == target_id);
        Ok(stored.and_then(|stored| stored.key.as_deref()).map(Secret::new))
    }

    /// Remove a target and its key. Returns whether it existed.
    pub fn remove_alert_target(&self, target_id: &str) -> Result<bool> {
        Ok(!self.remove_targets(|stored| stored.target_id == target_id)?.is_empty())
    }

    fn remove_targets(&self, gone: impl Fn(&Stored) -> bool) -> Result<Vec<AlertTarget>> {
        let _lock = self.lock()?;
        let mut file = self.read_targets()?;
        let removed: Vec<AlertTarget> =
            file.known().filter(|stored| gone(stored)).map(Stored::listed).collect();
        if !removed.is_empty() {
            // Only targets go: an entry this version skips is never removed.
            file.targets.retain(|entry| !entry.known().is_some_and(&gone));
            fsio::write_json(&self.data_file(TARGETS_FILE), &file)?;
        }
        Ok(removed)
    }

    /// Record how a delivery to a target ended: success sets `last_ok_at` and
    /// clears `last_error`; failure sets `last_error`. Returns whether the
    /// target exists.
    pub fn record_delivery(
        &self,
        target_id: &str,
        outcome: std::result::Result<(), DeliveryError>,
        now: DateTime<Utc>,
    ) -> Result<bool> {
        let _lock = self.lock()?;
        let mut file = self.read_targets()?;
        let Some(stored) = file.known_mut().find(|stored| stored.target_id == target_id) else {
            return Ok(false);
        };
        match outcome {
            Ok(()) => {
                stored.last_ok_at = Some(now);
                stored.last_error = None;
            }
            Err(error) => stored.last_error = Some(error),
        }
        fsio::write_json(&self.data_file(TARGETS_FILE), &file)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::StoreError;
    use crate::testutil::{Scratch, at};
    use std::fs;

    const ADDRESS: &str = "https://hooks.example.com/services/T000/B000/path-token-9f3k";
    const KEY: &str = "whk_live_4c1d9e7a";

    fn kinds(list: &[AlertKind]) -> BTreeSet<AlertKind> {
        list.iter().copied().collect()
    }

    fn webhook(key: Option<&str>, list: &[AlertKind]) -> NewTarget {
        NewTarget {
            kind: TargetKind::Webhook,
            value: ADDRESS.to_string(),
            kinds: kinds(list),
            key: key.map(Secret::new),
            added_by: "bot".to_string(),
        }
    }

    fn terminal(session: &str) -> NewTarget {
        NewTarget {
            kind: TargetKind::Terminal,
            value: session.to_string(),
            kinds: kinds(&[AlertKind::NeedsYou, AlertKind::Error]),
            key: None,
            added_by: "cli".to_string(),
        }
    }

    #[test]
    fn a_new_target_is_listed_in_its_shown_form() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let now = at("2026-03-01T10:00:00Z");
        let (target, created) =
            store.add_alert_target(webhook(Some(KEY), &[AlertKind::NeedsYou]), now).unwrap();
        assert!(created);
        assert_eq!(target.value, ADDRESS);
        assert!(target.has_key);
        assert_eq!(scratch.store().alert_targets().unwrap(), std::slice::from_ref(&target));

        let json = serde_json::to_value(&target).unwrap();
        let mut fields: Vec<&str> = json.as_object().unwrap().keys().map(String::as_str).collect();
        fields.sort_unstable();
        assert_eq!(
            fields,
            [
                "added_at",
                "added_by",
                "has_key",
                "kind",
                "kinds",
                "last_error",
                "last_ok_at",
                "target_id",
                "value_shown"
            ]
        );
        assert_eq!(json["kind"], "webhook");
        assert_eq!(json["value_shown"], "hooks.example.com…9f3k");
        assert_eq!(json["kinds"], serde_json::json!(["needs_you"]));
        assert_eq!(json["has_key"], true);
        assert_eq!(json["added_by"], "bot");
        assert_eq!(json["added_at"], "2026-03-01T10:00:00Z");
        assert!(json["last_ok_at"].is_null() && json["last_error"].is_null());
    }

    #[test]
    fn the_key_stays_in_the_targets_file() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let now = at("2026-03-01T10:00:00Z");
        let (target, _) = store.add_alert_target(webhook(Some(KEY), &[AlertKind::Error]), now).unwrap();
        store.record_delivery(&target.target_id, Err(DeliveryError::Http4xx), now).unwrap();
        let listed = store.alert_targets().unwrap();

        let printed = format!("{target:?} {listed:?}");
        assert!(!printed.contains("path-token"), "the full address was printed: {printed}");
        let outside = format!("{printed} {}", serde_json::to_string(&listed).unwrap());
        assert!(!outside.contains(KEY), "the key leaked: {outside}");

        // The one way to get it, for the delivery itself.
        assert_eq!(store.alert_target_key(&target.target_id).unwrap().unwrap().expose(), KEY);
        assert_eq!(store.alert_target_key("t_missing").unwrap(), None);
        let path = store.data_dir().join(TARGETS_FILE);
        assert!(fs::read_to_string(&path).unwrap().contains(KEY), "the key is stored as given");
    }

    #[test]
    fn a_damaged_targets_file_is_reported_without_its_content() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let path = store.data_dir().join(TARGETS_FILE);
        // A hand edit that put the key where the kinds belong.
        let damaged = format!(
            "{{\"targets\":[{{\"target_id\":\"t_1\",\"kind\":\"webhook\",\"value\":\"{ADDRESS}\",\"kinds\":\"{KEY}\"}}]}}"
        );
        fs::write(&path, &damaged).unwrap();

        let error = store.alert_targets().unwrap_err();
        assert!(matches!(error, StoreError::Damaged { .. }), "{error:?}");
        let shown = format!("{error} {error:?}");
        assert!(!shown.contains(KEY), "{shown}");
        assert!(shown.contains("line 1"), "{shown}");

        // It is reported, not replaced: a write is refused and the file stays.
        assert!(store.add_alert_target(terminal("s1"), at("2026-03-01T10:00:00Z")).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), damaged);
    }

    #[test]
    fn adding_the_same_kind_and_value_again_changes_only_kinds_and_key() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let (first, _) = store
            .add_alert_target(webhook(Some(KEY), &[AlertKind::NeedsYou]), at("2026-03-01T10:00:00Z"))
            .unwrap();
        store.record_delivery(&first.target_id, Ok(()), at("2026-03-01T11:00:00Z")).unwrap();

        let again = NewTarget {
            added_by: "someone-else".to_string(),
            ..webhook(Some("whk_second"), &[AlertKind::Done])
        };
        let (second, created) = store.add_alert_target(again, at("2026-03-05T00:00:00Z")).unwrap();
        assert!(!created);
        assert_eq!(
            second,
            AlertTarget {
                kinds: kinds(&[AlertKind::Done]),
                last_ok_at: Some(at("2026-03-01T11:00:00Z")),
                ..first.clone()
            },
            "id, added_at, added_by and the delivery record stay"
        );
        assert_eq!(store.alert_targets().unwrap().len(), 1);
        assert_eq!(store.alert_target_key(&first.target_id).unwrap().unwrap().expose(), "whk_second");
    }

    #[test]
    fn adding_again_without_a_key_keeps_the_stored_key() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let now = at("2026-03-01T10:00:00Z");
        let (first, _) = store.add_alert_target(webhook(Some(KEY), &[AlertKind::NeedsYou]), now).unwrap();
        let (second, created) = store.add_alert_target(webhook(None, &[AlertKind::Exited]), now).unwrap();
        assert!(!created && second.has_key);
        assert_eq!(second.kinds, kinds(&[AlertKind::Exited]));
        assert_eq!(store.alert_target_key(&first.target_id).unwrap().unwrap().expose(), KEY);
    }

    #[test]
    fn the_same_value_of_another_kind_is_another_target() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let now = at("2026-03-01T10:00:00Z");
        let (webhook_target, _) = store.add_alert_target(webhook(None, &[AlertKind::Done]), now).unwrap();
        let (terminal_target, created) = store.add_alert_target(terminal(ADDRESS), now).unwrap();
        assert!(created);
        assert_ne!(webhook_target.target_id, terminal_target.target_id);
        assert!(!webhook_target.has_key);
        assert_eq!(store.alert_targets().unwrap().len(), 2);
    }

    #[test]
    fn shown_forms() {
        let shown = |kind, value: &str| {
            AlertTarget {
                target_id: "t_1".to_string(),
                kind,
                value: value.to_string(),
                kinds: BTreeSet::new(),
                has_key: false,
                added_at: at("2026-03-01T10:00:00Z"),
                added_by: "cli".to_string(),
                last_ok_at: None,
                last_error: None,
            }
            .value_shown()
        };
        assert_eq!(shown(TargetKind::Terminal, "s7"), "s7");
        assert_eq!(shown(TargetKind::Webhook, "https://example.com/hook/abcdef"), "example.com…cdef");
        assert_eq!(
            shown(TargetKind::Webhook, "https://user:pw@example.com:8443/h?x=1234"),
            "example.com…1234"
        );
        // An address that is not encrypted says so.
        assert_eq!(shown(TargetKind::Webhook, "http://[::1]:9000/hook"), "http://[::1]…hook");
        assert_eq!(
            shown(TargetKind::Webhook, "HTTP://hooks.example.com/in/abcd"),
            "http://hooks.example.com…abcd"
        );
        assert_eq!(shown(TargetKind::Webhook, "https://example.com?token=한글키값"), "example.com…한글키값");
        assert_eq!(shown(TargetKind::Webhook, "example.com/abc"), "example.com…/abc");
        assert_eq!(shown(TargetKind::Webhook, "abc"), "abc…abc");
    }

    #[test]
    fn delivery_results_are_recorded() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let (target, _) =
            store.add_alert_target(webhook(None, &[AlertKind::Done]), at("2026-03-01T10:00:00Z")).unwrap();
        let id = target.target_id;

        assert!(store.record_delivery(&id, Err(DeliveryError::Timeout), at("2026-03-01T10:01:00Z")).unwrap());
        let failed = &store.alert_targets().unwrap()[0];
        assert_eq!((failed.last_ok_at, failed.last_error), (None, Some(DeliveryError::Timeout)));

        assert!(store.record_delivery(&id, Ok(()), at("2026-03-01T10:02:00Z")).unwrap());
        let delivered = &scratch.store().alert_targets().unwrap()[0];
        assert_eq!((delivered.last_ok_at, delivered.last_error), (Some(at("2026-03-01T10:02:00Z")), None));

        assert!(store.record_delivery(&id, Err(DeliveryError::Http5xx), at("2026-03-01T10:03:00Z")).unwrap());
        let failed_again = &store.alert_targets().unwrap()[0];
        assert_eq!(failed_again.last_ok_at, Some(at("2026-03-01T10:02:00Z")), "the last success stays");
        assert_eq!(failed_again.last_error, Some(DeliveryError::Http5xx));

        assert!(!store.record_delivery("t_missing", Ok(()), at("2026-03-01T10:04:00Z")).unwrap());
    }

    #[test]
    fn delivery_error_words() {
        let words: Vec<String> = [
            DeliveryError::Refused,
            DeliveryError::Http4xx,
            DeliveryError::Http5xx,
            DeliveryError::Timeout,
            DeliveryError::Unreachable,
            DeliveryError::Blocked,
            DeliveryError::Gone,
            DeliveryError::Failed,
        ]
        .iter()
        .map(|error| serde_json::to_value(error).unwrap().as_str().unwrap().to_string())
        .collect();
        assert_eq!(
            words,
            ["refused", "http_4xx", "http_5xx", "timeout", "unreachable", "blocked", "gone", "failed"]
        );
    }

    #[test]
    fn targets_are_removed_by_id() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let now = at("2026-03-01T10:00:00Z");
        let (hook, _) = store.add_alert_target(webhook(Some(KEY), &[AlertKind::Done]), now).unwrap();
        let (live, _) = store.add_alert_target(terminal("s1"), now).unwrap();

        assert!(store.remove_alert_target(&hook.target_id).unwrap());
        assert!(!store.remove_alert_target(&hook.target_id).unwrap());
        assert_eq!(scratch.store().alert_targets().unwrap(), [live]);
        assert!(!fs::read_to_string(store.data_dir().join(TARGETS_FILE)).unwrap().contains(KEY));
    }

    #[test]
    fn a_channel_target_is_kept_under_its_name_and_listed_with_it() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let new = NewTarget {
            kind: TargetKind::Channel,
            value: "desk".to_string(),
            kinds: kinds(&[AlertKind::NeedsYou, AlertKind::Error]),
            key: None,
            added_by: "cli".to_string(),
        };
        let (target, created) = store.add_alert_target(new, at("2026-03-01T10:00:00Z")).unwrap();
        assert!(created);
        assert_eq!(scratch.store().alert_targets().unwrap(), std::slice::from_ref(&target));
        let json = serde_json::to_value(&target).unwrap();
        assert_eq!(
            (&json["kind"], &json["value_shown"]),
            (&serde_json::json!("channel"), &serde_json::json!("desk"))
        );
        assert_eq!(json["has_key"], false);
        // The same name as a session id is another target.
        let (session, created) =
            store.add_alert_target(terminal("desk"), at("2026-03-01T10:00:00Z")).unwrap();
        assert!(created);
        assert_ne!(session.target_id, target.target_id);
    }

    // ---- an entry of a kind this version does not know ----------------------

    /// What a later version could have written: a kind this one does not
    /// know, with a field it does not know and a key of its own.
    const LATER_KEY: &str = "pgn_live_77aa01";

    fn later_entry() -> serde_json::Value {
        serde_json::json!({
            "target_id": "t_0000beef",
            "kind": "pigeon",
            "value": "loft-3",
            "kinds": ["needs_you", "hatched"],
            "key": LATER_KEY,
            "added_at": "2026-02-01T00:00:00Z",
            "added_by": "cli",
            "ring": {"colour": "red", "number": 7}
        })
    }

    /// The targets file with `entry` put in at `position`.
    fn put_in(store: &Store, position: usize, entry: serde_json::Value) {
        let path = store.data_dir().join(TARGETS_FILE);
        let mut file: serde_json::Value = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap(),
            Err(_) => serde_json::json!({"targets": []}),
        };
        file["targets"].as_array_mut().unwrap().insert(position, entry);
        fs::write(&path, serde_json::to_vec_pretty(&file).unwrap()).unwrap();
    }

    fn entries(store: &Store) -> Vec<serde_json::Value> {
        let bytes = fs::read(store.data_dir().join(TARGETS_FILE)).unwrap();
        let file: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        file["targets"].as_array().unwrap().clone()
    }

    #[test]
    fn an_entry_of_an_unknown_kind_is_skipped_and_the_other_targets_stay_usable() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let now = at("2026-03-01T10:00:00Z");
        let (hook, _) = store.add_alert_target(webhook(Some(KEY), &[AlertKind::Done]), now).unwrap();
        let (live, _) = store.add_alert_target(terminal("s1"), now).unwrap();
        put_in(&store, 1, later_entry());

        // It is no target here; the two around it are what they were.
        let (targets, unread) = scratch.store().alert_targets_and_unread().unwrap();
        assert_eq!(targets, [hook.clone(), live.clone()]);
        assert_eq!(unread, 1);
        assert_eq!(store.alert_targets().unwrap().len(), 2);
        assert_eq!(store.alert_target_key(&hook.target_id).unwrap().unwrap().expose(), KEY);
        // Not by its id either: no key is handed out, no delivery recorded, nothing removed.
        assert_eq!(store.alert_target_key("t_0000beef").unwrap(), None);
        assert!(!store.record_delivery("t_0000beef", Ok(()), now).unwrap());
        assert!(!store.remove_alert_target("t_0000beef").unwrap());
        // And nothing of it is printed.
        let printed = format!("{targets:?} {}", serde_json::to_string(&targets).unwrap());
        assert!(!printed.contains(LATER_KEY) && !printed.contains("loft-3"), "{printed}");

        // Everything a target can have done to it still works.
        assert!(store.record_delivery(&live.target_id, Err(DeliveryError::Blocked), now).unwrap());
        let (again, created) = store.add_alert_target(webhook(None, &[AlertKind::Exited]), now).unwrap();
        assert!(!created);
        assert_eq!(again.target_id, hook.target_id);
        assert!(store.remove_alert_target(&hook.target_id).unwrap());
        assert_eq!(store.alert_targets_and_unread().unwrap().0.len(), 1);

        // A file that holds nothing else reads as a file without targets.
        let alone = Scratch::new();
        put_in(&alone.store(), 0, later_entry());
        assert_eq!(alone.store().alert_targets_and_unread().unwrap(), (Vec::new(), 1));
    }

    #[test]
    fn an_entry_of_an_unknown_kind_is_still_in_the_file_after_every_rewrite_with_all_its_fields() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let now = at("2026-03-01T10:00:00Z");
        let (hook, _) = store.add_alert_target(webhook(Some(KEY), &[AlertKind::Done]), now).unwrap();
        put_in(&store, 1, later_entry());

        // Every kind of rewrite: a new target, new kinds, a delivery, a removal.
        let (live, _) = store.add_alert_target(terminal("s1"), now).unwrap();
        assert_eq!(entries(&store)[1], later_entry(), "after a target was added");
        store.add_alert_target(webhook(None, &[AlertKind::Exited]), now).unwrap();
        assert_eq!(entries(&store)[1], later_entry(), "after kinds were changed");
        store.record_delivery(&live.target_id, Ok(()), now).unwrap();
        assert_eq!(entries(&store)[1], later_entry(), "after a delivery was recorded");
        store.remove_alert_target(&hook.target_id).unwrap();
        store.remove_alert_target(&live.target_id).unwrap();
        // It stays when every target is gone, and where it was among them.
        assert_eq!(entries(&store), [later_entry()]);
        assert_eq!(scratch.store().alert_targets_and_unread().unwrap(), (Vec::new(), 1));
    }

    #[test]
    fn a_new_target_never_takes_the_id_of_an_entry_of_an_unknown_kind() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let (hook, _) =
            store.add_alert_target(webhook(None, &[AlertKind::Done]), at("2026-03-01T10:00:00Z")).unwrap();
        put_in(&store, 0, later_entry());
        let file = store.read_targets().unwrap();
        // Drawn in turn: the id of the skipped entry, the id of the target,
        // and one that is free. Only the third is taken.
        let mut series =
            ["t_0000beef".to_string(), hook.target_id.clone(), "t_0000f00d".to_string()].into_iter();
        let id = unused_id(&file, || Ok(series.next().unwrap())).unwrap();
        assert_eq!(id, "t_0000f00d");
        assert_eq!(series.next(), None, "all three were drawn");
        // And a target added to that file has an id of none of them.
        let (second, _) = store.add_alert_target(terminal("s1"), at("2026-03-01T10:00:00Z")).unwrap();
        assert!(second.target_id != "t_0000beef" && second.target_id != hook.target_id);
    }

    #[test]
    fn only_an_unknown_kind_word_is_read_past_a_kind_that_is_no_word_is_damage() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let path = store.data_dir().join(TARGETS_FILE);
        let good = serde_json::json!({
            "target_id": "t_1", "kind": "webhook", "value": ADDRESS, "kinds": ["done"],
            "added_at": "2026-03-01T10:00:00Z", "added_by": "cli"
        });
        let without = |field: &str| {
            let mut entry = later_entry();
            entry.as_object_mut().unwrap().remove(field);
            entry
        };
        let with = |field: &str, value: serde_json::Value| {
            let mut entry = later_entry();
            entry[field] = value;
            entry
        };
        let damaged = [
            // No kind, or a kind that is no word: a mistake, not a later version.
            without("kind"),
            with("kind", serde_json::json!(7)),
            with("kind", serde_json::Value::Null),
            with("kind", serde_json::json!(["pigeon"])),
            with("kind", serde_json::json!({"word": "pigeon"})),
            // No entry at all.
            serde_json::json!("pigeon"),
            serde_json::json!(["t_0000beef", "pigeon"]),
        ];
        for entry in damaged {
            let text = serde_json::json!({"targets": [good, entry]}).to_string();
            fs::write(&path, &text).unwrap();
            let error = store.alert_targets().unwrap_err();
            assert!(matches!(error, StoreError::Damaged { .. }), "{text}: {error:?}");
            assert!(!format!("{error} {error:?}").contains(LATER_KEY), "{error:?}");
            assert!(store.add_alert_target(terminal("s1"), at("2026-03-01T10:00:00Z")).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), text, "reported, not replaced");
        }
        // A known kind next to an unknown one must still be whole itself.
        let mut broken = good.clone();
        broken["kinds"] = serde_json::json!(KEY);
        let text = serde_json::json!({"targets": [later_entry(), broken]}).to_string();
        fs::write(&path, &text).unwrap();
        let error = store.alert_targets().unwrap_err();
        assert!(matches!(error, StoreError::Damaged { .. }), "{error:?}");
        assert!(!format!("{error} {error:?}").contains(KEY), "{error:?}");
    }

    /// A live target of the id `id`, as a file holds it.
    fn live_entry(id: &str) -> serde_json::Value {
        serde_json::json!({
            "target_id": id, "kind": "webhook", "value": ADDRESS, "kinds": ["done"],
            "added_at": "2026-03-01T10:00:00Z", "added_by": "cli"
        })
    }

    /// The file made of `entries` is damage: reported with the entry's
    /// value left out, and left as it is by every write.
    fn assert_damage(store: &Store, entries: &[serde_json::Value], why: &str) {
        let path = store.data_dir().join(TARGETS_FILE);
        let text = serde_json::json!({ "targets": entries }).to_string();
        fs::write(&path, &text).unwrap();
        let error = store.alert_targets().unwrap_err();
        assert!(matches!(error, StoreError::Damaged { .. }), "{why}: {text}: {error:?}");
        assert!(!format!("{error} {error:?}").contains(LATER_KEY), "{why}: {error:?}");
        assert!(store.add_alert_target(terminal("s1"), at("2026-03-01T10:00:00Z")).is_err(), "{why}");
        assert_eq!(fs::read_to_string(&path).unwrap(), text, "{why}: reported, not replaced");
    }

    #[test]
    fn an_entry_whose_kind_has_not_the_shape_of_a_kind_word_is_damage_not_a_later_kind() {
        let scratch = Scratch::new();
        let store = scratch.store();
        for kind in ["", "Webhook", "WEBHOOK", "web hook", "9lives", "_pigeon", "pi-geon", "pigeon\n"] {
            let mut entry = later_entry();
            entry["kind"] = serde_json::json!(kind);
            assert_damage(&store, &[live_entry("t_0000cafe"), entry], &format!("kind {kind:?}"));
        }
        // What does have the shape is read past, even when it is a misspelt
        // known kind in lowercase: it shows as the standing trouble only.
        for kind in ["pigeon", "webhok", "chan_nel2"] {
            let mut entry = later_entry();
            entry["kind"] = serde_json::json!(kind);
            let text = serde_json::json!({"targets": [live_entry("t_0000cafe"), entry]}).to_string();
            fs::write(store.data_dir().join(TARGETS_FILE), text).unwrap();
            let (targets, unread) = store.alert_targets_and_unread().unwrap();
            assert_eq!((targets.len(), unread), (1, 1), "kind {kind:?}");
        }
    }

    #[test]
    fn an_entry_of_an_unknown_kind_without_an_id_of_the_shape_of_ids_is_damage() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let without = {
            let mut entry = later_entry();
            entry.as_object_mut().unwrap().remove("target_id");
            entry
        };
        let with = |id: serde_json::Value| {
            let mut entry = later_entry();
            entry["target_id"] = id;
            entry
        };
        let cases = [
            ("no target_id", without),
            ("a number", with(serde_json::json!(7))),
            ("null", with(serde_json::Value::Null)),
            ("empty", with(serde_json::json!(""))),
            ("no prefix", with(serde_json::json!("0000beef"))),
            ("too short", with(serde_json::json!("t_beef"))),
            ("too long", with(serde_json::json!("t_0000beef0"))),
            ("not hex", with(serde_json::json!("t_0000beeg"))),
            ("upper case", with(serde_json::json!("t_0000BEEF"))),
            ("the kind alone", serde_json::json!({"kind": "pigeon"})),
        ];
        for (why, entry) in cases {
            assert_damage(&store, &[live_entry("t_0000cafe"), entry], why);
        }
    }

    #[test]
    fn an_entry_of_an_unknown_kind_that_shares_its_id_with_another_entry_is_damage() {
        let scratch = Scratch::new();
        let store = scratch.store();
        // With a live target, and with another skipped entry, in either order.
        assert_damage(&store, &[live_entry("t_0000beef"), later_entry()], "a live target before");
        assert_damage(&store, &[later_entry(), live_entry("t_0000beef")], "a live target after");
        assert_damage(&store, &[later_entry(), later_entry()], "two skipped entries");
        // The same shape with ids of their own reads.
        let path = store.data_dir().join(TARGETS_FILE);
        let mut other = later_entry();
        other["target_id"] = serde_json::json!("t_0000f00d");
        let text =
            serde_json::json!({"targets": [live_entry("t_0000cafe"), later_entry(), other]}).to_string();
        fs::write(&path, text).unwrap();
        assert_eq!(store.alert_targets_and_unread().unwrap().1, 2);
    }

    #[test]
    fn without_an_entry_of_an_unknown_kind_a_file_is_read_as_strictly_as_ever() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let path = store.data_dir().join(TARGETS_FILE);
        // A field given twice: a reading that went by values alone would take
        // the second one. Both readings refuse it, so this stays damage.
        let twice = format!(
            "{{\"targets\":[{{\"target_id\":\"t_1\",\"kind\":\"terminal\",\"kind\":\"webhook\",\"value\":\"{ADDRESS}\",\"kinds\":[\"done\"],\"added_at\":\"2026-03-01T10:00:00Z\",\"added_by\":\"cli\"}}]}}"
        );
        fs::write(&path, &twice).unwrap();
        let error = store.alert_targets().unwrap_err();
        assert!(matches!(error, StoreError::Damaged { .. }), "{error:?}");
        assert!(store.add_alert_target(terminal("s1"), at("2026-03-01T10:00:00Z")).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), twice);

        // Next to an entry of an unknown kind it is the same mistake: the
        // reading that skips that entry does not take the last of two.
        let beside = format!(
            "{{\"targets\":[{},{}]}}",
            later_entry(),
            twice.trim_start_matches("{\"targets\":[").trim_end_matches("]}")
        );
        fs::write(&path, &beside).unwrap();
        let error = store.alert_targets().unwrap_err();
        assert!(matches!(error, StoreError::Damaged { .. }), "{error:?}");
        assert!(!format!("{error} {error:?}").contains(LATER_KEY), "{error:?}");
        assert!(store.add_alert_target(terminal("s1"), at("2026-03-01T10:00:00Z")).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), beside);
        // And a field given twice inside the entry that is skipped.
        let skipped = format!(
            "{{\"targets\":[{}]}}",
            later_entry().to_string().replacen("\"value\"", "\"value\":\"x\",\"value\"", 1)
        );
        fs::write(&path, &skipped).unwrap();
        assert!(matches!(store.alert_targets().unwrap_err(), StoreError::Damaged { .. }));
    }
}
