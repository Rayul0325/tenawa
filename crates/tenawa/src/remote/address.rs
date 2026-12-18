//! The addresses the entrance tells apps about, and which `Host` and
//! `Origin` it answers to.
//!
//! The entrance listens on `127.0.0.1` only. What an app is told (where the
//! MCP address is, where to register, where to send the person) is built
//! from the outside address of the settings: the address the tunnel in
//! front of this computer is reached at. Without one, or with one that is
//! not a plain `https://` address, the addresses are the loopback ones:
//! then only programs on this computer can connect.
//!
//! The outside address is at once the remote MCP address, the issuer of the
//! login and the resource the tokens are for.

use std::net::SocketAddr;
use tenawa_store::Settings;

const PROTECTED_RESOURCE: &str = "/.well-known/oauth-protected-resource";
const AUTHORIZATION_SERVER: &str = "/.well-known/oauth-authorization-server";

/// The paths below the outside address.
pub const REGISTER_PATH: &str = "/oauth/register";
pub const AUTHORIZE_PATH: &str = "/oauth/authorize";
pub const WAIT_PATH: &str = "/oauth/wait";
pub const TOKEN_PATH: &str = "/oauth/token";
/// Where a file link is opened (`?ticket=` names the link): a page on `GET`,
/// the file on `POST`.
pub const FILE_PATH: &str = "/file";
/// Where joined computers (and computers that ask to join) send their
/// messages. Not an MCP address: no outside caller gets anything here.
pub const LINK_PATH: &str = tenawa_link::LINK_PATH;
/// Where a joined computer dials the stream of one transfer of a file. Not an
/// MCP address either, and no outside caller gets anything here: it takes the
/// key of a joined computer and a transfer that was ordered on that computer.
pub const LINK_FILE_PATH: &str = tenawa_link::FILE_PATH;

/// The names this computer has for itself.
const LOOPBACK_HOSTS: [&str; 3] = ["127.0.0.1", "localhost", "[::1]"];

/// What a request asks for, by its path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// The MCP address itself.
    Mcp,
    /// Where an app learns which login this resource takes (RFC 9728).
    ResourceMetadata,
    /// Where an app learns how the login works (RFC 8414).
    ServerMetadata,
    Register,
    Authorize,
    Wait,
    Token,
    /// The line of joined computers.
    Link,
    /// The stream of one transfer of a file on the line of joined computers.
    LinkFile,
    /// A file link: the page of one file on `GET`, the file on `POST`.
    File,
}

/// The addresses of one moment: the settings as they are now and the port
/// the entrance listens on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Addresses {
    /// `scheme://host[:port]`.
    origin: String,
    /// The path of the outside address without a trailing slash; empty for
    /// an address without a path.
    path: String,
    /// Whether these are built from the outside address of the settings.
    outside: bool,
    /// The `host[:port]` of the outside address, lower case.
    authority: Option<String>,
    /// The loopback port.
    port: u16,
    /// Origins of browser pages the owner allowed besides the entrance's own.
    allowed_origins: Vec<String>,
}

/// The parts of a plain `https://host[:port][/path]` address. `None` for
/// anything else: another scheme, a user name, a query, a fragment, or a
/// character that has no business in an address.
pub(crate) fn outside_parts(address: &str) -> Option<(String, String)> {
    let rest = address.strip_prefix("https://")?;
    let (authority, path) = match rest.find('/') {
        Some(slash) => rest.split_at(slash),
        None => (rest, ""),
    };
    let plain_host = !authority.is_empty()
        && authority.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b':'))
        && authority.bytes().any(|byte| byte.is_ascii_alphabetic() || byte.is_ascii_digit())
        && !authority.starts_with(':')
        && !authority.ends_with(':');
    let plain_path = path
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'.' | b'_' | b'~'))
        && !path.contains("//")
        && !path.split('/').any(|part| part == "." || part == "..");
    (plain_host && plain_path)
        .then(|| (authority.to_ascii_lowercase(), path.trim_end_matches('/').to_string()))
}

