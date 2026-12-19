use super::*;
use serde_json::{json, Value};

type Edit = Box<dyn Fn(&mut Value)>;

fn seed() -> Value {
    serde_json::from_str(SEED).expect("seed is json")
}

fn pool_of(mut seed: Value, edit: impl FnOnce(&mut Value)) -> Result<NamePool, PoolRefusal> {
    edit(&mut seed);
    NamePool::from_json(&seed.to_string(), vec![])
}

fn code(result: Result<NamePool, PoolRefusal>) -> &'static str {
    result.expect_err("the pool must be refused").code
}

fn entry(handle: &str, region: &str, woman: bool) -> PoolEntry {
    serde_json::from_value(json!({
        "handle": handle, "name": format!("Person {handle}"), "wikipedia": format!("Wiki {handle}"),
        "region": region, "era": "twentieth", "field": "physics", "woman": woman,
        "note": "Measured something carefully."
    }))
    .expect("entry")
}

#[test]
fn the_committed_seed_passes_every_rule() {
    let pool = NamePool::load(vec![]).expect("the seed is a valid pool");
    assert_eq!(pool.entries().len(), 290);
    let noether = Handle::new("noether").expect("handle");
    assert_eq!(
        pool.get(&noether).map(|e| e.name.as_str()),
        Some("Emmy Noether")
    );
    assert!(pool.get(&Handle::new("zzzzzz").expect("handle")).is_none());
    assert!(pool.is_reserved("sage") && pool.is_reserved("nelson") && !pool.is_reserved("noether"));
}

#[test]
fn each_rule_catches_its_mutant_of_the_seed() {
    let cases: [(&str, &str, Edit); 9] = [
        (
            "reserved handle",
            "reserved_handle",
            Box::new(|s| s["entries"][0]["handle"] = json!("sage")),
        ),
        (
            "duplicate handle",
            "duplicate_entry",
            Box::new(|s| s["entries"][1]["handle"] = s["entries"][0]["handle"].clone()),
        ),
        (
            "duplicate name",
            "duplicate_entry",
            Box::new(|s| s["entries"][1]["name"] = s["entries"][0]["name"].clone()),
        ),
        (
            "duplicate wikipedia",
            "duplicate_entry",
            Box::new(|s| s["entries"][1]["wikipedia"] = s["entries"][0]["wikipedia"].clone()),
        ),
        (
            "name too long",
            "bad_entry",
            Box::new(|s| s["entries"][0]["name"] = json!("x".repeat(81))),
        ),
        (
            "note not a sentence",
            "bad_entry",
            Box::new(|s| s["entries"][0]["note"] = json!("no full stop")),
        ),
        (
            "note too long",
            "bad_entry",
            Box::new(|s| s["entries"][0]["note"] = json!(format!("{}.", "x".repeat(110)))),
        ),
        (
            "empty wikipedia",
            "bad_entry",
            Box::new(|s| s["entries"][0]["wikipedia"] = json!("")),
        ),
        (
            "too few entries",
            "pool_balance",
            Box::new(|s| s["entries"].as_array_mut().expect("entries").truncate(150)),
        ),
    ];
    for (name, expected, edit) in cases {
        assert_eq!(code(pool_of(seed(), edit)), expected, "{name}");
    }
}

#[test]
fn balance_mutants_name_the_limit_they_break() {
    // Every entry in one region breaks the share limit and leaves other regions empty.
    let all_europe = pool_of(seed(), |s| {
        for e in s["entries"].as_array_mut().expect("entries") {
            e["region"] = json!("europe");
        }
    });
    assert_eq!(code(all_europe), "pool_balance");
    // No women.
    let no_women = pool_of(seed(), |s| {
        for e in s["entries"].as_array_mut().expect("entries") {
            e["woman"] = json!(false);
        }
    });
    let refusal = no_women.expect_err("women");
    assert!(refusal.cause.contains("women") && refusal.fix == "add a woman");
    // Each era and field floor: move every entry out of one era, one field.
    for (key, value) in [("era", "ancient"), ("field", "chemistry")] {
        let other = if key == "era" { "twentieth" } else { "physics" };
        let result = pool_of(seed(), |s| {
            for e in s["entries"].as_array_mut().expect("entries") {
                if e[key] == value {
                    e[key] = json!(other);
                }
            }
        });
        let refusal = result.expect_err(key);
        assert_eq!(refusal.code, "pool_balance");
        assert!(refusal.cause.contains(value), "{}", refusal.cause);
    }
    // A region with no entry at all, its people spread over a region that stays within the share limit.
    let no_oceania = pool_of(seed(), |s| {
        for e in s["entries"].as_array_mut().expect("entries") {
            if e["region"] == "oceania" {
                e["region"] = json!("africa");
            }
        }
    });
    let refusal = no_oceania.expect_err("a region with no entry");
    assert_eq!(refusal.code, "pool_balance");
    assert!(refusal.cause.contains("oceania"), "{}", refusal.cause);
}

