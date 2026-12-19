use super::*;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::thread::ThreadId;
use tracing::field::{Field, Visit};
use tracing_subscriber::layer::{Context, SubscriberExt as _};
use tracing_subscriber::Layer;

/// Span fields seen so far, by the thread that recorded them: tests run in parallel threads.
type Seen = Mutex<HashMap<ThreadId, BTreeMap<String, String>>>;

fn seen() -> &'static Seen {
    static SEEN: OnceLock<Seen> = OnceLock::new();
    SEEN.get_or_init(|| {
        let layer = Capture;
        // One process-wide subscriber, so no callsite is registered as disabled by a test that ran earlier.
        let _ = tracing::subscriber::set_global_default(tracing_subscriber::registry().with(layer));
        Seen::default()
    })
}

struct Capture;

struct Collect;

impl Collect {
    fn put(field: &Field, value: String) {
        seen()
            .lock()
            .expect("lock")
            .entry(std::thread::current().id())
            .or_default()
            .insert(field.name().to_owned(), value);
    }
}

impl Visit for Collect {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        Self::put(field, format!("{value:?}"));
    }
    fn record_str(&mut self, field: &Field, value: &str) {
        Self::put(field, value.to_owned());
    }
}

impl<S: tracing::Subscriber> Layer<S> for Capture {
    fn on_new_span(
        &self,
        attrs: &tracing::span::Attributes<'_>,
        _: &tracing::span::Id,
        _: Context<'_, S>,
    ) {
        attrs.record(&mut Collect);
    }
    fn on_record(
        &self,
        _: &tracing::span::Id,
        values: &tracing::span::Record<'_>,
        _: Context<'_, S>,
    ) {
        values.record(&mut Collect);
    }
}

fn mine() -> BTreeMap<String, String> {
    seen()
        .lock()
        .expect("lock")
        .get(&std::thread::current().id())
        .cloned()
        .unwrap_or_default()
}

fn forget() {
    seen()
        .lock()
        .expect("lock")
        .remove(&std::thread::current().id());
}

#[test]
fn spans_are_on_unless_the_mode_is_off() {
    assert!(spans_on(None) && spans_on(Some("local_victoria")) && spans_on(Some("")));
    assert!(!spans_on(Some("off")));
}

#[test]
fn spans_are_exported_only_when_on_and_the_provider_flushes_on_shutdown() {
    assert!(tracer_provider(false, "http://127.0.0.1:1")
        .expect("off")
        .is_none());
    let provider = tracer_provider(true, "http://127.0.0.1:1/")
        .expect("on")
        .expect("a provider");
    provider.shutdown().expect("shutdown with nothing to flush");
    drop(Guard { provider: None });
}

#[test]
fn a_command_span_carries_the_agent_id_name_manager_and_outcome_under_the_documented_names() {
    seen();
    let w = crate::ops::tests::World::new();
    let who = crate::store::Store::with(&w.kit.store, |i| {
        let tx = i.conn.transaction().expect("tx");
        let m = crate::store::agents::live_by_handle(
            &tx,
            &crate::ids::Handle::new(&w.manager_handle).expect("handle"),
        )
        .expect("query")
        .expect("manager");
        (
            m.id.to_string(),
            m.manager.expect("manager of the manager").to_string(),
        )
    });
    forget();
    w.kit.ok(&w.manager, "channel-list", serde_json::json!({}));
    let spans = mine();
    assert_eq!(spans.get(AGENT_ID), Some(&who.0));
    assert_eq!(spans.get(AGENT_NAME), Some(&w.manager_handle));
    assert_eq!(spans.get(MANAGER_ID), Some(&who.1));
    assert_eq!(
        (
            spans.get(OP).map(String::as_str),
            spans.get(OUTCOME).map(String::as_str)
        ),
        (Some("channel-list"), Some("accepted"))
    );
    assert!(spans.contains_key(COMMAND_ID));
    // A refusal records its code and the outcome `refused`.
    forget();
    w.kit
        .code(&w.manager, "accept", serde_json::json!({"thread": "t-1"}));
    let spans = mine();
    assert_eq!(spans.get(OUTCOME).map(String::as_str), Some("refused"));
    assert!(spans.get(REFUSAL).is_some_and(|c| !c.is_empty()));
    assert_eq!(
        (AGENT_ID, AGENT_NAME),
        ("gen_ai.agent.id", "gen_ai.agent.name")
    );
}

#[test]
fn a_field_recorded_with_debug_formatting_is_captured_too() {
    seen();
    forget();
    let span = tracing::info_span!("probe", probe = ?5);
    drop(span);
    assert_eq!(mine().get("probe").map(String::as_str), Some("5"));
}

#[test]
fn a_resource_without_an_environment_is_dev_and_one_with_live_stays_live() {
    use opentelemetry::{Key, KeyValue};
    let environment = |resource: &opentelemetry_sdk::Resource| {
        resource
            .get(&Key::from_static_str("deployment.environment.name"))
            .map(|value| value.to_string())
    };
    let bare = opentelemetry_sdk::Resource::builder_empty()
        .with_attribute(KeyValue::new("service.name", "commons"))
        .build();
    let dev = with_default_environment(bare);
    assert_eq!(environment(&dev).as_deref(), Some("dev"));
    assert_eq!(
        dev.get(&Key::from_static_str("service.name"))
            .map(|v| v.to_string())
            .as_deref(),
        Some("commons"),
        "the other attributes are kept"
    );
    let live = opentelemetry_sdk::Resource::builder_empty()
        .with_attribute(KeyValue::new("deployment.environment.name", "live"))
        .build();
    assert_eq!(
        environment(&with_default_environment(live)).as_deref(),
        Some("live")
    );
}