/// Whether `host` (a `Host` header, trimmed and in lower case) is one of
/// this computer's own names, with a port or without one.
fn is_own_name(host: &str) -> bool {
    let (name, port) = match host.rfind(':') {
        // The last colon of `[::1]` belongs to the address.
        Some(colon) if !host.ends_with(']') => (&host[..colon], Some(&host[colon + 1..])),
        _ => (host, None),
    };
    LOOPBACK_HOSTS.contains(&name)
        && port.is_none_or(|port| !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()))
}

impl Addresses {
    /// The addresses for these settings, with the entrance listening on
    /// `bound`.
    pub fn new(settings: &Settings, bound: SocketAddr) -> Addresses {
        let port = bound.port();
        let allowed_origins =
            settings.remote.allowed_origins.iter().map(|origin| origin.trim().to_ascii_lowercase()).collect();
        let outside = settings.outside.as_ref().and_then(|outside| outside_parts(&outside.address));
        match outside {
            Some((authority, path)) => Addresses {
                origin: format!("https://{authority}"),
                path,
                outside: true,
                authority: Some(authority),
                port,
                allowed_origins,
            },
            None => Addresses {
                origin: format!("http://127.0.0.1:{port}"),
                path: String::new(),
                outside: false,
                authority: None,
                port,
                allowed_origins,
            },
        }
    }

    /// Whether the settings name an outside address that can be used. When
    /// not, the addresses are the loopback ones.
    pub fn is_outside(&self) -> bool {
        self.outside
    }

    /// The remote MCP address. Also the issuer of the login and the
    /// resource its tokens are for.
    pub fn mcp(&self) -> String {
        format!("{}{}", self.origin, self.path)
    }

    /// The address of the login's own endpoint `path` (one of the
    /// `*_PATH` constants).
    pub fn endpoint(&self, path: &str) -> String {
        format!("{}{}{path}", self.origin, self.path)
    }

    /// Where the description of the protected resource is (RFC 9728: the
    /// well-known part goes between the host and the path).
    pub fn resource_metadata(&self) -> String {
        format!("{}{PROTECTED_RESOURCE}{}", self.origin, self.path)
    }

    /// Whether `resource` (what an app says it wants a token for) is this
    /// MCP address. Scheme and host compare without case, and one trailing
    /// slash makes no difference.
    pub fn is_this_resource(&self, resource: &str) -> bool {
        let scheme_and_host = self.origin.len();
        let asked = resource.strip_suffix('/').unwrap_or(resource);
        asked.is_char_boundary(scheme_and_host)
            && asked[..scheme_and_host].eq_ignore_ascii_case(&self.origin)
            && asked[scheme_and_host..] == self.path
    }

    /// Whether a request with this `Host` is one for this entrance: the
    /// outside address's host, or one of this computer's own names. A page
    /// of another site that points its name at `127.0.0.1` is not.
    pub fn host_allowed(&self, host: &str) -> bool {
        let host = host.trim().to_ascii_lowercase();
        if let Some(authority) = &self.authority
            && (host == *authority
                || format!("{host}:443") == *authority
                || host == format!("{authority}:443"))
        {
            return true;
        }
        is_own_name(&host)
    }

    /// Whether a request with this `Host` that [`Addresses::host_allowed`]
    /// takes names the outside address's host, and not one of this
    /// computer's own names (`127.0.0.1`, `localhost`, `[::1]`, with or
    /// without a port). Only this one is counted as "a request came in by
    /// the outside address's name".
    pub fn names_outside(&self, host: &str) -> bool {
        !is_own_name(&host.trim().to_ascii_lowercase()) && self.host_allowed(host)
    }

    /// Whether a request that names this `Origin` (a browser page made it)
    /// is taken: the entrance's own addresses, and what the owner allowed.
    pub fn origin_allowed(&self, origin: &str) -> bool {
        let origin = origin.trim().to_ascii_lowercase();
        let own_loopback = LOOPBACK_HOSTS.iter().any(|name| origin == format!("http://{name}:{}", self.port));
        origin == self.origin || own_loopback || self.allowed_origins.contains(&origin)
    }

