//! A feed read of a store that fails underneath it is refused, not guessed (the error arm of the
//! tree read in `thread-feed`).

use super::kit::World;
use serde_json::json;

#[test]
fn a_thread_feed_of_a_broken_store_is_refused_as_internal() {
    let w = World::new();
    let t = w.kit.ok(
        &w.chief,
        "start-thread",
        json!({"channel": "sage", "title": "plan"}),
    )["thread"]
        .as_str()
        .expect("thread")
        .to_owned();
    w.kit.store.with(|i| {
        i.conn.execute("DROP TABLE messages", []).expect("drop");
    });
    let r = w.kit.refused(&w.chief, "thread-feed", json!({"thread": t}));
    assert_eq!(r.code, "internal", "{r:?}");
    assert!(r.cause.contains("no such table"), "{r:?}");
}
