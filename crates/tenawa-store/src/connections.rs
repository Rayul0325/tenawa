//! Connections: who may reach this computer from outside (`login`, `key`) and
//! which computers joined it (`member`).
//!
//! The key of a connection is shown exactly once, when it is created. The
//! file holds only its non-reversible form, and there is no way to read a key
//! back: a presented key is checked by recomputing.
//!
//! A `login` connection is not used with a key but with two tokens the app
//! gets after the login was approved: an access token that opens the door
//! for a short time, and a refresh token that renews both. They are kept
//! the same way, as non-reversible forms only. Every renewal replaces both.
//! A refresh token that was already replaced is taken once more for a short
//! grace (the answer to the app may have been lost). That second answer
//! gives up the token the first answer had issued, so such a token is
//! remembered too (the latest few). A replaced refresh token that comes back
//! later than the grace, and a token given up that way that comes back
//! within a refresh token's lifetime counted from when it was given up, mean
//! two parties hold tokens of the same login: the login is removed.

use crate::error::{Result, StoreError};
use crate::secret::{self, KeyHash, Secret};
use crate::{Store, fsio};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use tenawa_core::Level;

pub(crate) const CONNECTIONS_FILE: &str = "connections.json";
const ID_PREFIX: &str = "c_";
/// How many refresh tokens given up inside a grace a login remembers; when
/// there would be more, the one given up longest ago is forgotten first.
const GIVEN_UP_KEPT: usize = 8;

/// How a connection came to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionKind {
    /// An outside app approved through the login flow.
    Login,
    /// A key issued for an agent or an automation.
    Key,
    /// A computer joined under this main computer.
    Member,
}

/// One connection, exactly as `tenawa connections` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connection {
    pub id: String,
    /// The name given at creation; for a `member` its host name.
    pub name: String,
    pub kind: ConnectionKind,
    /// `view` or `full` for `login` and `key`; always `None` for `member`.
    pub level: Option<Level>,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
}

/// What to create. A `login` or `key` connection cannot be described without
/// a level (there is no default level), and a `member` cannot be given one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewConnection {
    Login {
        name: String,
        level: Level,
    },
    Key {
        name: String,
        level: Level,
    },
    /// A joined computer. Its host name must not be taken by another
    /// member; names that differ only in letter case are the same name.
    Member {
        host: String,
    },
}

/// How long the tokens of a login live.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenLifetimes {
    /// How long an access token opens the door.
    pub access: TimeDelta,
    /// How long a refresh token renews. Every renewal starts it anew.
    pub refresh: TimeDelta,
    /// How long after a renewal the replaced refresh token is taken once
    /// more (the answer may have been lost on its way to the app).
    pub retry_grace: TimeDelta,
}

/// The tokens of a login, as they are handed to the app. This is the only
/// copy there will ever be: send it and drop it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginTokens {
    pub access: Secret,
    pub refresh: Secret,
    pub access_expires_at: DateTime<Utc>,
    pub refresh_expires_at: DateTime<Utc>,
}

/// What became of a presented refresh token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Renewal {
    /// Both tokens were replaced.
    Renewed { connection: Connection, tokens: LoginTokens },
    /// No login renews with this: never issued, run out, revoked, or
    /// issued to another app.
    Refused,
    /// A refresh token that had been replaced came back after the grace, or
    /// one that a renewal inside the grace had given up came back within a
    /// refresh token's lifetime of that. Two parties hold tokens of this
    /// login, so it was removed.
    Reused { connection: Connection },
}

/// The tokens of a login in their stored form.
#[derive(Clone, Serialize, Deserialize)]
struct StoredLogin {
    /// The registered app the tokens were issued to.
    client: String,
    access: KeyHash,
    access_expires_at: DateTime<Utc>,
    refresh: KeyHash,
    refresh_expires_at: DateTime<Utc>,
    /// The refresh token the last renewal replaced, and when.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replaced: Option<Replaced>,
    /// The refresh tokens a renewal inside the grace gave up (the token
    /// that was current when the app asked again with the replaced one),
    /// and when each was given up. Newest last; at most [`GIVEN_UP_KEPT`]
    /// (an older one may stay in the file until newer ones push it out: it
    /// is not matched once a refresh token's lifetime has passed since it
    /// was given up).
    /// Left out of the file while empty, so an older program reads it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    given_up: Vec<Replaced>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Replaced {
    refresh: KeyHash,
    at: DateTime<Utc>,
}

impl StoredLogin {
    /// New tokens for `client`, issued at `now`.
    fn issue(
        client: &str,
        lifetimes: TokenLifetimes,
        replaced: Option<Replaced>,
        given_up: Vec<Replaced>,
        now: DateTime<Utc>,
    ) -> Result<(StoredLogin, LoginTokens)> {
        let tokens = LoginTokens {
            access: secret::new_token("at")?,
            refresh: secret::new_token("rt")?,
            access_expires_at: later(now, lifetimes.access),
            refresh_expires_at: later(now, lifetimes.refresh),
        };
        let stored = StoredLogin {
            client: client.to_string(),
            access: KeyHash::of(&tokens.access)?,
            access_expires_at: tokens.access_expires_at,
            refresh: KeyHash::of(&tokens.refresh)?,
            refresh_expires_at: tokens.refresh_expires_at,
            replaced,
            given_up,
        };
        Ok((stored, tokens))
    }
}