#[test]
fn malformed_seeds_are_refused_with_a_cause() {
    for bad in [
        "not json".to_owned(),
        r#"{"schema_version": 1, "reserved": [], "entries": [{"handle": "x"}]}"#.to_owned(),
        r#"{"schema_version": 2, "reserved": [], "entries": []}"#.to_owned(),
    ] {
        let refusal = NamePool::from_json(&bad, vec![]).expect_err("refused");
        assert_eq!(refusal.code, "bad_entry");
        assert!(!refusal.cause.is_empty() && !refusal.fix.is_empty());
    }
    let mut unknown_key = seed();
    unknown_key["entries"][0]["extra"] = json!(1);
    assert_eq!(code(pool_of(unknown_key, |_| {})), "bad_entry");
}

#[test]
fn pool_add_applies_the_same_rules_to_one_entry() {
    let pool = NamePool::load(vec![]).expect("pool");
    pool.check_add(&entry("kovalev", "africa", true))
        .expect("a balanced entry is accepted");
    let refused = |e: PoolEntry| pool.check_add(&e).expect_err("refused").code;
    assert_eq!(refused(entry("sage", "africa", true)), "reserved_handle");
    assert_eq!(refused(entry("noether", "africa", true)), "duplicate_entry");
    let mut same_name = entry("kovalev", "africa", true);
    same_name.name = "Emmy Noether".into();
    assert_eq!(refused(same_name), "duplicate_entry");
    let mut same_title = entry("kovalev", "africa", true);
    same_title.wikipedia = "Emmy Noether".into();
    assert_eq!(refused(same_title), "duplicate_entry");
    let mut bad_note = entry("kovalev", "africa", true);
    bad_note.note = "no stop".into();
    assert_eq!(refused(bad_note), "bad_entry");
}

#[test]
fn pool_add_refuses_what_would_unbalance_the_pool_and_says_how() {
    // europe is 82 of 290; adding europeans until it passes 30 percent must refuse.
    let mut pool = NamePool::load(vec![]).expect("pool");
    let mut added = 0;
    let refusal = loop {
        let mut candidate = entry("abc", "europe", true);
        candidate.handle = Handle::new(&format!("eur{}", letters(added))).expect("handle");
        candidate.name = format!("European {added}");
        candidate.wikipedia = format!("European wiki {added}");
        match pool.check_add(&candidate) {
            Ok(()) => {
                pool.push(candidate);
                added += 1;
            }
            Err(refusal) => break refusal,
        }
        assert!(added < 200, "the region limit never triggered");
    };
    assert_eq!(refusal.code, "pool_balance");
    assert!(refusal.cause.contains("europe") && refusal.cause.contains("percent"));
    assert_eq!(refusal.fix, "add a person from another region");
    // Women: a pool at its floor refuses a man.
    let mut women_pool = NamePool::load(vec![]).expect("pool");
    let mut men = 0;
    let refusal = loop {
        let mut candidate = entry("abc", "africa", false);
        candidate.handle = Handle::new(&format!("man{}", letters(men))).expect("handle");
        candidate.name = format!("Man {men}");
        candidate.wikipedia = format!("Man wiki {men}");
        candidate.region = Region::ALL[men % Region::ALL.len()];
        match women_pool.check_add(&candidate) {
            Ok(()) => {
                women_pool.push(candidate);
                men += 1;
            }
            Err(refusal) => break refusal,
        }
        assert!(men < 200, "the women limit never triggered");
    };
    assert_eq!(refusal.fix, "add a woman");
}

fn letters(mut n: usize) -> String {
    let mut out = String::new();
    loop {
        out.push((b'a' + u8::try_from(n % 26).expect("small")) as char);
        n /= 26;
        if n == 0 {
            return out;
        }
    }
}

#[test]
fn free_entries_exclude_the_unavailable_and_draw_is_uniform_and_total() {
    let pool = NamePool::load(vec![]).expect("pool");
    let none: HashSet<String> = HashSet::new();
    assert_eq!(pool.free(&none).len(), 290);
    let taken: HashSet<String> = ["noether".to_owned(), "curie".to_owned()].into();
    let free = pool.free(&taken);
    assert_eq!(free.len(), 288);
    assert!(free.iter().all(|e| !taken.contains(e.handle.as_str())));
    // The draw is the random number modulo the free count: total, and every entry reachable.
    let picks: HashSet<&str> = (0..288u64)
        .filter_map(|r| NamePool::draw(&free, r))
        .map(|e| e.handle.as_str())
        .collect();
    assert_eq!(picks.len(), 288);
    assert_eq!(
        NamePool::draw(&free, 288).map(|e| e.handle.as_str()),
        NamePool::draw(&free, 0).map(|e| e.handle.as_str())
    );
    assert!(NamePool::draw(&[], 7).is_none());
}

#[test]
fn closed_sets_round_trip_through_json_and_name_themselves() {
    for region in Region::ALL {
        let json = serde_json::to_string(region).expect("json");
        assert_eq!(json, format!("\"{}\"", region.as_str()));
        assert_eq!(serde_json::from_str::<Region>(&json).ok(), Some(*region));
    }
    assert_eq!(Era::ALL.len(), 5);
    assert_eq!(Field::ALL.len(), 11);
    assert!(serde_json::from_str::<Era>("\"modern\"").is_err());
}

