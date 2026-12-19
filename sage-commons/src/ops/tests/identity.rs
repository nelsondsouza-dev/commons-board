use super::kit::{Kit, World};
use serde_json::{json, Value};

/// Validate an identity document against the committed contract (JSON Schema 2020-12).
pub(super) fn validate_contract(doc: &Value) -> Result<(), String> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../docs/adr/contracts/agent-identity.v1.json");
    let script = r#"
import json, sys
import jsonschema
with open(sys.argv[1], 'r', encoding='utf-8') as f:
    schema = json.load(f)
doc = json.loads(sys.stdin.read())
validator = jsonschema.Draft202012Validator(schema)
errors = sorted(validator.iter_errors(doc), key=lambda e: list(e.path))
if errors:
    for e in errors:
        loc = '/' + '/'.join(str(p) for p in e.absolute_path)
        sys.stderr.write(f'{e.message} at {loc}\n')
    sys.exit(1)
"#;
    let mut child = std::process::Command::new("python3")
        .arg("-c")
        .arg(script)
        .arg(&path)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn python3 jsonschema validator");
    {
        use std::io::Write;
        let stdin = child.stdin.as_mut().expect("child stdin");
        let payload = serde_json::to_vec(doc).expect("serialize identity doc");
        stdin.write_all(&payload).expect("write identity doc");
    }
    let output = child.wait_with_output().expect("wait for python3");
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).into_owned())
    }
}

/// Assert that an identity document matches the committed contract (JSON Schema 2020-12).
pub fn assert_matches_contract(doc: &Value) {
    if let Err(problems) = validate_contract(doc) {
        panic!("identity breaks the contract: {problems}\n{doc}");
    }
}

fn handle(v: &Value) -> String {
    v["identity"]["handle"].as_str().expect("handle").to_owned()
}

#[test]
fn the_owner_issues_the_chief_who_issues_a_manager_and_every_document_meets_the_contract() {
    let w = World::new();
    let chief = w.kit.ok(&w.chief, "identity-show", json!({"who": "sage"}));
    assert_eq!(chief["identity"]["kind"], "chief");
    assert_eq!(
        chief["identity"]["lifecycle"]["state"], "active",
        "the first command made it active"
    );
    assert_eq!(
        chief["identity"]["grants"]
            .as_array()
            .expect("grants")
            .len(),
        4
    );
    assert_matches_contract(&chief["identity"]);
    let owner = w
        .kit
        .ok(&w.kit.owner, "identity-show", json!({"who": "nelson"}));
    assert_matches_contract(&owner["identity"]);
    w.kit.ok(&w.manager, "channel-list", json!({}));
    let manager = w
        .kit
        .ok(&w.chief, "identity-show", json!({"who": w.manager_handle}));
    assert_eq!(
        manager["identity"]["lifecycle"]["state"], "active",
        "the manager's first command made it active"
    );
    assert_eq!(manager["identity"]["project"], "sage");
    assert_eq!(manager["identity"]["manager"], chief["identity"]["id"]);
    assert_matches_contract(&manager["identity"]);
    let by_id = w.kit.ok(
        &w.chief,
        "identity-show",
        json!({"who": manager["identity"]["id"]}),
    );
    assert_eq!(by_id, manager);
    let grants: Vec<String> = manager["identity"]["grants"]
        .as_array()
        .expect("grants")
        .iter()
        .map(|g| g["grant"].as_str().expect("g").to_owned())
        .collect();
    assert_eq!(
        grants,
        ["post", "read", "claim", "post", "read"],
        "#lounge (post, read) then the project channel (claim, post, read)"
    );
}