/// `now` plus `by`, or the end of time when that cannot be told.
fn later(now: DateTime<Utc>, by: TimeDelta) -> DateTime<Utc> {
    now.checked_add_signed(by).unwrap_or(DateTime::<Utc>::MAX_UTC)
}

#[derive(Serialize, Deserialize)]
struct Stored {
    #[serde(flatten)]
    connection: Connection,
    key: KeyHash,
    /// The tokens of a `login`, once its app has collected them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    login: Option<StoredLogin>,
}

impl Stored {
    /// Whether `presented` opens the door for this connection at `now`: the
    /// key of a `key` or a `member`, the access token of a `login` while
    /// its time lasts. (The key the store made for a login's row was never
    /// shown to anyone and opens nothing.)
    fn admits(&self, presented: &str, now: DateTime<Utc>) -> bool {
        match self.connection.kind {
            ConnectionKind::Login => self
                .login
                .as_ref()
                .is_some_and(|login| login.access_expires_at > now && login.access.matches(presented)),
            ConnectionKind::Key | ConnectionKind::Member => self.key.matches(presented),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct ConnectionsFile {
    connections: Vec<Stored>,
}

impl Store {
    fn read_connections(&self) -> Result<ConnectionsFile> {
        let path = self.data_file(CONNECTIONS_FILE);
        let file: ConnectionsFile = fsio::read_json(&path)?;
        // A level is missing exactly for members. A file saying otherwise was
        // changed by hand; passing it on would create a connection without a
        // level, which must not exist.
        match file
            .connections
            .iter()
            .find(|stored| {
                (stored.connection.kind == ConnectionKind::Member) != stored.connection.level.is_none()
            })
            .map(|stored| stored.connection.id.clone())
        {
            Some(id) => Err(StoreError::Damaged {
                path,
                problem: format!("connection `{id}` has a level that does not fit its kind"),
            }),
            None => Ok(file),
        }
    }

    /// Create a connection and its key. The returned secret is the only copy
    /// of the key there will ever be: show it once and drop it.
    pub fn create_connection(&self, new: NewConnection, now: DateTime<Utc>) -> Result<(Connection, Secret)> {
        let _lock = self.lock()?;
        let mut file = self.read_connections()?;
        let (name, kind, level) = match new {
            NewConnection::Login { name, level } => (name, ConnectionKind::Login, Some(level)),
            NewConnection::Key { name, level } => (name, ConnectionKind::Key, Some(level)),
            NewConnection::Member { host } => {
                // Two names that differ only in letter case are one name.
                let wanted = host.to_lowercase();
                let taken = file.connections.iter().any(|stored| {
                    stored.connection.kind == ConnectionKind::Member
                        && stored.connection.name.to_lowercase() == wanted
                });
                if taken {
                    return Err(StoreError::HostTaken { host });
                }
                (host, ConnectionKind::Member, None)
            }
        };
        let id =
            secret::new_id(ID_PREFIX, |id| file.connections.iter().any(|stored| stored.connection.id == id))?;
        let key = secret::new_key()?;
        let connection = Connection { id, name, kind, level, created_at: now, last_used_at: None };
        file.connections.push(Stored {
            connection: connection.clone(),
            key: KeyHash::of(&key)?,
            login: None,
        });
        fsio::write_json(&self.data_file(CONNECTIONS_FILE), &file)?;
        Ok((connection, key))
    }

    /// Every connection, oldest first.
    pub fn connections(&self) -> Result<Vec<Connection>> {
        Ok(self.read_connections()?.connections.into_iter().map(|stored| stored.connection).collect())
    }

    /// The connection a presented key belongs to, if any.
    pub fn find_connection(&self, presented: &str) -> Result<Option<Connection>> {
        Ok(self
            .read_connections()?
            .connections
            .into_iter()
            .find(|stored| stored.key.matches(presented))
            .map(|stored| stored.connection))
    }

    /// The connection `presented` opens the door for at `now`, if any: a
    /// key, or the access token of a login while its time lasts. Neither a
    /// refresh token nor a token whose time is over opens anything.
    pub fn authenticate(&self, presented: &str, now: DateTime<Utc>) -> Result<Option<Connection>> {
        Ok(self
            .read_connections()?
            .connections
            .into_iter()
            .find(|stored| stored.admits(presented, now))
            .map(|stored| stored.connection))
    }

    /// Give the login `id` its tokens, issued to the registered app
    /// `client`. Tokens it had are replaced. `None` when no `login`
    /// connection has this id: keys and joined computers get no tokens.
    pub fn issue_login_tokens(
        &self,
        id: &str,
        client: &str,
        lifetimes: TokenLifetimes,
        now: DateTime<Utc>,
    ) -> Result<Option<LoginTokens>> {
        let _lock = self.lock()?;
        let mut file = self.read_connections()?;
        let Some(stored) = file
            .connections
            .iter_mut()
            .find(|stored| stored.connection.id == id && stored.connection.kind == ConnectionKind::Login)
        else {
            return Ok(None);
        };
        let (login, tokens) = StoredLogin::issue(client, lifetimes, None, Vec::new(), now)?;
        stored.login = Some(login);
        fsio::write_json(&self.data_file(CONNECTIONS_FILE), &file)?;
        Ok(Some(tokens))
    }

    /// Renew the login `presented` is the refresh token of, for the app
    /// `client`. See [`Renewal`].
    pub fn renew_login_tokens(
        &self,
        presented: &str,
        client: &str,
        lifetimes: TokenLifetimes,
        now: DateTime<Utc>,
    ) -> Result<Renewal> {
        let _lock = self.lock()?;
        let mut file = self.read_connections()?;
        enum Found {
            Current,
            Replaced(DateTime<Utc>),
            GivenUp,
        }
        let found = file.connections.iter().enumerate().find_map(|(index, stored)| {
            let login = stored.login.as_ref().filter(|login| login.client == client)?;
            if login.refresh.matches(presented) {
                return (login.refresh_expires_at > now).then_some((index, Found::Current));
            }
            if let Some(replaced) =
                login.replaced.as_ref().filter(|replaced| replaced.refresh.matches(presented))
            {
                return Some((index, Found::Replaced(replaced.at)));
            }
            // A token given up longer ago than a refresh token lives is like
            // any refresh token whose time is over: refused, and the login
            // stays. This is the one place where the age is judged.
            login
                .given_up
                .iter()
                .any(|given_up| {
                    given_up.refresh.matches(presented)
                        && now.signed_duration_since(given_up.at) <= lifetimes.refresh
                })
                .then_some((index, Found::GivenUp))
        });
        let Some((index, found)) = found else {
            return Ok(Renewal::Refused);
        };
        let path = self.data_file(CONNECTIONS_FILE);
        // The tokens given up before are carried over by every renewal; the
        // cap below bounds the list.
        let mut given_up: Vec<Replaced> =
            file.connections[index].login.as_ref().map(|login| login.given_up.clone()).unwrap_or_default();
        let replaced = match found {
            Found::Current => {
                let refresh = file.connections[index].login.as_ref().map(|login| login.refresh.clone());
                refresh.map(|refresh| Replaced { refresh, at: now })
            }
            // Asked again shortly after: the first answer may have been
            // lost. The grace is counted from the first renewal, not from
            // this one, so it cannot be stretched by asking again. The token
            // the first answer issued is given up now, and remembered: if it
            // comes back, the app that got the first answer is still using
            // it.
            Found::Replaced(at) if now.signed_duration_since(at) <= lifetimes.retry_grace => {
                if let Some(current) =
                    file.connections[index].login.as_ref().map(|login| login.refresh.clone())
                {
                    given_up.push(Replaced { refresh: current, at: now });
                }
                file.connections[index].login.as_ref().and_then(|login| login.replaced.clone())
            }
            Found::Replaced(_) | Found::GivenUp => {
                let connection = file.connections.remove(index).connection;
                fsio::write_json(&path, &file)?;
                return Ok(Renewal::Reused { connection });
            }
        };
        if given_up.len() > GIVEN_UP_KEPT {
            given_up.drain(..given_up.len() - GIVEN_UP_KEPT);
        }
        let (login, tokens) = StoredLogin::issue(client, lifetimes, replaced, given_up, now)?;
        let stored = &mut file.connections[index];
        stored.login = Some(login);
        let connection = stored.connection.clone();
        fsio::write_json(&path, &file)?;
        Ok(Renewal::Renewed { connection, tokens })
    }

    /// Remove the logins that can no longer be used: those whose refresh
    /// token has run out, and those created more than `unredeemed_after`
    /// ago whose app never collected its tokens. Returns what was removed.
    pub fn prune_logins(&self, now: DateTime<Utc>, unredeemed_after: TimeDelta) -> Result<Vec<Connection>> {
        let dead = |stored: &Stored| {
            stored.connection.kind == ConnectionKind::Login
                && match &stored.login {
                    Some(login) => login.refresh_expires_at <= now,
                    None => now.signed_duration_since(stored.connection.created_at) > unredeemed_after,
                }
        };
        // Nothing to remove is the usual case: look before taking the lock.
        if !self.read_connections()?.connections.iter().any(dead) {
            return Ok(Vec::new());
        }
        let _lock = self.lock()?;
        let mut file = self.read_connections()?;
        let (removed, kept): (Vec<Stored>, Vec<Stored>) = file.connections.into_iter().partition(dead);
        file.connections = kept;
        if !removed.is_empty() {
            fsio::write_json(&self.data_file(CONNECTIONS_FILE), &file)?;
        }
        Ok(removed.into_iter().map(|stored| stored.connection).collect())
    }

    /// The registered apps that logins were issued tokens for.
    pub(crate) fn clients_with_logins(&self) -> Result<Vec<String>> {
        let file = self.read_connections()?;
        Ok(file.connections.into_iter().filter_map(|stored| stored.login.map(|login| login.client)).collect())
    }

    fn change_connection(
        &self,
        id: &str,
        change: impl FnOnce(&mut Connection) -> Result<()>,
    ) -> Result<Option<Connection>> {
        let _lock = self.lock()?;
        let mut file = self.read_connections()?;
        let Some(stored) = file.connections.iter_mut().find(|stored| stored.connection.id == id) else {
            return Ok(None);
        };
        change(&mut stored.connection)?;
        let changed = stored.connection.clone();
        fsio::write_json(&self.data_file(CONNECTIONS_FILE), &file)?;
        Ok(Some(changed))
    }

    /// Change the level of a `login` or `key` connection. `None` when no
    /// connection has this id; a `member` is refused (it has no level).
    pub fn set_connection_level(&self, id: &str, level: Level) -> Result<Option<Connection>> {
        self.change_connection(id, |connection| {
            if connection.kind == ConnectionKind::Member {
                return Err(StoreError::MemberHasNoLevel);
            }
            connection.level = Some(level);
            Ok(())
        })
    }

    /// Note that a connection was just used. Returns whether it exists.
    pub fn touch_connection(&self, id: &str, now: DateTime<Utc>) -> Result<bool> {
        let touched = self.change_connection(id, |connection| {
            connection.last_used_at = Some(now);
            Ok(())
        })?;
        Ok(touched.is_some())
    }

    /// Remove a connection; its key stops working. Returns whether it existed.
    pub fn revoke_connection(&self, id: &str) -> Result<bool> {
        let _lock = self.lock()?;
        let mut file = self.read_connections()?;
        let before = file.connections.len();
        file.connections.retain(|stored| stored.connection.id != id);
        if file.connections.len() == before {
            return Ok(false);
        }
        fsio::write_json(&self.data_file(CONNECTIONS_FILE), &file)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Scratch, at, files_under};
    use chrono::TimeDelta;
    use std::fs;

    fn key(name: &str, level: Level) -> NewConnection {
        NewConnection::Key { name: name.to_string(), level }
    }

    fn member(host: &str) -> NewConnection {
        NewConnection::Member { host: host.to_string() }
    }

    #[test]
    fn a_created_key_finds_its_connection_and_nothing_else_does() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let now = at("2026-03-01T10:00:00Z");
        let (bot, bot_key) = store.create_connection(key("bot", Level::View), now).unwrap();
        let (app, app_key) = store
            .create_connection(NewConnection::Login { name: "chat app".to_string(), level: Level::Full }, now)
            .unwrap();

        assert_eq!(
            bot,
            Connection {
                id: bot.id.clone(),
                name: "bot".to_string(),
                kind: ConnectionKind::Key,
                level: Some(Level::View),
                created_at: now,
                last_used_at: None,
            }
        );
        assert_eq!((app.kind, app.level), (ConnectionKind::Login, Some(Level::Full)));
        assert_ne!(bot.id, app.id);
        assert_ne!(bot_key, app_key);

        assert_eq!(store.find_connection(bot_key.expose()).unwrap(), Some(bot.clone()));
        assert_eq!(store.find_connection(app_key.expose()).unwrap(), Some(app.clone()));
        assert_eq!(store.find_connection("tnw_0000").unwrap(), None);
        assert_eq!(store.find_connection("").unwrap(), None);
        assert_eq!(store.find_connection(&bot.id).unwrap(), None, "an id is not a key");
        assert_eq!(store.connections().unwrap(), [bot, app]);
    }

    #[test]
    fn the_original_of_a_key_is_in_no_file() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let now = at("2026-03-01T10:00:00Z");
        let secrets = [
            store.create_connection(key("bot", Level::Full), now).unwrap().1,
            store
                .create_connection(NewConnection::Login { name: "app".to_string(), level: Level::View }, now)
                .unwrap()
                .1,
            store.create_connection(member("studio"), now).unwrap().1,
        ];
        store.touch_connection(&store.connections().unwrap()[0].id, now).unwrap();
        store.update_settings(|settings| settings.host = Some("main".to_string())).unwrap();

        let files = files_under(&[store.config_dir(), store.data_dir()]);
        assert!(files.iter().any(|path| path.ends_with(CONNECTIONS_FILE)), "{files:?}");
        for path in &files {
            let bytes = fs::read(path).unwrap();
            for secret in &secrets {
                // Without the public prefix: not even the random part may be there.
                let random_part = &secret.expose().as_bytes()[secret::KEY_PREFIX.len()..];
                assert!(
                    !bytes.windows(random_part.len()).any(|window| window == random_part),
                    "a key was written to {}",
                    path.display()
                );
            }
        }
    }

    #[test]
    fn listing_has_exactly_the_public_fields() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let now = at("2026-03-01T10:00:00Z");
        store.create_connection(key("bot", Level::View), now).unwrap();
        store.create_connection(member("studio"), now).unwrap();

        let listed = serde_json::to_value(store.connections().unwrap()).unwrap();
        let bot = listed[0].as_object().unwrap();
        let mut fields: Vec<&str> = bot.keys().map(String::as_str).collect();
        fields.sort_unstable();
        assert_eq!(fields, ["created_at", "id", "kind", "last_used_at", "level", "name"]);
        assert_eq!(listed[0]["kind"], "key");
        assert_eq!(listed[0]["level"], "view");
        assert_eq!(listed[0]["created_at"], "2026-03-01T10:00:00Z");
        assert!(listed[0]["last_used_at"].is_null());
        assert_eq!(listed[1]["kind"], "member");
        assert!(listed[1]["level"].is_null(), "a joined computer has no level");
        assert_eq!(listed[1]["name"], "studio");
    }

