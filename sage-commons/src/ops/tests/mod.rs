//! Real-flow tests of the operation table: a real SQLite store in a scratch dir, every command
//! through [`run`], the clock and the entropy injected. No mocks of our own code.

mod access;
mod auth;
mod bot;
mod card;
mod common_rooms;
mod conversations;
mod edges;
mod feed;
mod feed_edges;
mod identity;
mod inbox;
mod kit;

mod lists;
#[cfg(feature = "memory")]
mod memory;
#[cfg(feature = "memory")]
mod memory_edges;
#[cfg(feature = "memory")]
mod memory_hydrate;
#[cfg(feature = "memory")]
mod memory_io;
mod memory_pluggable;
#[cfg(feature = "memory")]
mod memory_security;
mod proptests;
mod reaction_notify;
mod reactions;
mod request_edges;
mod request_faults;
mod requests;
mod search_and_live;
mod seen;
mod store_faults;
mod talk;
mod talk_tail_tests;
mod tasks;
mod wake;
mod wake_edges;
mod wake_fail;

pub(crate) use kit::World;
