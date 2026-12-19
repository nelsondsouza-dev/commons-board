//! The channel lifecycle (ADR-0045): `Open` and, terminal, `Archived`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ChannelState {
    Open,
    Archived { at: sage_durable::ids::Millis },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelEvent {
    Archive { at: sage_durable::ids::Millis },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelError {
    pub state: &'static str,
}

impl ChannelState {
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Archived { .. } => "archived",
        }
    }
}

/// The one channel transition function. `Archived` has no edge out.
///
/// # Errors
/// [`ChannelError`] for any event in a state with no edge for it.
pub fn next(state: &ChannelState, event: &ChannelEvent) -> Result<ChannelState, ChannelError> {
    match (state, event) {
        (ChannelState::Open, ChannelEvent::Archive { at }) => {
            Ok(ChannelState::Archived { at: *at })
        }
        (ChannelState::Archived { .. }, ChannelEvent::Archive { .. }) => Err(ChannelError {
            state: state.name(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sage_durable::ids::Millis;

    #[test]
    fn open_archives_once_and_archived_has_no_edge() {
        let at = Millis(5);
        let archived = next(&ChannelState::Open, &ChannelEvent::Archive { at }).expect("archive");
        assert_eq!(archived, ChannelState::Archived { at });
        assert_eq!(
            next(&archived, &ChannelEvent::Archive { at }),
            Err(ChannelError { state: "archived" })
        );
        assert_eq!(ChannelState::Open.name(), "open");
    }
}
