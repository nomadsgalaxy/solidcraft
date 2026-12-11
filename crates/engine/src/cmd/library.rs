//! Library intents are validated headlessly; host adapters perform the asynchronous work.
use super::CommandSpec;
use crate::params::bad;
use crate::schema::library::{Empty, Folder, Item, Location, Review, Server, Source};
use crate::schema::{TypedContract, output_schema_for};
use crate::{Result, Session};
use serde_json::{Value, json};
const SOURCE: TypedContract<Source> = TypedContract::new();
const LOCATION: TypedContract<Location> = TypedContract::new();
const ITEM: TypedContract<Item> = TypedContract::new();
const SERVER: TypedContract<Server> = TypedContract::new();
const REVIEW: TypedContract<Review> = TypedContract::new();
const FOLDER: TypedContract<Folder> = TypedContract::new();
const EMPTY: TypedContract<Empty> = TypedContract::new();

pub(super) const COMMANDS: &[CommandSpec] = &[
    CommandSpec::new("library.create_folder", "New Library Folder", crate::checked!("library.create_folder", create_folder))
        .contract(&FOLDER).output(output_schema_for::<Folder>).icon("folder").noundo().read_only().doc_only()
        .params("name: one folder name → create-folder intent in the active library location; no dialog"),
    CommandSpec::new("teams.accounts", "Team Accounts", crate::checked!("teams.accounts", refresh))
        .contract(&EMPTY).output(output_schema_for::<Empty>).icon("settings").noundo().read_only().doc_only()
        .params("{} → account-settings intent; ui.start opens the window; explicit execution opens no dialog"),
    CommandSpec::new("teams.sign_out", "Sign Out Team Account", crate::checked!("teams.sign_out", account_source))
        .contract(&SOURCE).output(output_schema_for::<Source>).icon("settings").noundo().read_only().doc_only()
        .params("source: source id → sign-out intent; no dialog"),
    CommandSpec::new("teams.devices", "Manage Team Devices", crate::checked!("teams.devices", account_source))
        .contract(&SOURCE).output(output_schema_for::<Source>).icon("settings").noundo().read_only().doc_only()
        .params("source: source id → device-management URL intent; no dialog"),
    CommandSpec::new("teams.review", "Review Team File", crate::checked!("teams.review", review))
        .contract(&REVIEW).output(output_schema_for::<Review>).icon("text").noundo().read_only().doc_only()
        .params("action: list|add|reply|resolve|reopen|delete; markup?: thread id; text?: 1 to 4000 characters; at?: finite point → validated intent; host enforces the bound account and permissions"),
    CommandSpec::new("library.source", "Choose Library Source", crate::checked!("library.source", source))
        .contract(&SOURCE)
        .output(output_schema_for::<Source>)
        .icon("folder")
        .noundo()
        .read_only()
        .doc_only()
        .params("source: source id|null → validated source intent; no dialog"),
    CommandSpec::new("library.navigate", "Browse Library Location", crate::checked!("library.navigate", navigate))
        .contract(&LOCATION)
        .output(output_schema_for::<Location>)
        .icon("folder")
        .noundo()
        .read_only()
        .doc_only()
        .params("location: opaque location id → validated navigation intent; no dialog"),
    CommandSpec::new("library.refresh", "Refresh Parts Library", crate::checked!("library.refresh", refresh))
        .contract(&EMPTY)
        .output(output_schema_for::<Empty>)
        .icon("update")
        .noundo()
        .read_only()
        .doc_only()
        .params("{} → refresh intent; no dialog"),
    CommandSpec::new("library.open", "Open Library File", crate::checked!("library.open", open))
        .contract(&ITEM)
        .output(output_schema_for::<Item>)
        .icon("open")
        .noundo()
        .read_only()
        .doc_only()
        .params("item: item id → open intent; host rechecks permissions; no dialog"),
    CommandSpec::new("teams.connect", "Connect Team Server", crate::checked!("teams.connect", connect))
        .contract(&SERVER)
        .output(output_schema_for::<Server>)
        .icon("settings")
        .noundo()
        .read_only()
        .doc_only()
        .params("server: HTTPS origin → authentication intent; no dialog"),
    CommandSpec::new("teams.cancel", "Cancel Team Sign-in", crate::checked!("teams.cancel", cancel))
        .contract(&EMPTY)
        .output(output_schema_for::<Empty>)
        .icon("close")
        .noundo()
        .read_only()
        .doc_only()
        .params("{} → cancel authentication intent; no dialog"),
];
fn review(_: &mut Session, p: &Value) -> Result<Value> {
    let intent: Review = serde_json::from_value(p.clone()).map_err(|error| bad("teams.review", error.to_string()))?;
    if !matches!(intent.action.as_str(), "list" | "add" | "reply" | "resolve" | "reopen" | "delete")
        || (matches!(intent.action.as_str(), "reply" | "resolve" | "reopen" | "delete") && intent.markup.is_none())
        || (matches!(intent.action.as_str(), "add" | "reply")
            && intent.text.as_ref().is_none_or(|text| text.trim().is_empty() || text.chars().count() > 4000))
        || intent.at.is_some_and(|point| point.iter().any(|n| !n.is_finite() || n.abs() > 1e7))
    {
        return Err(bad("teams.review", "invalid review intent"));
    }
    Ok(p.clone())
}
fn create_folder(_: &mut Session, p: &Value) -> Result<Value> {
    let name = text(p, "library.create_folder", "name")?;
    let name = name.trim();
    if name.is_empty() || name.len() > 240 || name.starts_with('.') || name.chars().any(|c| matches!(c, '/' | '\\' | ':')) {
        return Err(bad("library.create_folder", "name must be a single folder name"));
    }
    Ok(json!({"name":name}))
}
fn text(p: &Value, command: &'static str, key: &str) -> Result<String> {
    p.get(key)
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty() && v.len() <= 4096 && !v.chars().any(char::is_control))
        .map(str::to_owned)
        .ok_or_else(|| bad(command, format!("{key} must be 1 to 4096 bytes without control characters")))
}
fn account_source(_: &mut Session, p: &Value) -> Result<Value> {
    Ok(json!({"source":text(p,"teams.sign_out","source")?}))
}
fn source(_: &mut Session, p: &Value) -> Result<Value> {
    if p.get("source") == Some(&Value::Null) {
        return Ok(json!({"source":null}));
    }
    Ok(json!({"source":text(p, "library.source", "source")?}))
}
fn navigate(_: &mut Session, p: &Value) -> Result<Value> {
    Ok(json!({"location":text(p,"library.navigate","location")?}))
}
fn refresh(_: &mut Session, _: &Value) -> Result<Value> {
    Ok(json!({}))
}
fn open(_: &mut Session, p: &Value) -> Result<Value> {
    Ok(json!({"item":text(p,"library.open","item")?}))
}
fn connect(_: &mut Session, p: &Value) -> Result<Value> {
    Ok(json!({"server":text(p,"teams.connect","server")?}))
}
fn cancel(_: &mut Session, _: &Value) -> Result<Value> {
    Ok(json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_library_targets_echo_without_geometry_changes() {
        let mut session = Session::default();
        let uid = session.uid;
        session.read_only = true;
        assert_eq!(session.execute("library.source", &json!({"source":"example"})).unwrap(), json!({"source":"example"}));
        assert_eq!(session.execute("library.navigate", &json!({"location":"shared"})).unwrap(), json!({"location":"shared"}));
        assert!(session.execute("library.open", &json!({"item":"x".repeat(4097)})).is_err());
        assert!(session.execute("teams.review", &json!({"action":"reply","markup":1,"text":"a".repeat(4000)})).is_ok());
        assert!(session.execute("teams.review", &json!({"action":"reply","markup":1,"text":"a".repeat(4001)})).is_err());
        assert!(session.execute("teams.review", &json!({"action":"reply","text":"missing thread"})).is_err());
        assert_eq!(session.execute("library.create_folder", &json!({"name":"Brackets"})).unwrap(), json!({"name":"Brackets"}));
        for name in ["..", "nested/folder", "nested\\folder", "", "hidden:folder"] {
            assert!(session.execute("library.create_folder", &json!({"name":name})).is_err());
        }
        assert_eq!(session.uid, uid);
    }
}
