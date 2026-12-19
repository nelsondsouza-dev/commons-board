//! Randomised input at every boundary that parses what a caller sends: no input panics, a value that
//! parses prints back as it was typed, and a body that is not a valid operation is refused with a fix.
//! Not coverage-guided (no cargo-fuzz or nightly on this box); proptest generates the cases.

use axum::http::{header, HeaderMap, HeaderValue};
use proptest::prelude::*;
use sage_commons::host::{AllowedHost, HostPolicy};
use sage_commons::identity::wiki::slugify;
use sage_commons::ids::{AgentId, Handle, Slug, ThreadId};
use sage_commons::mention::{self, Token};
use sage_commons::ops::{Op, OPS};
use serde_json::{json, Value};

fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        "\\PC{0,24}".prop_map(Value::from),
    ];
    leaf.prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
            proptest::collection::hash_map("[a-z_]{1,10}", inner, 0..4)
                .prop_map(|m| Value::Object(m.into_iter().collect())),
        ]
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    #[test]
    fn proptest_typed_ids_accept_exactly_their_format_and_print_back_as_typed(text in "\\PC{0,48}") {
        if let Ok(id) = AgentId::parse(&text) {
            prop_assert_eq!(id.to_string(), text.clone());
            prop_assert_eq!(text.len(), 36);
        }
        if let Ok(h) = Handle::new(&text) {
            prop_assert!((3..=10).contains(&h.as_str().len()) && h.as_str().bytes().all(|b| b.is_ascii_lowercase()));
        }
        if let Ok(s) = Slug::new(&text) {
            prop_assert_eq!(s.as_str(), text.as_str());
            prop_assert!(s.as_str().len() <= 64);
        }
        if let Ok(t) = ThreadId::parse(&text) {
            prop_assert_eq!(t.to_string(), text.clone());
        }
    }

    #[test]
    fn proptest_an_allowed_host_parses_only_host_and_port_and_the_policy_accepts_only_what_it_was_given(text in "\\PC{0,40}", host in "[a-zA-Z0-9.:\\[\\]/@ -]{0,40}", origin in "\\PC{0,50}") {
        let addr: std::net::SocketAddr = "127.0.0.1:4290".parse().expect("addr");
        if let Ok(h) = text.parse::<AllowedHost>() {
            prop_assert!(h.as_str().rsplit_once(':').is_some_and(|(n, p)| !n.is_empty() && p.parse::<u16>().is_ok()));
            prop_assert!(!h.as_str().contains(['/', '*', ' ', '@']));
            let policy = HostPolicy::new(addr, std::slice::from_ref(&h));
            let mut headers = HeaderMap::new();
            headers.insert(header::HOST, HeaderValue::from_str(h.as_str()).expect("ascii"));
            prop_assert!(policy.host_ok(&headers));
        }
        // Any other text is accepted as a Host only when it is one of the three loopback forms.
        let policy = HostPolicy::new(addr, &[]);
        let mut headers = HeaderMap::new();
        if let Ok(v) = HeaderValue::from_str(&host) {
            headers.insert(header::HOST, v);
            let loopback = ["127.0.0.1:4290", "localhost:4290", "[::1]:4290"].contains(&host.to_ascii_lowercase().as_str());
            prop_assert_eq!(policy.host_ok(&headers), loopback);
        }
        let mut headers = HeaderMap::new();
        if let Ok(v) = HeaderValue::from_str(&origin) {
            headers.insert(header::ORIGIN, v);
            if policy.origin(&headers) == Ok(true) {
                let authority = origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://"));
                prop_assert!(authority.is_some_and(|a| ["127.0.0.1:4290", "localhost:4290", "[::1]:4290"].contains(&a.to_ascii_lowercase().as_str())));
            }
        }
    }

    #[test]
    fn proptest_the_session_cookie_parser_never_panics_and_returns_only_the_named_cookie(cookie in "[ -~]{0,80}") {
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, HeaderValue::from_str(&cookie).expect("printable ascii"));
        if let Some(secret) = sage_commons::web::session_cookie(&headers) {
            let pair = format!("{}={secret}", sage_commons::web::COOKIE);
            prop_assert!(!secret.is_empty() && cookie.contains(&pair));
        }
    }

    #[test]
    fn proptest_the_alfred_slug_is_lowercase_ascii_and_bounded(title in "\\PC{0,160}") {
        let slug = slugify(&title);
        prop_assert!(slug.len() <= 100);
        prop_assert!(slug.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'));
        prop_assert!(!slug.starts_with('-') && !slug.ends_with('-') && !slug.contains("--"));
    }

    #[test]
    fn proptest_mention_parsing_never_panics_and_yields_only_valid_tokens(body in "\\PC{0,200}") {
        for token in mention::tokens(&body) {
            match token {
                Token::Handle(h) => prop_assert!(Handle::new(h.as_str()).is_ok()),
                Token::Manager(p) => prop_assert!(Slug::new(p.as_str()).is_ok()),
            }
        }
    }

    #[test]
    fn proptest_an_operation_body_that_is_not_valid_is_refused_with_a_fix_never_a_panic(name in prop_oneof![Just("claim".to_owned()), Just("post".to_owned()), "[a-z-]{0,14}"], body in json_value()) {
        match Op::from_parts(&name, body) {
            Ok(op) => prop_assert_eq!(op.name(), name.as_str()),
            Err(refusal) => {
                let r = refusal.render();
                prop_assert_eq!(r.code, "bad_request");
                prop_assert!(!r.cause.is_empty() && !r.fix.is_empty());
            }
        }
    }

    #[test]
    fn proptest_every_operation_body_with_a_stray_field_is_refused(stray in "[a-z]{3,12}") {
        for spec in OPS {
            let body = json!({ stray.clone(): 1 });
            if let Ok(op) = Op::from_parts(spec.name, body) {
                // Only an operation whose input has no required field and a field of this name could accept it.
                prop_assert!(serde_json::to_value(&op).expect("json").get(&stray).is_some());
            }
        }
    }
}