    #[test]
    fn a_second_member_with_the_same_host_name_is_refused() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let now = at("2026-03-01T10:00:00Z");
        // Only member host names are unique: a key may carry the same name.
        store.create_connection(key("studio", Level::View), now).unwrap();
        let (first, first_key) = store.create_connection(member("studio"), now).unwrap();
        assert_eq!((first.kind, first.level), (ConnectionKind::Member, None));

        let second = store.create_connection(member("studio"), now);
        assert!(matches!(second, Err(StoreError::HostTaken { ref host }) if host == "studio"), "{second:?}");
        assert_eq!(store.connections().unwrap().len(), 2, "the refused computer left nothing behind");

        store.create_connection(member("laptop"), now).unwrap();
        assert_eq!(store.find_connection(first_key.expose()).unwrap(), Some(first));

        // Letter case makes no other name: `Studio` is `studio`, in any script.
        for same in ["Studio", "STUDIO", "LapTop"] {
            let refused = store.create_connection(member(same), now);
            assert!(matches!(refused, Err(StoreError::HostTaken { .. })), "{same}: {refused:?}");
        }
        store.create_connection(member("Ärger"), now).unwrap();
        assert!(matches!(store.create_connection(member("ärger"), now), Err(StoreError::HostTaken { .. })));
        // The name is kept as it was typed.
        let names: Vec<String> = store.connections().unwrap().into_iter().map(|c| c.name).collect();
        assert!(names.contains(&"Ärger".to_string()) && names.contains(&"studio".to_string()), "{names:?}");
    }

    #[test]
    fn level_changes_for_outside_connections_and_never_for_members() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let now = at("2026-03-01T10:00:00Z");
        let (bot, bot_key) = store.create_connection(key("bot", Level::View), now).unwrap();
        let (studio, _) = store.create_connection(member("studio"), now).unwrap();

        let changed = store.set_connection_level(&bot.id, Level::Full).unwrap().unwrap();
        assert_eq!(changed.level, Some(Level::Full));
        assert_eq!(store.find_connection(bot_key.expose()).unwrap().unwrap().level, Some(Level::Full));

        assert!(matches!(
            store.set_connection_level(&studio.id, Level::Full),
            Err(StoreError::MemberHasNoLevel)
        ));
        assert_eq!(store.connections().unwrap()[1].level, None);
        assert_eq!(store.set_connection_level("c_missing", Level::View).unwrap(), None);
    }

    #[test]
    fn touch_and_revoke() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let (bot, bot_key) =
            store.create_connection(key("bot", Level::View), at("2026-03-01T10:00:00Z")).unwrap();
        let (other, other_key) =
            store.create_connection(key("other", Level::View), at("2026-03-01T10:00:00Z")).unwrap();

        let used = at("2026-03-02T08:30:00Z");
        assert!(store.touch_connection(&bot.id, used).unwrap());
        assert!(!store.touch_connection("c_missing", used).unwrap());
        let listed = store.connections().unwrap();
        assert_eq!(listed[0].last_used_at, Some(used));
        assert_eq!(listed[1].last_used_at, None);

        assert!(store.revoke_connection(&bot.id).unwrap());
        assert!(!store.revoke_connection(&bot.id).unwrap());
        assert_eq!(store.find_connection(bot_key.expose()).unwrap(), None, "a revoked key stops working");
        assert_eq!(store.find_connection(other_key.expose()).unwrap(), Some(other));
    }

    fn login(store: &Store, name: &str, level: Level) -> Connection {
        store
            .create_connection(
                NewConnection::Login { name: name.to_string(), level },
                at("2026-03-01T10:00:00Z"),
            )
            .unwrap()
            .0
    }

    fn lifetimes() -> TokenLifetimes {
        TokenLifetimes {
            access: TimeDelta::seconds(3600),
            refresh: TimeDelta::days(30),
            retry_grace: TimeDelta::seconds(60),
        }
    }

    #[test]
    fn a_key_opens_the_door_and_a_login_only_with_an_issued_access_token() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let now = at("2026-03-01T10:00:00Z");
        let (bot, bot_key) = store.create_connection(key("bot", Level::View), now).unwrap();
        let (app, never_shown) = store
            .create_connection(NewConnection::Login { name: "app".to_string(), level: Level::Full }, now)
            .unwrap();

        assert_eq!(store.authenticate(bot_key.expose(), now).unwrap(), Some(bot));
        // A login that has no tokens yet opens nothing, not even with the
        // secret the store made for its row.
        assert_eq!(store.authenticate(never_shown.expose(), now).unwrap(), None);
        assert_eq!(store.authenticate("", now).unwrap(), None);
        assert_eq!(store.authenticate(&app.id, now).unwrap(), None);

        let tokens = store.issue_login_tokens(&app.id, "app_1", lifetimes(), now).unwrap().unwrap();
        assert!(tokens.access.expose().starts_with("tnw_at_"), "recognizable");
        assert!(tokens.refresh.expose().starts_with("tnw_rt_"), "recognizable");
        assert_ne!(tokens.access, tokens.refresh);
        assert_eq!(tokens.access_expires_at, at("2026-03-01T11:00:00Z"));
        assert_eq!(tokens.refresh_expires_at, at("2026-03-31T10:00:00Z"));
        assert_eq!(store.authenticate(tokens.access.expose(), now).unwrap(), Some(app.clone()));
        // The refresh token renews; it does not open the door.
        assert_eq!(store.authenticate(tokens.refresh.expose(), now).unwrap(), None);
        assert_eq!(store.authenticate(never_shown.expose(), now).unwrap(), None);
    }

    #[test]
    fn an_access_token_stops_working_when_its_time_is_over() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let app = login(&store, "app", Level::View);
        let issued = at("2026-03-01T10:00:00Z");
        let tokens = store.issue_login_tokens(&app.id, "app_1", lifetimes(), issued).unwrap().unwrap();
        let just_before = at("2026-03-01T10:59:59Z");
        assert_eq!(store.authenticate(tokens.access.expose(), just_before).unwrap(), Some(app));
        assert_eq!(store.authenticate(tokens.access.expose(), tokens.access_expires_at).unwrap(), None);
    }

    #[test]
    fn tokens_are_issued_to_logins_only() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let now = at("2026-03-01T10:00:00Z");
        let (bot, bot_key) = store.create_connection(key("bot", Level::View), now).unwrap();
        let (studio, _) = store.create_connection(member("studio"), now).unwrap();
        assert!(store.issue_login_tokens(&bot.id, "app_1", lifetimes(), now).unwrap().is_none());
        assert!(store.issue_login_tokens(&studio.id, "app_1", lifetimes(), now).unwrap().is_none());
        assert!(store.issue_login_tokens("c_missing", "app_1", lifetimes(), now).unwrap().is_none());
        assert_eq!(store.authenticate(bot_key.expose(), now).unwrap(), Some(bot), "the key still works");
    }

    #[test]
    fn a_renewal_replaces_both_tokens() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let app = login(&store, "app", Level::Full);
        let issued = at("2026-03-01T10:00:00Z");
        let first = store.issue_login_tokens(&app.id, "app_1", lifetimes(), issued).unwrap().unwrap();

        let later = at("2026-03-01T10:30:00Z");
        let Renewal::Renewed { connection, tokens: second } =
            store.renew_login_tokens(first.refresh.expose(), "app_1", lifetimes(), later).unwrap()
        else {
            panic!("the refresh token was not taken");
        };
        assert_eq!(connection, app);
        assert_ne!(second.access, first.access);
        assert_ne!(second.refresh, first.refresh);
        assert_eq!(second.access_expires_at, at("2026-03-01T11:30:00Z"));
        assert_eq!(second.refresh_expires_at, at("2026-03-31T10:30:00Z"), "the time starts anew");
        assert_eq!(store.authenticate(second.access.expose(), later).unwrap(), Some(app));
        assert_eq!(store.authenticate(first.access.expose(), later).unwrap(), None, "replaced");
    }

    #[test]
    fn a_refresh_token_renews_only_for_the_app_it_was_issued_to_and_only_in_its_time() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let app = login(&store, "app", Level::Full);
        let issued = at("2026-03-01T10:00:00Z");
        let tokens = store.issue_login_tokens(&app.id, "app_1", lifetimes(), issued).unwrap().unwrap();
        let refused = |presented: &str, client: &str, now: &str| {
            matches!(
                store.renew_login_tokens(presented, client, lifetimes(), at(now)).unwrap(),
                Renewal::Refused
            )
        };
        assert!(refused(tokens.refresh.expose(), "app_2", "2026-03-01T10:30:00Z"), "another app");
        assert!(refused(tokens.access.expose(), "app_1", "2026-03-01T10:30:00Z"), "an access token");
        assert!(refused("tnw_rt_0000", "app_1", "2026-03-01T10:30:00Z"));
        assert!(refused("", "app_1", "2026-03-01T10:30:00Z"));
        assert!(refused(tokens.refresh.expose(), "app_1", "2026-03-31T10:00:00Z"), "its time is over");
        // None of that cost the login anything.
        assert_eq!(
            store.authenticate(tokens.access.expose(), at("2026-03-01T10:30:00Z")).unwrap(),
            Some(app)
        );
        assert!(matches!(
            store.renew_login_tokens(
                tokens.refresh.expose(),
                "app_1",
                lifetimes(),
                at("2026-03-30T10:00:00Z")
            ),
            Ok(Renewal::Renewed { .. })
        ));
    }

    #[test]
    fn a_replaced_refresh_token_is_taken_once_more_shortly_after_and_ends_the_login_later() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let app = login(&store, "app", Level::Full);
        let other = login(&store, "other", Level::View);
        let issued = at("2026-03-01T10:00:00Z");
        let first = store.issue_login_tokens(&app.id, "app_1", lifetimes(), issued).unwrap().unwrap();
        let others = store.issue_login_tokens(&other.id, "app_2", lifetimes(), issued).unwrap().unwrap();
        let renewed = |presented: &Secret, now: &str| match store
            .renew_login_tokens(presented.expose(), "app_1", lifetimes(), at(now))
            .unwrap()
        {
            Renewal::Renewed { tokens, .. } => tokens,
            _ => panic!("the refresh token was not taken at {now}"),
        };
        let second = renewed(&first.refresh, "2026-03-01T10:30:00Z");
        // The answer got lost and the app asks again with the token it has.
        let third = renewed(&first.refresh, "2026-03-01T10:30:59Z");
        assert_eq!(store.authenticate(second.access.expose(), at("2026-03-01T10:31:00Z")).unwrap(), None);
        assert_eq!(
            store.authenticate(third.access.expose(), at("2026-03-01T10:31:00Z")).unwrap(),
            Some(app.clone())
        );

        // The same old token after the grace: somebody else has it. The
        // login ends; the other login is untouched.
        let outcome = store
            .renew_login_tokens(first.refresh.expose(), "app_1", lifetimes(), at("2026-03-01T10:31:01Z"))
            .unwrap();
        assert!(matches!(outcome, Renewal::Reused { ref connection } if *connection == app), "{outcome:?}");
        assert_eq!(store.authenticate(third.access.expose(), at("2026-03-01T10:31:02Z")).unwrap(), None);
        assert!(matches!(
            store.renew_login_tokens(
                third.refresh.expose(),
                "app_1",
                lifetimes(),
                at("2026-03-01T10:31:02Z")
            ),
            Ok(Renewal::Refused)
        ));
        assert_eq!(store.connections().unwrap(), std::slice::from_ref(&other));
        assert_eq!(
            store.authenticate(others.access.expose(), at("2026-03-01T10:31:02Z")).unwrap(),
            Some(other)
        );
    }

    /// The refresh token of `tokens` presented for the app `app_1` at `now`.
    fn renew_at(store: &Store, tokens: &LoginTokens, now: &str) -> Renewal {
        store.renew_login_tokens(tokens.refresh.expose(), "app_1", lifetimes(), at(now)).unwrap()
    }

    fn renewed_tokens(outcome: Renewal) -> LoginTokens {
        match outcome {
            Renewal::Renewed { tokens, .. } => tokens,
            other => panic!("the refresh token was not taken: {other:?}"),
        }
    }

    #[test]
    fn a_refresh_token_given_up_inside_the_grace_ends_the_login_when_it_comes_back() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let app = login(&store, "app", Level::Full);
        let first = store
            .issue_login_tokens(&app.id, "app_1", lifetimes(), at("2026-03-01T10:00:00Z"))
            .unwrap()
            .unwrap();
        let second = renewed_tokens(renew_at(&store, &first, "2026-03-01T10:30:00Z"));
        // The answer got lost: the app asks again with the token it has, eight
        // times, all inside one grace. The token of the first answer and seven
        // of the answers after it are given up (the eighth answer is the
        // current token).
        let mut current = second.clone();
        for second_of_the_minute in 1..=8 {
            let now = format!("2026-03-01T10:30:{second_of_the_minute:02}Z");
            current = renewed_tokens(renew_at(&store, &first, &now));
        }
        // The app goes on with the current token: a normal renewal, after
        // the grace.
        let latest = renewed_tokens(renew_at(&store, &current, "2026-03-01T10:35:00Z"));

        // The first answer had reached somebody after all: that party comes
        // with the token it got, the first one given up.
        let outcome = renew_at(&store, &second, "2026-03-01T10:36:00Z");
        assert!(matches!(outcome, Renewal::Reused { ref connection } if *connection == app), "{outcome:?}");
        assert_eq!(store.connections().unwrap(), []);
        assert_eq!(store.authenticate(latest.access.expose(), at("2026-03-01T10:36:01Z")).unwrap(), None);
        assert!(matches!(renew_at(&store, &latest, "2026-03-01T10:36:01Z"), Renewal::Refused));
    }

    #[test]
    fn a_refresh_token_given_up_longer_ago_than_a_refresh_token_lives_is_refused_and_the_login_stays() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let app = login(&store, "app", Level::Full);
        let first = store
            .issue_login_tokens(&app.id, "app_1", lifetimes(), at("2026-03-01T10:00:00Z"))
            .unwrap()
            .unwrap();
        let second = renewed_tokens(renew_at(&store, &first, "2026-03-01T10:30:00Z"));
        // The second token is given up at 10:30:30 on the 1st.
        let third = renewed_tokens(renew_at(&store, &first, "2026-03-01T10:30:30Z"));
        // The app keeps the login alive, and does not renew again after the
        // age of the given-up token has passed.
        let _fourth = renewed_tokens(renew_at(&store, &third, "2026-03-30T10:00:00Z"));

        // 30 days and a second after it was given up.
        let outcome = renew_at(&store, &second, "2026-03-31T10:30:31Z");
        assert!(matches!(outcome, Renewal::Refused), "{outcome:?}");
        assert_eq!(store.connections().unwrap(), [app], "the login is still there");
    }

    #[test]
    fn the_ninth_refresh_token_given_up_pushes_out_the_first_which_is_then_refused() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let app = login(&store, "app", Level::Full);
        let first = store
            .issue_login_tokens(&app.id, "app_1", lifetimes(), at("2026-03-01T10:00:00Z"))
            .unwrap()
            .unwrap();
        let second = renewed_tokens(renew_at(&store, &first, "2026-03-01T10:30:00Z"));
        // Nine more times the app asks with the token of the first renewal,
        // all inside one grace: the second token and eight more are given up.
        for second_of_the_minute in 1..=9 {
            let now = format!("2026-03-01T10:30:{second_of_the_minute:02}Z");
            renewed_tokens(renew_at(&store, &first, &now));
        }

        let outcome = renew_at(&store, &second, "2026-03-01T10:30:10Z");
        assert!(matches!(outcome, Renewal::Refused), "{outcome:?}");
        assert_eq!(store.connections().unwrap(), [app], "the login is still there");
    }

    #[test]
    fn a_login_with_no_tokens_given_up_writes_no_such_key_and_a_file_without_it_reads() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let app = login(&store, "app", Level::Full);
        let first = store
            .issue_login_tokens(&app.id, "app_1", lifetimes(), at("2026-03-01T10:00:00Z"))
            .unwrap()
            .unwrap();
        let path = store.data_dir().join(CONNECTIONS_FILE);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"client\""), "{text}");
        assert!(!text.contains("given_up"), "an empty list is not written:\n{text}");
        let second = renewed_tokens(renew_at(&store, &first, "2026-03-01T10:30:00Z"));
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"replaced\""), "{text}");
        assert!(!text.contains("given_up"), "an empty list is not written:\n{text}");
        // Those files are what a program without the list wrote: they read
        // and renew as before.
        assert!(matches!(renew_at(&store, &second, "2026-03-01T10:31:00Z"), Renewal::Renewed { .. }));
    }

    #[test]
    fn logins_that_can_no_longer_be_used_are_pruned() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let now = at("2026-03-01T10:00:00Z");
        let (bot, _) = store.create_connection(key("bot", Level::View), now).unwrap();
        let (studio, _) = store.create_connection(member("studio"), now).unwrap();
        let live = login(&store, "live", Level::View);
        let lapsed = login(&store, "lapsed", Level::View);
        let never_redeemed = login(&store, "never redeemed", Level::Full);
        store
            .issue_login_tokens(&live.id, "app_1", lifetimes(), at("2026-03-10T10:00:00Z"))
            .unwrap()
            .unwrap();
        store.issue_login_tokens(&lapsed.id, "app_1", lifetimes(), now).unwrap().unwrap();
        let unredeemed_after = TimeDelta::seconds(900);

        // Nothing is too old yet.
        let early = store.prune_logins(at("2026-03-01T10:15:00Z"), unredeemed_after).unwrap();
        assert!(early.is_empty(), "{early:?}");
        // A login nobody collected tokens for.
        let gone = store.prune_logins(at("2026-03-01T10:15:01Z"), unredeemed_after).unwrap();
        assert_eq!(gone, [never_redeemed]);
        // A login whose refresh token ran out.
        let gone = store.prune_logins(at("2026-03-31T10:00:00Z"), unredeemed_after).unwrap();
        assert_eq!(gone, [lapsed]);
        assert_eq!(store.connections().unwrap(), [bot, studio, live]);
        assert!(store.prune_logins(at("2026-03-31T10:00:00Z"), unredeemed_after).unwrap().is_empty());
    }

    #[test]
    fn the_original_of_a_token_is_in_no_file() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let app = login(&store, "app", Level::Full);
        let issued = at("2026-03-01T10:00:00Z");
        let first = store.issue_login_tokens(&app.id, "app_1", lifetimes(), issued).unwrap().unwrap();
        let Renewal::Renewed { tokens: second, .. } = store
            .renew_login_tokens(first.refresh.expose(), "app_1", lifetimes(), at("2026-03-01T10:30:00Z"))
            .unwrap()
        else {
            panic!("the refresh token was not taken");
        };
        let files = files_under(&[store.config_dir(), store.data_dir()]);
        for path in &files {
            let bytes = fs::read(path).unwrap();
            for secret in [&first.access, &first.refresh, &second.access, &second.refresh] {
                let random_part = &secret.expose().as_bytes()["tnw_at_".len()..];
                assert_eq!(random_part.len(), 64);
                assert!(
                    !bytes.windows(random_part.len()).any(|window| window == random_part),
                    "a token was written to {}",
                    path.display()
                );
            }
        }
        // What is kept about the login besides the forms of its tokens.
        let text = fs::read_to_string(store.data_dir().join(CONNECTIONS_FILE)).unwrap();
        assert!(text.contains("\"client\": \"app_1\""), "{text}");
        let listed = serde_json::to_value(store.connections().unwrap()).unwrap();
        assert_eq!(listed[0].as_object().unwrap().len(), 6, "the listing has the six public fields only");
    }

    #[test]
    fn a_file_written_before_logins_had_tokens_still_reads() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let (bot, bot_key) =
            store.create_connection(key("bot", Level::View), at("2026-03-01T10:00:00Z")).unwrap();
        let text = fs::read_to_string(store.data_dir().join(CONNECTIONS_FILE)).unwrap();
        assert!(!text.contains("login"), "a key has no login part:\n{text}");
        assert_eq!(store.authenticate(bot_key.expose(), at("2026-03-01T10:00:00Z")).unwrap(), Some(bot));
    }

    #[test]
    fn a_file_with_a_level_that_does_not_fit_is_refused() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let (bot, _) = store.create_connection(key("bot", Level::View), at("2026-03-01T10:00:00Z")).unwrap();
        let path = store.data_dir().join(CONNECTIONS_FILE);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"level\": \"view\""), "{text}");
        fs::write(&path, text.replace("\"level\": \"view\"", "\"level\": null")).unwrap();

        let listed = store.connections();
        assert!(
            matches!(listed, Err(StoreError::Damaged { ref problem, .. }) if problem.contains(&bot.id)),
            "{listed:?}"
        );
        assert!(store.find_connection("tnw_0000").is_err());

        // The other way round: a joined computer that was given a level.
        fs::write(&path, &text).unwrap();
        let (studio, _) = store.create_connection(member("studio"), at("2026-03-01T10:00:00Z")).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"level\": null"), "{text}");
        fs::write(&path, text.replace("\"level\": null", "\"level\": \"full\"")).unwrap();
        let listed = store.connections();
        assert!(
            matches!(listed, Err(StoreError::Damaged { ref problem, .. }) if problem.contains(&studio.id)),
            "{listed:?}"
        );
    }
}
