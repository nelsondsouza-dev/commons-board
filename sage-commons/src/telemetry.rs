//! Spans on the event spine. Every command runs under one `commons.op` span carrying the
//! OpenTelemetry GenAI agent attributes (ADR-0047) and Sage's own manager link. The attribute names
//! are in Development status upstream; the constants below are the only place that changes.

use crate::identity::Identity;
use crate::refusal::Refusal;
use tracing::Span;

/// `gen_ai.agent.id`: the durable id Commons minted. The join key, never the handle.
pub const AGENT_ID: &str = "gen_ai.agent.id";
/// `gen_ai.agent.name`: the handle. Low cardinality (bounded by the pool).
pub const AGENT_NAME: &str = "gen_ai.agent.name";
/// Sage's own namespace: the id of the agent's manager, so a worker's span links to its manager.
pub const MANAGER_ID: &str = "sage.agent.manager_id";
pub const OP: &str = "commons.op";
pub const OUTCOME: &str = "commons.outcome";
pub const REFUSAL: &str = "commons.refusal";
pub const COMMAND_ID: &str = "commons.command_id";

/// The span one command runs under; the agent fields are filled in once the token is known.
#[must_use]
pub fn op_span(op: &str, command_id: Option<&str>) -> Span {
    tracing::info_span!(
        "commons.op",
        commons.op = op,
        commons.command_id = command_id.unwrap_or(""),
        gen_ai.agent.id = tracing::field::Empty,
        gen_ai.agent.name = tracing::field::Empty,
        sage.agent.manager_id = tracing::field::Empty,
        commons.outcome = tracing::field::Empty,
        commons.refusal = tracing::field::Empty,
    )
}

pub fn record_agent(span: &Span, who: &Identity) {
    span.record(AGENT_ID, who.id.to_string());
    span.record(AGENT_NAME, who.handle.as_str());
    if let Some(manager) = who.manager {
        span.record(MANAGER_ID, manager.to_string());
    }
}

pub fn record_outcome(span: &Span, refusal: Option<&Refusal>) {
    match refusal {
        None => span.record(OUTCOME, "accepted"),
        Some(r) => {
            span.record(REFUSAL, r.render().code);
            span.record(OUTCOME, "refused")
        }
    };
}

/// Flushes the exporter when the process ends.
pub struct Guard {
    provider: Option<Provider>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(provider) = self.provider.take() {
            // Nothing to do if the collector is down: spans are best effort, commands are not.
            let _ = provider.shutdown();
        }
    }
}

/// Spans are exported unless the observability mode is `off` (the gateway's switch).
fn spans_on(mode: Option<&str>) -> bool {
    mode != Some("off")
}

/// A process is `dev` unless its unit sets `OTEL_RESOURCE_ATTRIBUTES=deployment.environment.name=live`,
/// which `Resource::builder()` reads. The collector keeps only `live` spans (ADR-0051).
fn with_default_environment(resource: opentelemetry_sdk::Resource) -> opentelemetry_sdk::Resource {
    use opentelemetry::{Key, KeyValue};
    if resource
        .get(&Key::from_static_str("deployment.environment.name"))
        .is_some()
    {
        return resource;
    }
    opentelemetry_sdk::Resource::builder()
        .with_attributes(
            resource
                .iter()
                .map(|(key, value)| KeyValue::new(key.clone(), value.clone()))
                .chain([KeyValue::new("deployment.environment.name", "dev")]),
        )
        .build()
}

type Provider = opentelemetry_sdk::trace::SdkTracerProvider;

/// The span exporter to the collector at `base` (OTLP over HTTP), or none when spans are off.
fn tracer_provider(export: bool, base: &str) -> anyhow::Result<Option<Provider>> {
    use opentelemetry::KeyValue;
    use opentelemetry_otlp::WithExportConfig;
    if !export {
        return Ok(None);
    }
    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_endpoint(format!("{}/v1/traces", base.trim_end_matches('/')))
        .build()?;
    let resource = with_default_environment(
        opentelemetry_sdk::Resource::builder()
            .with_attributes([
                KeyValue::new("service.name", "commons"),
                KeyValue::new("service.namespace", "sage"),
            ])
            .build(),
    );
    let processor =
        opentelemetry_sdk::trace::span_processor_with_async_runtime::BatchSpanProcessor::builder(
            exporter,
            opentelemetry_sdk::runtime::TokioCurrentThread,
        )
        .build();
    Ok(Some(
        Provider::builder()
            .with_span_processor(processor)
            .with_resource(resource)
            .build(),
    ))
}

/// Install the process's subscriber: logs to stderr (the journal) and, unless
/// `SAGE_OBSERVABILITY_MODE=off`, spans over OTLP/HTTP to the same local collector the gateway
/// uses (`SAGE_OTEL_EXPORTER_OTLP_ENDPOINT`, default `http://127.0.0.1:4318`).
///
/// # Errors
/// When the exporter cannot be built.
pub fn init() -> anyhow::Result<Guard> {
    use opentelemetry::trace::TracerProvider as _;
    use tracing_subscriber::prelude::*;

    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,hyper=warn,tower=warn"));
    let fmt = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_ansi(false);
    let export = spans_on(std::env::var("SAGE_OBSERVABILITY_MODE").ok().as_deref());
    let base = std::env::var("SAGE_OTEL_EXPORTER_OTLP_ENDPOINT")
        .unwrap_or_else(|_| "http://127.0.0.1:4318".to_owned());
    let provider = tracer_provider(export, &base)?;
    let otel = provider
        .as_ref()
        .map(|p| tracing_opentelemetry::layer().with_tracer(p.tracer("commons")));
    tracing_subscriber::registry()
        .with(filter)
        .with(fmt)
        .with(otel)
        .try_init()?;
    Ok(Guard { provider })
}

#[cfg(test)]
mod telemetry_tests;
