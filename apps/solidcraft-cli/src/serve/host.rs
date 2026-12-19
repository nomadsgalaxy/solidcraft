//! Presence and reservations with the PDM off: who has a file open, and who holds it so nobody
//! else saves over it. They don't need Teams, so a server someone runs for a few friends has them
//! too (docs/writing-a-plugin.md, "Presence and reservations without the PDM"). With the PDM on,
//! Teams keeps both, with its permissions and versions.

use std::collections::BTreeMap;
use std::sync::Mutex;

use serde_json::{Value, json};

use super::http::HttpError;

/// How long a heartbeat counts: someone who stopped sending them has closed the file.
const STALE_S: u64 = 90;
const MAX_FILES: usize = 100_000;
const MAX_PEOPLE: usize = 256;

// shortcut: kept in memory, so a restart lets go of every reservation; keep them in a file when a
// host-mode server gets a state folder of its own.
#[derive(Default)]
pub struct Host {
    /// Path → person → (opened since, last heard from), seconds since 1970.
    open: Mutex<BTreeMap<String, BTreeMap<String, (u64, u64)>>>,
    /// Path → (holder, since).
    held: Mutex<BTreeMap<String, (String, u64)>>,
}

fn broken() -> HttpError {
    HttpError::new(500, "the server's presence list is broken; restart it")
}

impl Host {
    /// `POST /presence {path, open}`: `who` opened `rel` (or is still in it), or closed it.
    /// Answers who else has it open, like the PDM's answer.
    pub fn mark(&self, rel: &str, who: &str, open: bool, t: u64, name: &dyn Fn(&str) -> Option<String>) -> Result<Value, HttpError> {
        let mut all = self.open.lock().map_err(|_| broken())?;
        all.retain(|_, people| {
            people.retain(|_, (_, seen)| t.saturating_sub(*seen) <= STALE_S);
            !people.is_empty()
        });
        if open {
            if !all.contains_key(rel) && all.len() >= MAX_FILES {
                return Err(HttpError::new(507, "this server keeps track of no more open files"));
            }
            let people = all.entry(rel.to_string()).or_default();
            if !people.contains_key(who) && people.len() >= MAX_PEOPLE {
                return Err(HttpError::new(507, "too many people have this file open"));
            }
            let since = people.get(who).map_or(t, |(since, _)| *since);
            people.insert(who.to_string(), (since, t));
        } else if let Some(people) = all.get_mut(rel) {
            people.remove(who);
            if people.is_empty() {
                all.remove(rel);
            }
        }
        let mut others: Vec<(String, u64)> = all
            .get(rel)
            .into_iter()
            .flatten()
            .filter(|(u, _)| u.as_str() != who)
            .map(|(u, (since, _))| (u.clone(), *since))
            .collect();
        others.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        let people: Vec<Value> = others.into_iter().map(|(u, since)| json!({"id": u, "name": name(&u), "since": since})).collect();
        Ok(json!({"path": rel, "opened_by": people, "opened_by_hidden": 0}))
    }

    /// Who holds `rel`, as `reserved_by` (`null`: nobody).
    pub fn holder(&self, rel: &str, who: &str, name: &dyn Fn(&str) -> Option<String>) -> Value {
        let Ok(held) = self.held.lock() else { return Value::Null };
        held.get(rel).map_or(Value::Null, |(by, since)| json!({"id": by, "name": name(by), "since": since, "mine": by == who}))
    }

    /// Refuses to change `rel` while someone other than `who` holds it: 423 `reserved`.
    pub fn check(&self, rel: &str, who: &str, name: &dyn Fn(&str) -> Option<String>) -> Result<(), HttpError> {
        let rel = rel.trim_matches('/');
        let held = self.held.lock().map_err(|_| broken())?;
        match held.get(rel) {
            Some((by, since)) if by != who => {
                let shown = name(by).unwrap_or_else(|| by.clone());
                Err(HttpError::new(423, format!("{rel}: reserved by {shown} since {since}; ask them to release it, or save a copy"))
                    .with_code("reserved")
                    .with_details(json!({"path": rel, "held_by": {"id": by, "name": name(by)}, "since": since})))
            }
            _ => Ok(()),
        }
    }

    /// `POST /reservations/{path}`: `who` reserves `rel` (again, when it's theirs).
    pub fn reserve(&self, rel: &str, who: &str, t: u64, name: &dyn Fn(&str) -> Option<String>) -> Result<(), HttpError> {
        self.check(rel, who, name)?;
        let mut held = self.held.lock().map_err(|_| broken())?;
        if !held.contains_key(rel) && held.len() >= MAX_FILES {
            return Err(HttpError::new(507, "this server holds no more reservations"));
        }
        let since = held.get(rel).map_or(t, |(_, since)| *since);
        held.insert(rel.to_string(), (who.to_string(), since));
        Ok(())
    }

    /// `DELETE /reservations/{path}[?mine=true]`: its holder lets go; `admin` (the server's own
    /// token, or an admin) breaks someone else's unless `only_mine`. Nothing reserved: no change.
    pub fn release(&self, rel: &str, who: &str, admin: bool, only_mine: bool) -> Result<(), HttpError> {
        let mut held = self.held.lock().map_err(|_| broken())?;
        match held.get(rel) {
            Some((by, _)) if by == who => {}
            Some(_) if only_mine => return Ok(()),
            Some(_) if !admin => return Err(HttpError::new(403, format!("{rel}: only its holder or the server's admin may release this reservation"))),
            Some(_) => {}
            None => return Ok(()),
        }
        held.remove(rel);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_name(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn a_reservation_keeps_others_out_until_its_holder_lets_go() {
        let h = Host::default();
        h.reserve("a.solidcraft", "ann", 10, &no_name).unwrap();
        assert_eq!(h.check("a.solidcraft", "bob", &no_name).unwrap_err().status, 423);
        assert!(h.check("a.solidcraft", "ann", &no_name).is_ok());
        assert_eq!(h.reserve("a.solidcraft", "bob", 11, &no_name).unwrap_err().status, 423);
        assert_eq!(h.release("a.solidcraft", "bob", false, false).unwrap_err().status, 403);
        h.release("a.solidcraft", "bob", false, true).unwrap();
        assert_eq!(h.holder("a.solidcraft", "bob", &no_name)["id"], "ann");
        h.release("a.solidcraft", "bob", true, false).unwrap();
        assert!(h.holder("a.solidcraft", "bob", &no_name).is_null());
    }

    #[test]
    fn presence_shows_the_others_and_forgets_the_quiet_ones() {
        let h = Host::default();
        h.mark("a.solidcraft", "ann", true, 100, &no_name).unwrap();
        let v = h.mark("a.solidcraft", "bob", true, 150, &no_name).unwrap();
        assert_eq!(v["opened_by"][0]["id"], "ann");
        let v = h.mark("a.solidcraft", "bob", true, 100 + STALE_S + 1, &no_name).unwrap();
        assert_eq!(v["opened_by"].as_array().map(Vec::len), Some(0), "ann stopped sending heartbeats");
        h.mark("a.solidcraft", "bob", false, 300, &no_name).unwrap();
        assert!(h.open.lock().unwrap().is_empty());
    }
}