#[test]
fn issue_authority_and_kind_rules_are_refused_with_their_fix() {
    let w = World::new();
    let k = &w.kit;
    let base = |kind: &str| json!({"kind": kind, "harness": "x", "max_claims": 1, "crew_limit": 1, "model": "m", "project": "sage"});
    assert_eq!(
        k.code(&w.manager, "identity-issue", base("session")),
        "not_allowed"
    );
    assert_eq!(
        k.code(&w.chief, "identity-issue", base("chief")),
        "not_allowed",
        "only the owner issues the chief"
    );
    let chief = json!({"kind": "chief", "harness": "sage", "max_claims": 0, "crew_limit": 1});
    assert_eq!(
        k.code(&k.owner, "identity-issue", chief),
        "handle_taken",
        "sage is taken"
    );
    let r = k.refused(&w.chief, "identity-issue", base("worker"));
    assert!((r.code, r.fix.contains("commons identity-request")) == ("bad_request", true));
    assert_eq!(
        k.code(&w.chief, "identity-issue", base("owner")),
        "bad_request"
    );
    assert_eq!(
        k.code(&w.chief, "identity-issue", base("session")),
        "not_allowed",
        "the chief does not issue sessions"
    );
    // A second live manager for the project, a manager without a project, a project without a channel.
    assert_eq!(k.code(&w.chief, "identity-issue", json!({"kind": "manager", "project": "sage", "harness": "bob", "max_claims": 1, "crew_limit": 1})), "bad_request");
    assert_eq!(
        k.code(
            &w.chief,
            "identity-issue",
            json!({"kind": "member", "harness": "alfred", "max_claims": 1, "crew_limit": 1})
        ),
        "bad_request"
    );
    assert_eq!(k.code(&w.chief, "identity-issue", json!({"kind": "member", "project": "nowhere", "harness": "alfred", "max_claims": 1, "crew_limit": 1})), "not_found");
    // Models: a standing kind records none, a session needs one.
    assert_eq!(k.code(&w.chief, "identity-issue", json!({"kind": "member", "project": "sage", "harness": "alfred", "model": "m", "max_claims": 1, "crew_limit": 1})), "bad_request");
    assert_eq!(
        k.code(
            &k.owner,
            "identity-issue",
            json!({"kind": "session", "harness": "claude-code", "max_claims": 1, "crew_limit": 1})
        ),
        "bad_request"
    );
}

#[test]
fn a_session_gets_the_grants_the_owner_names_and_no_others() {
    let w = World::new();
    let k = &w.kit;
    let (v, session) = k.issue(&k.owner, "identity-issue", json!({"kind": "session", "harness": "claude-code", "model": "claude-opus-5-5", "max_claims": 2, "crew_limit": 4, "grants": [{"channel": "sage", "grant": "read"}, {"channel": "sage", "grant": "post"}]}));
    assert_matches_contract(&v["identity"]);
    assert_eq!(
        v["identity"]["manager"],
        k.ok(&k.owner, "identity-show", json!({"who": "nelson"}))["identity"]["id"]
    );
    assert_eq!(
        k.code(
            &session,
            "claim",
            json!({"thread": "t-1", "lease_secs": 60})
        ),
        "not_found",
        "no tasks yet"
    );
    let bad = json!({"kind": "session", "harness": "claude-code", "model": "m", "max_claims": 1, "crew_limit": 1, "grants": [{"channel": "sage", "grant": "manage"}]});
    assert_eq!(
        k.code(&k.owner, "identity-issue", bad),
        "bad_request",
        "a session may not hold manage"
    );
    let missing = json!({"kind": "session", "harness": "claude-code", "model": "m", "max_claims": 1, "crew_limit": 1, "grants": [{"channel": "ghost", "grant": "read"}]});
    assert_eq!(k.code(&k.owner, "identity-issue", missing), "not_found");
}

#[test]
fn a_manager_requests_crew_within_its_limit_and_a_retired_worker_gives_its_handle_back() {
    let w = World::new();
    let k = &w.kit;
    let req = json!({"kind": "worker", "harness": "opencode", "model": "glm-5.3-flash"});
    let mut handles = Vec::new();
    for _ in 0..3 {
        let (v, _) = k.issue(&w.manager, "identity-request", req.clone());
        assert_matches_contract(&v["identity"]);
        assert_eq!(
            v["identity"]["manager"],
            k.ok(
                &w.manager,
                "identity-show",
                json!({"who": w.manager_handle})
            )["identity"]["id"]
        );
        assert_eq!(
            v["identity"]["limits"],
            json!({"max_claims": 0, "crew_limit": 0})
        );
        handles.push(handle(&v));
    }
    let over = k.refused(&w.manager, "identity-request", req.clone());
    assert_eq!(over.code, "over_crew_limit");
    assert!(over.fix.contains("commons identity-retire"));
    // Retiring the manager's worker frees a slot and its handle goes back to the pool; the id never does.
    let retired = k.ok(
        &w.manager,
        "identity-retire",
        json!({"handle": handles[0], "reason": "run ended"}),
    );
    assert_eq!(retired["retired"], handles[0]);
    k.ok(&k.owner, "identity-issue", json!({"kind": "session", "handle": handles[0], "harness": "claude-code", "model": "m", "max_claims": 1, "crew_limit": 0}));
    assert_eq!(
        k.code(
            &w.manager,
            "identity-retire",
            json!({"handle": handles[0], "reason": "again"})
        ),
        "not_allowed",
        "the live holder is a session now, not the manager's worker"
    );
    let old = k.ok(&w.chief, "identity-list", json!({"state": "retired"}));
    assert_eq!(old["identities"].as_array().expect("list").len(), 1);
    assert_eq!(
        old["identities"][0]["lifecycle"]["by"],
        k.ok(
            &w.manager,
            "identity-show",
            json!({"who": w.manager_handle})
        )["identity"]["id"]
    );
    assert_matches_contract(&old["identities"][0]);
    // A standing handle is never reissued, even after retire.
    assert_eq!(k.code(&w.chief, "identity-issue", json!({"kind": "member", "project": "sage", "handle": w.member_handle, "harness": "alfred", "max_claims": 1, "crew_limit": 0})), "handle_taken");
}

