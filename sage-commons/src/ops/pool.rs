//! The name pool operations: what is free, and adding a person.

use super::ctx::{Ctx, Effect};
use super::inputs::{PoolAddIn, PoolFreeIn};
use super::list::{page, Query};
use crate::identity::pool::{PoolEntry, PoolRefusal};
use crate::ids::{Handle, Kind};
use crate::refusal::Refusal;
use crate::store::{agents, pool};
use serde_json::{json, Value};

fn not_allowed(ctx: &Ctx<'_>, what: &str, fix: &str) -> Refusal {
    Refusal::NotAllowed {
        handle: ctx.handle(),
        what: what.into(),
        fix: fix.into(),
    }
}

fn chief_or_owner(ctx: &Ctx<'_>, what: &str) -> Result<(), Refusal> {
    if matches!(ctx.who.kind, Kind::Chief | Kind::Owner) {
        Ok(())
    } else {
        Err(not_allowed(ctx, what, "ask @sage"))
    }
}

pub fn pool_free(ctx: &mut Ctx<'_>, i: &PoolFreeIn) -> Result<Value, Refusal> {
    chief_or_owner(ctx, "list the free names")?;
    let unavailable = agents::unavailable_handles(ctx.tx)?;
    let free = ctx.pool.free(&unavailable);
    let rows: Vec<(String, Value)> = free
        .iter()
        .map(|e| (e.handle.to_string(), json!({"handle": e.handle, "name": e.name, "region": e.region, "era": e.era, "field": e.field, "note": e.note})))
        .collect();
    let q = Query {
        limit: i.limit,
        fields: &i.fields,
        after: i.after.as_ref().map(ToString::to_string),
    };
    let mut out = page(&q, "shown", &rows)?;
    out["free"] = json!(free.len());
    Ok(out)
}

pub fn pool_add(ctx: &mut Ctx<'_>, i: &PoolAddIn) -> Result<Value, Refusal> {
    chief_or_owner(ctx, "add to the name pool")?;
    let handle = Handle::new(&i.handle).map_err(|_| {
        Refusal::Pool(PoolRefusal {
            code: "bad_handle",
            cause: format!("`{}` is not 3 to 10 lowercase letters", i.handle),
            fix: "use a short lowercase form of the person's name, for example kovalevsk".into(),
        })
    })?;
    let entry = PoolEntry {
        handle,
        name: i.name.clone(),
        wikipedia: i.wikipedia.clone(),
        region: i.region,
        era: i.era,
        field: i.field,
        woman: i.woman,
        note: i.note.clone(),
    };
    ctx.pool.check_add(&entry).map_err(Refusal::Pool)?;
    pool::insert(ctx.tx, &entry, &ctx.who.id, ctx.now)?;
    let handle = entry.handle.clone();
    ctx.effects.push(Effect::PoolPush(Box::new(entry)));
    Ok(json!({"added": handle}))
}