    /// What `path` (the path of a request, without its query) asks for. The
    /// tunnel may hand a request on with the outside address's path or
    /// without it; both are understood.
    pub fn route(&self, path: &str) -> Option<Route> {
        let under = |prefix: &str| {
            path == prefix || path.strip_prefix(prefix).is_some_and(|rest| rest.starts_with('/'))
        };
        if under(PROTECTED_RESOURCE) {
            return Some(Route::ResourceMetadata);
        }
        if under(AUTHORIZATION_SERVER) {
            return Some(Route::ServerMetadata);
        }
        let below = path.strip_prefix(self.path.as_str()).unwrap_or(path);
        match below {
            "" | "/" => Some(Route::Mcp),
            AUTHORIZATION_SERVER => Some(Route::ServerMetadata),
            REGISTER_PATH => Some(Route::Register),
            AUTHORIZE_PATH => Some(Route::Authorize),
            WAIT_PATH => Some(Route::Wait),
            TOKEN_PATH => Some(Route::Token),
            LINK_PATH => Some(Route::Link),
            LINK_FILE_PATH => Some(Route::LinkFile),
            FILE_PATH => Some(Route::File),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tenawa_store::{AddressSource, OutsideAddress};

    fn bound() -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], 4100))
    }

    fn with_outside(address: &str) -> Addresses {
        let settings = Settings {
            outside: Some(OutsideAddress { address: address.to_string(), made_by: AddressSource::Manual }),
            ..Settings::default()
        };
        Addresses::new(&settings, bound())
    }

    #[test]
    fn without_an_outside_address_everything_is_loopback() {
        let addresses = Addresses::new(&Settings::default(), bound());
        assert!(!addresses.is_outside());
        assert_eq!(addresses.mcp(), "http://127.0.0.1:4100");
        assert_eq!(addresses.endpoint(TOKEN_PATH), "http://127.0.0.1:4100/oauth/token");
        assert_eq!(
            addresses.resource_metadata(),
            "http://127.0.0.1:4100/.well-known/oauth-protected-resource"
        );
    }

    #[test]
    fn the_advertised_addresses_come_from_the_outside_address() {
        let addresses = with_outside("https://Box.Example.ts.net/");
        assert!(addresses.is_outside());
        assert_eq!(addresses.mcp(), "https://box.example.ts.net");
        assert_eq!(addresses.endpoint(AUTHORIZE_PATH), "https://box.example.ts.net/oauth/authorize");
        assert_eq!(addresses.endpoint(FILE_PATH), "https://box.example.ts.net/file");
        assert_eq!(
            addresses.resource_metadata(),
            "https://box.example.ts.net/.well-known/oauth-protected-resource"
        );

        let below = with_outside("https://box.example.ts.net:8443/tenawa/");
        assert_eq!(below.mcp(), "https://box.example.ts.net:8443/tenawa");
        assert_eq!(below.endpoint(REGISTER_PATH), "https://box.example.ts.net:8443/tenawa/oauth/register");
        assert_eq!(below.endpoint(FILE_PATH), "https://box.example.ts.net:8443/tenawa/file");
        assert_eq!(
            below.resource_metadata(),
            "https://box.example.ts.net:8443/.well-known/oauth-protected-resource/tenawa"
        );
    }

    #[test]
    fn an_outside_address_that_is_not_plain_https_is_not_advertised() {
        for bad in [
            "http://box.example.ts.net",
            "box.example.ts.net",
            "https://",
            "https://user@box.example",
            "https://box.example/?x=1",
            "https://box.example/#top",
            "https://box.example/a/../b",
            "https://box.example//a",
            "https://box example",
            "https://:443",
            "https://box.example/a\"b",
            // A control character is none of the characters of a host or a path.
            "https://box.example/\u{1b}[2J",
            "https://box.example/a\tb",
            "https://box.example/a\nb",
            "https://box.example/a\u{85}b",
            "https://box\u{1b}.example",
            "ftp://box.example",
            "",
        ] {
            let addresses = with_outside(bad);
            assert!(!addresses.is_outside(), "{bad}");
            assert_eq!(addresses.mcp(), "http://127.0.0.1:4100", "{bad}");
        }
    }

    #[test]
    fn only_this_mcp_address_is_this_resource() {
        let addresses = with_outside("https://box.example.ts.net/tenawa");
        for same in [
            "https://box.example.ts.net/tenawa",
            "https://box.example.ts.net/tenawa/",
            "HTTPS://Box.Example.ts.net/tenawa",
        ] {
            assert!(addresses.is_this_resource(same), "{same}");
        }
        for other in [
            "https://box.example.ts.net",
            "https://box.example.ts.net/Tenawa",
            "https://box.example.ts.net/tenawa/mcp",
            "https://evil.example/tenawa",
            "https://xob.example.ts.net/tenawa",
            "http://box.example.ts.net/tenawa",
            "https://box.example.ts.net/tenawa//",
            "",
            "한글한글한글한글한글한글한글한글한글한글한글",
        ] {
            assert!(!addresses.is_this_resource(other), "{other}");
        }
    }

    #[test]
    fn a_request_is_answered_for_the_outside_host_and_this_computers_own_names_only() {
        let addresses = with_outside("https://box.example.ts.net");
        for host in [
            "box.example.ts.net",
            "BOX.example.ts.net",
            "box.example.ts.net:443",
            "127.0.0.1",
            "127.0.0.1:4100",
            "localhost:9",
            "[::1]",
            "[::1]:4100",
        ] {
            assert!(addresses.host_allowed(host), "{host}");
        }
        for host in [
            "evil.example",
            "evil.example:4100",
            "box.example.ts.net.evil.example",
            "box.example.ts.net:8443",
            "127.0.0.1.evil.example",
            "localhost:",
            "localhost:80a",
            "",
        ] {
            assert!(!addresses.host_allowed(host), "{host}");
        }
        // Without an outside address only this computer's own names.
        let loopback = Addresses::new(&Settings::default(), bound());
        assert!(loopback.host_allowed("127.0.0.1:4100"));
        assert!(!loopback.host_allowed("box.example.ts.net"));
        // A port in the outside address is part of the name.
        let ported = with_outside("https://box.example.ts.net:8443");
        assert!(ported.host_allowed("box.example.ts.net:8443"));
        assert!(!ported.host_allowed("box.example.ts.net"));
        // The port of https is the same name with and without it.
        let usual = with_outside("https://box.example.ts.net:443");
        assert!(usual.host_allowed("box.example.ts.net") && usual.host_allowed("box.example.ts.net:443"));
        assert!(!usual.host_allowed("box.example.ts.net:8443"));
    }

    #[test]
    fn only_the_outside_hosts_own_name_counts_as_the_outside_name() {
        let addresses = with_outside("https://box.example.ts.net");
        for host in
            ["box.example.ts.net", "BOX.example.ts.net", "box.example.ts.net:443", " box.example.ts.net "]
        {
            assert!(addresses.names_outside(host), "{host}");
        }
        for host in ["127.0.0.1", "127.0.0.1:4100", "localhost", "LOCALHOST:9", "[::1]", "[::1]:4100"] {
            assert!(addresses.host_allowed(host) && !addresses.names_outside(host), "{host}");
        }
        // What is not served here is not counted either.
        for host in ["evil.example", "box.example.ts.net:8443", "localhost:", ""] {
            assert!(!addresses.names_outside(host), "{host}");
        }
        // Without an outside address nothing is.
        let loopback = Addresses::new(&Settings::default(), bound());
        assert!(!loopback.names_outside("127.0.0.1:4100") && !loopback.names_outside("box.example.ts.net"));
        // An outside address whose name is one of this computer's own names
        // is not counted: those names are never "the outside name".
        let odd = with_outside("https://localhost:8443");
        assert!(odd.host_allowed("localhost:8443") && !odd.names_outside("localhost:8443"));
    }

    #[test]
    fn a_browser_page_is_taken_from_the_entrances_own_origin_or_an_allowed_one() {
        let mut settings = Settings {
            outside: Some(OutsideAddress {
                address: "https://box.example.ts.net/tenawa".to_string(),
                made_by: AddressSource::Manual,
            }),
            ..Settings::default()
        };
        let addresses = Addresses::new(&settings, bound());
        for own in [
            "https://box.example.ts.net",
            "HTTPS://BOX.example.ts.net",
            "http://127.0.0.1:4100",
            "http://localhost:4100",
        ] {
            assert!(addresses.origin_allowed(own), "{own}");
        }
        for other in [
            "https://evil.example",
            "null",
            "",
            "http://127.0.0.1:4101",
            "http://box.example.ts.net",
            "https://chat.example",
        ] {
            assert!(!addresses.origin_allowed(other), "{other}");
        }
        settings.remote.allowed_origins = vec!["https://Chat.example".to_string()];
        let addresses = Addresses::new(&settings, bound());
        assert!(addresses.origin_allowed("https://chat.example"));
        assert!(!addresses.origin_allowed("https://evil.example"));
        // The loopback addresses do not make the outside origin their own.
        let loopback = Addresses::new(&Settings::default(), bound());
        assert!(!loopback.origin_allowed("https://box.example.ts.net"));
    }

    #[test]
    fn the_stream_of_a_transfer_has_a_route_of_its_own_below_the_line() {
        let root = with_outside("https://box.example.ts.net");
        assert_eq!(LINK_FILE_PATH, "/link/file");
        for (path, route) in [
            ("/link", Some(Route::Link)),
            ("/link/file", Some(Route::LinkFile)),
            ("/link/", None),
            ("/link/file/", None),
            ("/link/files", None),
            ("/file/link", None),
        ] {
            assert_eq!(root.route(path), route, "{path}");
        }
        let below = with_outside("https://box.example.ts.net/tenawa");
        assert_eq!(below.route("/tenawa/link/file"), Some(Route::LinkFile));
        assert_eq!(below.route("/link/file"), Some(Route::LinkFile));
        assert_eq!(below.route("/tenawa/link"), Some(Route::Link));
    }

    #[test]
    fn paths_lead_to_their_routes_with_and_without_the_outside_path() {
        let root = with_outside("https://box.example.ts.net");
        let cases = [
            ("/", Some(Route::Mcp)),
            ("", Some(Route::Mcp)),
            ("/oauth/register", Some(Route::Register)),
            ("/oauth/authorize", Some(Route::Authorize)),
            ("/oauth/wait", Some(Route::Wait)),
            ("/oauth/token", Some(Route::Token)),
            ("/file", Some(Route::File)),
            ("/file/", None),
            ("/files", None),
            ("/.well-known/oauth-protected-resource", Some(Route::ResourceMetadata)),
            ("/.well-known/oauth-protected-resource/mcp", Some(Route::ResourceMetadata)),
            ("/.well-known/oauth-authorization-server", Some(Route::ServerMetadata)),
            ("/.well-known/oauth-protected-resourcex", None),
            ("/.well-known/openid-configuration", None),
            ("/mcp", None),
            ("/oauth/token/", None),
            ("/oauth", None),
            ("//", None),
        ];
        for (path, route) in cases {
            assert_eq!(root.route(path), route, "{path}");
        }

        let below = with_outside("https://box.example.ts.net/tenawa");
        let cases = [
            ("/tenawa", Some(Route::Mcp)),
            ("/tenawa/", Some(Route::Mcp)),
            ("/", Some(Route::Mcp)),
            ("/tenawa/oauth/token", Some(Route::Token)),
            ("/oauth/token", Some(Route::Token)),
            ("/tenawa/file", Some(Route::File)),
            ("/file", Some(Route::File)),
            ("/.well-known/oauth-protected-resource/tenawa", Some(Route::ResourceMetadata)),
            ("/.well-known/oauth-authorization-server/tenawa", Some(Route::ServerMetadata)),
            ("/tenawa/.well-known/oauth-authorization-server", Some(Route::ServerMetadata)),
            ("/tenawax", None),
            ("/tenawax/oauth/token", None),
            ("/other/oauth/token", None),
        ];
        for (path, route) in cases {
            assert_eq!(below.route(path), route, "{path}");
        }
    }
}
