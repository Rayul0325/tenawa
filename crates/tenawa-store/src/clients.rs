//! Registered apps: what an outside app said about itself when it asked to
//! be allowed to start logins (its name and the addresses a login may
//! return to).
//!
//! Registering is open to anyone who can reach the service, so the list is
//! bounded: when it is full, the oldest app that no login was issued tokens
//! for makes room, and when every app has a login nothing more is taken.
//! An app has no secret (public clients only), so nothing here is one.

use crate::error::Result;
use crate::{Store, fsio, secret};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub(crate) const CLIENTS_FILE: &str = "login-clients.json";
const ID_PREFIX: &str = "app_";

/// One registered app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginClient {
    /// What the app presents as its `client_id`. Long and random.
    pub id: String,
    /// The name the app gave itself. Untrusted: shown to a person only
    /// after the caller has cleaned it.
    pub name: String,
    /// The addresses a login of this app may return to, compared exactly.
    pub redirect_uris: Vec<String>,
    pub created_at: DateTime<Utc>,
}

/// What an app registers with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewLoginClient {
    pub name: String,
    pub redirect_uris: Vec<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct ClientsFile {
    clients: Vec<LoginClient>,
}

impl Store {
    /// Register an app. At most `limit` apps are kept: when the list is
    /// full, the oldest app without a login is forgotten to make room.
    /// `None` when it is full of apps that have logins.
    pub fn register_login_client(
        &self,
        new: NewLoginClient,
        limit: usize,
        now: DateTime<Utc>,
    ) -> Result<Option<LoginClient>> {
        let _lock = self.lock()?;
        let path = self.data_file(CLIENTS_FILE);
        let mut file: ClientsFile = fsio::read_json(&path)?;
        while file.clients.len() >= limit {
            let in_use = self.clients_with_logins()?;
            let Some(oldest) = file.clients.iter().position(|client| !in_use.contains(&client.id)) else {
                return Ok(None);
            };
            file.clients.remove(oldest);
        }
        let client = LoginClient {
            id: secret::new_long_id(ID_PREFIX)?,
            name: new.name,
            redirect_uris: new.redirect_uris,
            created_at: now,
        };
        file.clients.push(client.clone());
        fsio::write_json(&path, &file)?;
        Ok(Some(client))
    }

    /// The registered app with this id, if there is one.
    pub fn login_client(&self, id: &str) -> Result<Option<LoginClient>> {
        Ok(self.login_clients()?.into_iter().find(|client| client.id == id))
    }

    /// Every registered app, oldest first.
    pub fn login_clients(&self) -> Result<Vec<LoginClient>> {
        let file: ClientsFile = fsio::read_json(&self.data_file(CLIENTS_FILE))?;
        Ok(file.clients)
    }