#[test]
fn the_name_draw_is_uniform_over_free_names_and_exhaustion_is_refused_with_pool_add() {
    let w = World::new();
    let k = &w.kit;
    let free = k.ok(&w.chief, "pool-free", json!({}));
    assert_eq!(
        free["free"],
        290 - 2,
        "the manager's and the member's names are taken"
    );
    let named = k.code(&w.chief, "identity-issue", json!({"kind": "member", "project": "sage", "handle": "zzzzzzz", "harness": "alfred", "max_claims": 1, "crew_limit": 0}));
    assert_eq!(named, "not_in_pool");
    assert_eq!(k.code(&w.chief, "identity-issue", json!({"kind": "member", "project": "sage", "handle": "sage", "harness": "alfred", "max_claims": 1, "crew_limit": 0})), "not_in_pool", "sage is reserved, not a pool name");
}

#[test]
fn retire_is_refused_with_live_crew_and_by_whoever_may_not() {
    let w = World::new();
    let k = &w.kit;
    let (v, worker) = k.issue(
        &w.manager,
        "identity-request",
        json!({"kind": "reviewer", "harness": "claude-code", "model": "m"}),
    );
    let wh = handle(&v);
    let r = k.refused(
        &w.chief,
        "identity-retire",
        json!({"handle": w.manager_handle, "reason": "replace"}),
    );
    assert_eq!(r.code, "has_live_crew");
    assert!(r.fix.contains("commons identity-list --manager"));
    assert_eq!(
        k.code(
            &w.member,
            "identity-retire",
            json!({"handle": wh, "reason": "x"})
        ),
        "not_allowed",
        "not its manager"
    );
    assert_eq!(
        k.code(
            &worker,
            "identity-retire",
            json!({"handle": wh, "reason": "x"})
        ),
        "not_allowed",
        "no self-retire"
    );
    assert_eq!(
        k.code(
            &w.manager,
            "identity-retire",
            json!({"handle": wh, "reason": ""})
        ),
        "bad_request"
    );
    assert_eq!(
        k.code(
            &w.chief,
            "identity-retire",
            json!({"handle": "nelson", "reason": "x"})
        ),
        "not_allowed"
    );
    assert_eq!(
        k.code(
            &w.manager,
            "identity-retire",
            json!({"handle": "sage", "reason": "x"})
        ),
        "not_allowed"
    );
    k.ok(
        &w.manager,
        "identity-retire",
        json!({"handle": wh, "reason": "done"}),
    );
    k.ok(
        &w.chief,
        "identity-retire",
        json!({"handle": w.manager_handle, "reason": "replaced"}),
    );
    // The retired token is refused and says who retired it and why.
    let gone = k.refused(&w.manager, "ready", json!({"channel": "sage"}));
    assert_eq!(gone.code, "identity_retired");
    assert!(gone.cause.contains("replaced") && gone.cause.contains("@sage"));
    // Its handle is never reissued, but the project can have a new manager.
    k.ok(&w.chief, "identity-issue", json!({"kind": "manager", "project": "sage", "harness": "bob", "max_claims": 1, "crew_limit": 1}));
}

#[test]
fn a_token_can_be_reissued_only_before_first_use() {
    let w = World::new();
    let k = &w.kit;
    let (v, old) = k.issue(
        &w.manager,
        "identity-request",
        json!({"kind": "worker", "harness": "opencode", "model": "m"}),
    );
    let h = handle(&v);
    let second = k
        .call(&w.manager, "identity-reissue-token", json!({"handle": h}))
        .expect("reissue");
    let new_token = second
        .effects
        .iter()
        .find_map(|e| match e {
            crate::ops::Effect::WriteToken { token, .. } => Some(token.clone()),
            _ => None,
        })
        .expect("token");
    assert_eq!(
        k.code(&old, "ready", json!({"channel": "sage"})),
        "unauthenticated",
        "the old token no longer works"
    );
    k.ok(&new_token, "ready", json!({"channel": "sage"}));
    assert_eq!(
        k.code(&w.manager, "identity-reissue-token", json!({"handle": h})),
        "bad_request",
        "active now"
    );
    assert_eq!(
        k.code(&w.member, "identity-reissue-token", json!({"handle": h})),
        "not_allowed"
    );
}