/// A pool of exactly `n` entries that meets every rule: ten regions, five eras and eleven fields in
/// turn, a third of them women.
fn synthetic(n: usize) -> NamePool {
    let entries: Vec<PoolEntry> = (0..n)
        .map(|i| {
            serde_json::from_value(json!({
                "handle": format!("pp{}", letters(i)), "name": format!("Person {i}"), "wikipedia": format!("Wiki {i}"),
                "region": Region::ALL[i % Region::ALL.len()], "era": Era::ALL[i % Era::ALL.len()],
                "field": Field::ALL[i % Field::ALL.len()], "woman": i % 3 == 0, "note": "Did a thing."
            }))
            .expect("entry")
        })
        .collect();
    let json = json!({"schema_version": 1, "reserved": ["sage"], "entries": entries});
    NamePool::from_json(&json.to_string(), vec![]).unwrap_or_else(|r| panic!("{n} entries: {r:?}"))
}

#[test]
fn the_minimum_size_is_exact_and_names_and_notes_are_bounded_at_their_ceilings() {
    assert_eq!(
        synthetic(MIN_ENTRIES).entries().len(),
        200,
        "exactly the minimum passes every rule"
    );
    let mut entries: Vec<Value> = synthetic(MIN_ENTRIES)
        .entries()
        .iter()
        .map(|e| serde_json::to_value(e).expect("json"))
        .collect();
    entries.pop();
    let json = json!({"schema_version": 1, "reserved": ["sage"], "entries": entries});
    let refusal =
        NamePool::from_json(&json.to_string(), vec![]).expect_err("one under the minimum");
    assert!(
        refusal.cause.contains("199") && refusal.cause.contains("200"),
        "{}",
        refusal.cause
    );
    // Ceilings: the name and the note may be exactly as long as the contract allows, not longer.
    let pool = synthetic(MIN_ENTRIES);
    let mut e = entry("zzzzza", "africa", true);
    e.name = "n".repeat(NAME_MAX);
    e.note = format!("{}.", "o".repeat(NOTE_MAX - 1));
    pool.check_add(&e)
        .expect("the longest name and note are accepted");
    e.handle = Handle::new("zzzzzb").expect("handle");
    e.name = "n".repeat(NAME_MAX + 1);
    assert_eq!(pool.check_add(&e).expect_err("name over").code, "bad_entry");
    e.name = "n".repeat(NAME_MAX);
    e.note = format!("{}.", "o".repeat(NOTE_MAX));
    assert_eq!(pool.check_add(&e).expect_err("note over").code, "bad_entry");
    e.note = String::new();
    assert_eq!(
        pool.check_add(&e).expect_err("empty note").code,
        "bad_entry"
    );
    e.note = "Fine.".into();
    e.name = String::new();
    assert_eq!(
        pool.check_add(&e).expect_err("empty name").code,
        "bad_entry"
    );
}

/// A pool of 200 entries where `region_of` and `woman_of` choose the region and the sex of each,
/// eras and fields in turn.
fn shaped(
    region_of: impl Fn(usize) -> Region,
    woman_of: impl Fn(usize) -> bool,
) -> Result<NamePool, PoolRefusal> {
    let entries: Vec<PoolEntry> = (0..200)
        .map(|i| {
            serde_json::from_value(json!({
                "handle": format!("pp{}", letters(i)), "name": format!("Person {i}"), "wikipedia": format!("Wiki {i}"),
                "region": region_of(i), "era": Era::ALL[i % Era::ALL.len()],
                "field": Field::ALL[i % Field::ALL.len()], "woman": woman_of(i), "note": "Did a thing."
            }))
            .expect("entry")
        })
        .collect();
    NamePool::from_json(
        &json!({"schema_version": 1, "reserved": [], "entries": entries}).to_string(),
        vec![],
    )
}

#[test]
fn a_region_may_hold_exactly_thirty_percent_and_women_must_be_exactly_thirty_percent() {
    // Region: europe holds `big` of 200, the rest are spread over the other nine.
    let regions = |big: usize| {
        move |i: usize| {
            if i < big {
                Region::Europe
            } else {
                Region::ALL[1 + i % 9]
            }
        }
    };
    shaped(regions(60), |i| i % 3 == 0).expect("exactly 30 percent in one region is allowed");
    let refusal = shaped(regions(61), |i| i % 3 == 0).expect_err("over 30 percent");
    assert_eq!(refusal.code, "pool_balance");
    assert!(
        refusal.cause.contains("61 of 200") && refusal.cause.contains("europe"),
        "{}",
        refusal.cause
    );
    // Women: exactly 60 of 200 is allowed, 59 is not.
    let spread = |i: usize| Region::ALL[i % Region::ALL.len()];
    shaped(spread, |i| i < 60).expect("exactly 30 percent women is allowed");
    let refusal = shaped(spread, |i| i < 59).expect_err("under 30 percent women");
    assert!(
        refusal.cause.contains("59 women of 200") && refusal.fix == "add a woman",
        "{refusal:?}"
    );
}
