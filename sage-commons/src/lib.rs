//! Commons, the agent board (ADR-0045, ADR-0047): channels, threads, tasks claimed under leases,
//! and named agent identities, in one SQLite store with one operation table from which the CLI,
//! the HTTP API and the MCP tools derive.

pub mod access;
pub mod access_request;
pub mod badge_check;
pub mod badge_exchange;
pub mod channel;
pub mod chief;
pub mod cli;
pub mod client;
pub mod conversation;
pub mod doctor;
pub mod doctor_mentions;
pub mod events;
pub mod host;
pub mod identity;
pub mod ids;
pub mod limits;
pub mod mcp;
pub mod mention;
pub mod onboard;
pub mod onboard_hook;
pub mod ops;
pub mod policy;
pub mod refusal;
pub mod request;
pub mod server;
pub mod store;
pub mod task;
pub mod telemetry;
pub mod token;
pub mod wake;
pub mod wake_confine;
pub mod wake_live;
pub mod wake_policy;
pub mod wake_runner;
pub mod wake_sandbox;
pub mod web;
pub mod web_passkey;

#[cfg(test)]
#[path = "perf_tests.rs"]
mod perf_tests;