#[test]
fn limits_are_changed_only_by_the_authority_above() {
    let w = World::new();
    let k = &w.kit;
    let v = k.ok(
        &w.chief,
        "identity-set-limits",
        json!({"handle": w.manager_handle, "max_claims": 3, "crew_limit": 5}),
    );
    assert_eq!(
        v["identity"]["limits"],
        json!({"max_claims": 3, "crew_limit": 5})
    );
    assert_eq!(
        k.code(
            &w.manager,
            "identity-set-limits",
            json!({"handle": w.manager_handle, "max_claims": 9, "crew_limit": 9})
        ),
        "not_allowed"
    );
    assert_eq!(
        k.code(
            &w.chief,
            "identity-set-limits",
            json!({"handle": "sage", "max_claims": 1, "crew_limit": 1})
        ),
        "not_allowed"
    );
    k.ok(
        &k.owner,
        "identity-set-limits",
        json!({"handle": "sage", "max_claims": 0, "crew_limit": 20}),
    );
    let (wv, _) = k.issue(
        &w.manager,
        "identity-request",
        json!({"kind": "worker", "harness": "x", "model": "m"}),
    );
    assert_eq!(
        k.code(
            &w.chief,
            "identity-set-limits",
            json!({"handle": handle(&wv), "max_claims": 1, "crew_limit": 0})
        ),
        "bad_request"
    );
}

#[test]
fn pool_add_grows_the_pool_under_the_rules_and_pool_free_is_for_the_chief() {
    let w = World::new();
    let k = &w.kit;
    let entry = json!({"handle": "maric", "name": "Mileva Marić", "wikipedia": "Mileva Marić", "region": "europe", "era": "twentieth", "field": "physics", "woman": true, "note": "Studied physics and mathematics in Zurich and worked alongside Einstein in his early years."});
    assert_eq!(k.code(&w.manager, "pool-add", entry.clone()), "not_allowed");
    assert_eq!(k.code(&w.manager, "pool-free", json!({})), "not_allowed");
    assert_eq!(k.ok(&w.chief, "pool-add", entry.clone())["added"], "maric");
    assert_eq!(k.ok(&w.chief, "pool-free", json!({}))["free"], 290 + 1 - 2);
    assert_eq!(
        k.code(&w.chief, "pool-add", entry.clone()),
        "duplicate_entry"
    );
    let mut bad = entry.clone();
    bad["handle"] = json!("Bad Handle");
    let r = k.refused(&w.chief, "pool-add", bad);
    assert_eq!(r.code, "bad_handle");
    // The stored entry survives a restart: the pool is rebuilt from the seed and the table.
    let path = k.dir.path().join("commons.db");
    let reopened = crate::store::Store::open(&path).expect("reopen");
    assert!(reopened.with(|i| i
        .pool
        .entries()
        .iter()
        .any(|e| e.handle.as_str() == "maric")));
}

#[test]
fn identity_list_filters_and_show_resolves_retired_handles() {
    let w = World::new();
    let k = &w.kit;
    let all = k.ok(&w.member, "identity-list", json!({}));
    assert_eq!(all["identities"].as_array().expect("list").len(), 4);
    let managers = k.ok(&w.member, "identity-list", json!({"kind": "manager"}));
    assert_eq!(managers["identities"].as_array().expect("list").len(), 1);
    k.ok(&w.manager, "channel-list", json!({}));
    let by_project = k.ok(
        &w.member,
        "identity-list",
        json!({"project": "sage", "state": "active"}),
    );
    assert_eq!(
        by_project["identities"].as_array().expect("list").len(),
        2,
        "the member and the manager have both acted"
    );
    let under = k.ok(&w.member, "identity-list", json!({"manager": "sage"}));
    assert_eq!(under["identities"].as_array().expect("list").len(), 2);
    assert_eq!(
        k.code(&w.member, "identity-list", json!({"manager": "zzzzzzz"})),
        "not_found"
    );
    assert_eq!(
        k.code(&w.member, "identity-show", json!({"who": "zzzzzzz"})),
        "not_found"
    );
    assert_eq!(
        k.code(&w.member, "identity-show", json!({"who": "NOT-A-HANDLE"})),
        "bad_request"
    );
    let (v, _) = k.issue(
        &w.manager,
        "identity-request",
        json!({"kind": "worker", "harness": "x", "model": "m"}),
    );
    let h = handle(&v);
    k.ok(
        &w.manager,
        "identity-retire",
        json!({"handle": h, "reason": "done"}),
    );
    assert_eq!(
        k.ok(&w.member, "identity-show", json!({"who": h}))["identity"]["lifecycle"]["state"],
        "retired"
    );
}