    /// Whether an app is registered under the name and with the addresses
    /// that `new` registers with. The name is compared as it is written:
    /// letters in another case or in another Unicode form make another
    /// name. The addresses are compared exactly and as a set: neither
    /// their order nor an address given twice makes another app.
    ///
    /// Yes or no, and nothing of the app that is there: its id is what it
    /// presents as its `client_id`, and whoever asks here needs no key.
    /// Read without the lock, like every reading, so of two apps that
    /// register at one moment both may be told "no".
    pub fn knows_login_client(&self, new: &NewLoginClient) -> Result<bool> {
        let asked: BTreeSet<&str> = new.redirect_uris.iter().map(String::as_str).collect();
        Ok(self.login_clients()?.iter().any(|client| {
            client.name == new.name
                && client.redirect_uris.iter().map(String::as_str).collect::<BTreeSet<_>>() == asked
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{Scratch, at};
    use crate::{NewConnection, TokenLifetimes};
    use chrono::TimeDelta;
    use tenawa_core::Level;

    fn app(name: &str) -> NewLoginClient {
        NewLoginClient { name: name.to_string(), redirect_uris: vec![format!("https://{name}.example/back")] }
    }

    #[test]
    fn a_registered_app_is_found_by_its_long_random_id() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let now = at("2026-03-01T10:00:00Z");
        let first = store.register_login_client(app("one"), 5, now).unwrap().unwrap();
        let second = store.register_login_client(app("two"), 5, now).unwrap().unwrap();
        assert_eq!(first.name, "one");
        assert_eq!(first.redirect_uris, ["https://one.example/back"]);
        assert_eq!(first.created_at, now);
        assert!(first.id.starts_with("app_") && first.id.len() == 36, "{}", first.id);
        assert_ne!(first.id, second.id);

        assert_eq!(scratch.store().login_client(&first.id).unwrap(), Some(first.clone()));
        assert_eq!(store.login_client("app_missing").unwrap(), None);
        assert_eq!(store.login_client("").unwrap(), None);
        assert_eq!(store.login_clients().unwrap(), [first, second]);
    }

    // What makes two registrations one app (the name, the addresses, their
    // order) is not tested here: each of the three comparisons has its one
    // test at the entrance, where the answer is used
    // (`crates/tenawa/tests/remote_bounds.rs`), and a test of it here would
    // fail together with that one. This test holds whichever of the three
    // is taken away.
    #[test]
    fn a_registered_app_is_known_and_one_that_nobody_registered_is_not() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let now = at("2026-03-01T10:00:00Z");
        assert!(!store.knows_login_client(&app("one")).unwrap(), "nothing is registered yet");

        store.register_login_client(app("one"), 5, now).unwrap().unwrap();
        store.register_login_client(app("two"), 5, now).unwrap().unwrap();
        assert!(store.knows_login_client(&app("one")).unwrap());
        assert!(store.knows_login_client(&app("two")).unwrap(), "not only the oldest is looked at");
        assert!(scratch.store().knows_login_client(&app("one")).unwrap(), "it is read from the file");
        // Another name and other addresses: an app nobody registered.
        assert!(!store.knows_login_client(&app("three")).unwrap());
        // Asking registers nothing.
        assert_eq!(store.login_clients().unwrap().len(), 2);
    }

    #[test]
    fn a_full_list_forgets_the_oldest_app_without_a_login_and_never_one_with() {
        let scratch = Scratch::new();
        let store = scratch.store();
        let now = at("2026-03-01T10:00:00Z");
        let lifetimes = TokenLifetimes {
            access: TimeDelta::seconds(60),
            refresh: TimeDelta::seconds(600),
            retry_grace: TimeDelta::seconds(5),
        };
        let with_login = store.register_login_client(app("kept"), 3, now).unwrap().unwrap();
        let (connection, _) = store
            .create_connection(NewConnection::Login { name: "kept".to_string(), level: Level::View }, now)
            .unwrap();
        store.issue_login_tokens(&connection.id, &with_login.id, lifetimes, now).unwrap().unwrap();
        let second = store.register_login_client(app("second"), 3, now).unwrap().unwrap();
        let third = store.register_login_client(app("third"), 3, now).unwrap().unwrap();

        // Full: the oldest without a login goes, the one with a login stays.
        let fourth = store.register_login_client(app("fourth"), 3, now).unwrap().unwrap();
        assert_eq!(store.login_clients().unwrap(), [with_login.clone(), third.clone(), fourth.clone()]);
        assert_eq!(store.login_client(&second.id).unwrap(), None);

        // A flood never makes the list longer than its limit.
        for round in 0..20 {
            store.register_login_client(app(&format!("flood{round}")), 3, now).unwrap().unwrap();
            assert_eq!(store.login_clients().unwrap().len(), 3);
        }
        assert_eq!(store.login_clients().unwrap()[0], with_login);

        // Full of apps with logins: nothing more is taken.
        let full = Scratch::new();
        let store = full.store();
        let only = store.register_login_client(app("only"), 1, now).unwrap().unwrap();
        let (connection, _) = store
            .create_connection(NewConnection::Login { name: "only".to_string(), level: Level::View }, now)
            .unwrap();
        store.issue_login_tokens(&connection.id, &only.id, lifetimes, now).unwrap().unwrap();
        assert_eq!(store.register_login_client(app("late"), 1, now).unwrap(), None);
        assert_eq!(store.login_clients().unwrap(), [only]);
        assert_eq!(store.register_login_client(app("none"), 0, now).unwrap(), None);
    }
}
