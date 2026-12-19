use crate::identity::Limits;
use crate::ids::{CommandId, Millis};
use crate::ops::mint::bootstrap_owner;
use crate::ops::{run, Applied, Call, Op};
use crate::refusal::{Refusal, Rendered};
use crate::store::Store;
use serde_json::{json, Value};
use std::cell::Cell;

/// A scratch directory under the build's target directory, never `/tmp` (a RAM disk here).
pub fn scratch() -> tempfile::TempDir {
    let exe = std::env::current_exe().expect("test binary path");
    let target = exe
        .ancestors()
        .nth(3)
        .expect("test binaries live in <target>/<profile>/deps");
    let root = target.join("sage-commons-scratch");
    std::fs::create_dir_all(&root).expect("create scratch root");
    tempfile::tempdir_in(root).expect("create scratch dir")
}

pub const T0: i64 = 1_700_000_000_000;

pub struct Kit {
    pub store: Store,
    pub dir: tempfile::TempDir,
    now: Cell<i64>,
    seq: Cell<u64>,
    pub owner: String,
}

impl Kit {
    pub fn new() -> Self {
        let dir = scratch();
        let store = Store::open(&dir.path().join("commons.db")).expect("open store");
        let (_, owner) = bootstrap_owner(
            &store,
            Millis(T0),
            Limits {
                max_claims: 4,
                crew_limit: 8,
            },
        )
        .expect("bootstrap owner");
        Self {
            store,
            dir,
            now: Cell::new(T0),
            seq: Cell::new(0),
            owner,
        }
    }

    pub fn advance_secs(&self, secs: i64) {
        self.now.set(self.now.get() + secs * 1000);
    }

    pub fn now(&self) -> Millis {
        Millis(self.now.get())
    }

    pub fn op(name: &str, body: Value) -> Op {
        Op::from_parts(name, body).expect("a valid operation")
    }

    pub fn call(&self, token: &str, name: &str, body: Value) -> Result<Applied, Refusal> {
        let n = self.seq.get() + 1;
        self.seq.set(n);
        let id = CommandId::new(&format!("c-{n}")).expect("command id");
        let op = Op::from_parts(name, body)?;
        run(
            &self.store,
            &Call {
                token: Some(token),
                badge: None,
                command_id: Some(&id),
                now: self.now(),
                random: mix(n),
                op: &op,
            },
        )
    }

    /// The accepted value of a command, or a panic naming the refusal.
    pub fn ok(&self, token: &str, name: &str, body: Value) -> Value {
        match self.call(token, name, body) {
            Ok(applied) => applied.value,
            Err(r) => panic!("`{name}` was refused: {r}"),
        }
    }

    /// An accepted command that issues an identity: its value and its token.
    pub fn issue(&self, token: &str, name: &str, body: Value) -> (Value, String) {
        let applied = self
            .call(token, name, body)
            .unwrap_or_else(|r| panic!("`{name}` was refused: {r}"));
        let secret = applied
            .effects
            .iter()
            .find_map(|e| match e {
                crate::ops::Effect::WriteToken { token, .. } => Some(token.clone()),
                _ => None,
            })
            .expect("an issue returns a token");
        (applied.value, secret)
    }

    /// The refusal of a command, or a panic naming what was accepted instead.
    pub fn refused(&self, token: &str, name: &str, body: Value) -> Rendered {
        match self.call(token, name, body) {
            Err(r) => r.render(),
            Ok(a) => panic!("`{name}` was accepted: {}", a.value),
        }
    }

    pub fn code(&self, token: &str, name: &str, body: Value) -> &'static str {
        self.refused(token, name, body).code
    }
}

/// The world most tests start from: the owner, the chief `@sage`, a channel and a manager for
/// project `sage`, and a member of the same project, each with a token.
pub struct World {
    pub kit: Kit,
    pub chief: String,
    pub manager: String,
    pub manager_handle: String,
    pub member: String,
    pub member_handle: String,
}

impl World {
    pub fn new() -> Self {
        let kit = Kit::new();
        let owner = kit.owner.clone();
        let (_, chief) = kit.issue(
            &owner,
            "identity-issue",
            json!({"kind": "chief", "harness": "sage", "max_claims": 0, "crew_limit": 10}),
        );
        kit.ok(
            &chief,
            "channel-create",
            json!({"id": "sage", "title": "Sage", "project": "sage"}),
        );
        let (m, manager) = kit.issue(&chief, "identity-issue", json!({"kind": "manager", "project": "sage", "harness": "bob", "max_claims": 1, "crew_limit": 3}));
        let (a, member) = kit.issue(&chief, "identity-issue", json!({"kind": "member", "project": "sage", "harness": "alfred", "max_claims": 1, "crew_limit": 0}));
        let handle = |v: &Value| v["identity"]["handle"].as_str().expect("handle").to_owned();
        Self {
            chief,
            manager,
            manager_handle: handle(&m),
            member,
            member_handle: handle(&a),
            kit,
        }
    }

    /// A manager's claim-free task thread in channel `sage`, created by the chief.
    pub fn task(&self, title: &str, deps: &[&str]) -> String {
        let v = self.kit.ok(
            &self.chief,
            "create-task",
            json!({"channel": "sage", "title": title, "depends_on": deps}),
        );
        v["thread"].as_str().expect("thread").to_owned()
    }

    pub fn claim(&self, who: &str, thread: &str, secs: u64) -> Value {
        self.kit
            .ok(who, "claim", json!({"thread": thread, "lease_secs": secs}))
    }

    pub fn state(&self, thread: &str) -> String {
        let v = self
            .kit
            .ok(&self.chief, "timeline", json!({"thread": thread}));
        v["state"]["state"]
            .as_str()
            .unwrap_or("conversation")
            .to_owned()
    }
}

/// A well-spread number from a counter (splitmix64), so the name draw is deterministic but not
/// locked to the parity of the command sequence.
fn mix(n: u64) -> u64 {
    let mut z = n.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}