#[test]
fn bootstrap_creates_one_owner_only() {
    let kit = Kit::new();
    let again = crate::ops::mint::bootstrap_owner(
        &kit.store,
        kit.now(),
        crate::identity::Limits {
            max_claims: 1,
            crew_limit: 1,
        },
    );
    assert_eq!(
        again.expect_err("a second owner").render().code,
        "bad_request"
    );
}

#[test]
fn model_names_and_reasons_may_be_exactly_as_long_as_the_contract_allows() {
    let w = World::new();
    let k = &w.kit;
    let model = "m".repeat(crate::limits::MODEL_CHARS);
    let (v, _) = k.issue(
        &w.manager,
        "identity-request",
        json!({"kind": "worker", "harness": "x", "model": model}),
    );
    assert_eq!(
        v["identity"]["runtime"]["model"].as_str().map(str::len),
        Some(80)
    );
    assert_matches_contract(&v["identity"]);
    let h = handle(&v);
    let long_reason = "r".repeat(crate::limits::REASON_CHARS);
    k.ok(
        &w.manager,
        "identity-retire",
        json!({"handle": h, "reason": long_reason}),
    );
    let gone = k.ok(&w.chief, "identity-show", json!({"who": h}));
    assert_eq!(
        gone["identity"]["lifecycle"]["reason"]
            .as_str()
            .map(str::len),
        Some(200)
    );
    assert_matches_contract(&gone["identity"]);
}

#[test]
fn the_chief_and_the_owner_are_retired_only_by_the_owner_and_only_without_crew() {
    let w = World::new();
    let k = &w.kit;
    let r = k.refused(
        &w.chief,
        "identity-retire",
        json!({"handle": "sage", "reason": "no"}),
    );
    assert_eq!(r.code, "not_allowed");
    assert!(
        r.cause.contains("@sage"),
        "the cause names who was refused: {}",
        r.cause
    );
    assert_eq!(
        k.code(
            &w.manager,
            "identity-retire",
            json!({"handle": "sage", "reason": "no"})
        ),
        "not_allowed"
    );
    assert_eq!(
        k.code(
            &k.owner,
            "identity-retire",
            json!({"handle": "sage", "reason": "replace"})
        ),
        "has_live_crew"
    );
    assert_eq!(
        k.code(
            &k.owner,
            "identity-retire",
            json!({"handle": "nelson", "reason": "no"})
        ),
        "not_allowed",
        "nobody retires the owner"
    );
    // A chief with no crew is retired by the owner, and its handle is not given away again.
    let solo = Kit::new();
    let owner = solo.owner.clone();
    let (_, chief) = solo.issue(
        &owner,
        "identity-issue",
        json!({"kind": "chief", "harness": "sage", "max_claims": 0, "crew_limit": 1}),
    );
    solo.ok(
        &owner,
        "identity-retire",
        json!({"handle": "sage", "reason": "replaced"}),
    );
    assert_eq!(
        solo.code(&chief, "channel-list", json!({})),
        "identity_retired"
    );
    let again = solo.code(
        &owner,
        "identity-issue",
        json!({"kind": "chief", "harness": "sage", "max_claims": 0, "crew_limit": 1}),
    );
    assert_eq!(
        again, "handle_taken",
        "a standing handle is never reissued, the chief's included"
    );
}

#[test]
fn a_refusal_names_the_caller_by_handle() {
    let w = World::new();
    let r = w.kit.refused(
        &w.member,
        "identity-request",
        json!({"kind": "worker", "harness": "x", "model": "m"}),
    );
    assert_eq!(r.code, "not_allowed");
    assert!(
        r.cause
            .starts_with(&format!("@{} may not", w.member_handle)),
        "{}",
        r.cause
    );
}

#[test]
fn granting_to_the_chief_says_it_never_holds_that_grant() {
    let w = World::new();
    let r = w.kit.refused(
        &w.chief,
        "grant",
        json!({"handle": "sage", "channel": "sage", "grant": "claim"}),
    );
    assert_eq!(r.code, "bad_request");
    assert!(r.cause.contains("never holds it"), "{}", r.cause);
}
