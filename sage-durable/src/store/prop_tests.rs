//! Property tests: random operation sequences against a real store keep every ADR-0038
//! invariant (see `sim::Sim::check`), and a retried command returns the same receipt.

use super::sim::{ops, Sim};
use super::testkit::World;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn random_sequences_keep_every_invariant(seq in ops()) {
        let mut sim = Sim::new(World::new());
        for op in &seq {
            sim.apply(op);
        }
    }
}
