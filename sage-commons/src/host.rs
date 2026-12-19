//! Which `Host` and `Origin` values this server accepts. Commons binds to loopback only; a
//! `Host` that is not the server's own address is refused (DNS rebinding) unless the operator
//! named it with `commons serve --allowed-host <host:port>`, for a proxy such as `tailscale serve`
//! that forwards a name to the loopback port. `Origin` is checked on every POST, so a page on
//! another site cannot make a browser call the board with the user's cookie.

use axum::http::{header, HeaderMap};
use std::net::SocketAddr;

/// A `host:port` the operator accepts, validated once: lowercase host (letters, digits, dots and
/// hyphens, or a bracketed IPv6 literal) and a port. No wildcards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedHost(String);

impl AllowedHost {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::str::FromStr for AllowedHost {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let v = value.trim().to_ascii_lowercase();
        let bad = |why: &str| {
            format!("`{value}` is not an allowed host: {why}. Fix: give <host>:<port>, for example board.example.ts.net:4290")
        };
        let (host, port) = v.rsplit_once(':').ok_or_else(|| bad("it has no :port"))?;
        if port.parse::<u16>().is_err() {
            return Err(bad("the port is not a number from 0 to 65535"));
        }
        let literal = host.starts_with('[') && host.ends_with(']') && host.len() > 2;
        let name = !host.is_empty()
            && !host.starts_with(['-', '.'])
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
        if literal || name {
            Ok(Self(v))
        } else {
            Err(bad(
                "the host has characters a host name does not (no wildcards, paths or schemes)",
            ))
        }
    }
}

/// The accepted authorities: the server's own loopback forms plus the operator's list.
#[derive(Debug, Clone)]
pub struct HostPolicy {
    accepted: Vec<String>,
}

impl HostPolicy {
    #[must_use]
    pub fn new(addr: SocketAddr, allowed: &[AllowedHost]) -> Self {
        let port = addr.port();
        let mut accepted = vec![
            format!("127.0.0.1:{port}"),
            format!("localhost:{port}"),
            format!("[::1]:{port}"),
        ];
        accepted.extend(allowed.iter().map(|h| h.0.clone()));
        Self { accepted }
    }

    fn accepts(&self, authority: &str) -> bool {
        let authority = authority.to_ascii_lowercase();
        self.accepted.contains(&authority)
    }

    /// The `Host` header is present and accepted. A missing one is refused.
    #[must_use]
    pub fn host_ok(&self, headers: &HeaderMap) -> bool {
        headers
            .get(header::HOST)
            .and_then(|h| h.to_str().ok())
            .is_some_and(|h| self.accepts(h))
    }

    /// An `Origin`, when present, names an accepted authority (`http://` or `https://`, then the
    /// authority). The opaque origin `null` is refused. Absent is `Ok(false)`: a non-browser
    /// client sends none, and the caller decides whether that is enough for its credential.
    ///
    /// # Errors
    /// The refused origin, as sent.
    pub fn origin(&self, headers: &HeaderMap) -> Result<bool, String> {
        let Some(raw) = headers.get(header::ORIGIN) else {
            return Ok(false);
        };
        let origin = raw.to_str().unwrap_or("<not text>");
        let authority = origin
            .strip_prefix("http://")
            .or_else(|| origin.strip_prefix("https://"));
        match authority {
            Some(a) if self.accepts(a) => Ok(true),
            _ => Err(origin.to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> HostPolicy {
        HostPolicy::new(
            "127.0.0.1:4290".parse().expect("addr"),
            &["Board.example.ts.net:4290".parse().expect("host")],
        )
    }

    #[test]
    fn an_allowed_host_is_validated_and_lowercased_and_wildcards_are_refused() {
        for literal in ["[::1]:4290", "[a]:1"] {
            assert!(literal.parse::<AllowedHost>().is_ok(), "{literal}");
        }
        for bad in ["[]:80", "[abc:80", "abc]:80", "[:1"] {
            assert!(bad.parse::<AllowedHost>().is_err(), "{bad}");
        }
        let ok: AllowedHost = "Board.example.ts.net:4290".parse().expect("valid");
        assert_eq!(ok.as_str(), "board.example.ts.net:4290");
        for bad in [
            "",
            "host",
            "host:port",
            "*:4290",
            "a b:1",
            "https://h:1",
            "h/x:1",
            ":4290",
            "-h:1",
            "h:70000",
        ] {
            let e = bad.parse::<AllowedHost>().expect_err(bad);
            assert!(e.contains("Fix: give <host>:<port>"), "{bad}: {e}");
        }
    }

    #[test]
    fn host_and_origin_follow_the_policy() {
        let p = policy();
        let with = |name: header::HeaderName, v: &str| {
            let mut h = HeaderMap::new();
            h.insert(name, v.parse().expect("value"));
            h
        };
        assert!(p.host_ok(&with(header::HOST, "board.example.ts.net:4290")));
        assert!(p.host_ok(&with(header::HOST, "127.0.0.1:4290")));
        assert!(!p.host_ok(&with(header::HOST, "board.example.ts.net")));
        assert!(!p.host_ok(&HeaderMap::new()));
        assert_eq!(p.origin(&HeaderMap::new()), Ok(false));
        assert_eq!(
            p.origin(&with(header::ORIGIN, "https://board.example.ts.net:4290")),
            Ok(true)
        );
        assert_eq!(
            p.origin(&with(header::ORIGIN, "http://127.0.0.1:4290")),
            Ok(true)
        );
        assert!(p
            .origin(&with(header::ORIGIN, "https://evil.example"))
            .is_err());
        assert!(p.origin(&with(header::ORIGIN, "null")).is_err());
    }
}
