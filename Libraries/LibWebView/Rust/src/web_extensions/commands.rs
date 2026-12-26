/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::manifest::Command;
use super::profile_files::{self, MissingDirectory};

pub const PLATFORM: &str = if cfg!(target_os = "macos") {
    "mac"
} else if cfg!(target_os = "windows") {
    "windows"
} else {
    "linux"
};

#[derive(Clone, Debug, Default)]
struct Shortcut {
    text: String,
    key: String,
}

fn shortcut(text: &str, manifest: bool) -> Option<Shortcut> {
    let mut parts = text.split('+').map(str::trim);
    let key = parts.next_back()?;
    // Media keys are shortcuts on their own and never take modifiers.
    if matches!(
        key,
        "MediaNextTrack" | "MediaPrevTrack" | "MediaPlayPause" | "MediaStop"
    ) {
        return parts.next().is_none().then(|| Shortcut {
            text: key.to_owned(),
            key: key.to_owned(),
        });
    }
    let function = matches!(key.as_bytes(), [b'F', b'1'..=b'9'] | [b'F', b'1', b'0'..=b'2'])
        || (!manifest && matches!(key.as_bytes(), [b'F', b'1', b'3'..=b'9']));
    if !(function
        || matches!(key.as_bytes(), [b'A'..=b'Z' | b'0'..=b'9'])
        || matches!(
            key,
            "Comma"
                | "Period"
                | "Home"
                | "End"
                | "PageUp"
                | "PageDown"
                | "Space"
                | "Insert"
                | "Delete"
                | "Up"
                | "Down"
                | "Left"
                | "Right"
        ))
    {
        return None;
    }

    let mut modifiers = Vec::new();
    for part in parts {
        let modifier = match part {
            "Ctrl" | "Command" => "Ctrl",
            "MacCtrl" => "MacCtrl",
            "Alt" | "Shift" => part,
            _ => return None,
        };
        if modifiers.len() == 2 || modifiers.contains(&modifier) {
            return None;
        }
        modifiers.push(modifier);
    }
    if !function && modifiers.iter().all(|m| *m == "Shift") {
        return None;
    }
    if !cfg!(target_os = "macos")
        && let Some(control) = modifiers.iter_mut().find(|m| **m == "MacCtrl")
    {
        *control = "Ctrl";
    }
    modifiers.sort_unstable();
    modifiers.dedup();
    modifiers.push(key);
    Some(Shortcut {
        text: text.split('+').map(str::trim).collect::<Vec<_>>().join("+"),
        key: modifiers.join("+"),
    })
}

#[derive(Debug)]
struct Entry {
    name: String,
    description: String,
    default_description: String,
    default: Shortcut,
    assigned: Shortcut,
}

#[derive(Debug, Default)]
struct Loaded {
    entries: Vec<Entry>,
    path: Option<PathBuf>,
    overrides: Map<String, Value>,
}

fn read(path: &Path) -> Result<Map<String, Value>, String> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| error.to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(error) => Err(error.to_string()),
    }
}

impl Loaded {
    fn save(&mut self, name: &str, patch: Option<Map<String, Value>>) -> Result<(), String> {
        let _lock = self
            .path
            .as_ref()
            .map(|path| profile_files::lock(&path.with_extension("json.lock"), MissingDirectory::Create))
            .transpose()?;
        let mut changes = match &self.path {
            Some(path) => read(path)?,
            None => self.overrides.clone(),
        };
        if let Some(fields) = patch {
            let entry = changes.entry(name).or_insert_with(|| json!({}));
            entry.as_object_mut().ok_or("Invalid command settings")?.extend(fields);
        } else {
            changes.shift_remove(name);
        }
        if let Some(path) = &self.path {
            let bytes = serde_json::to_vec(&changes).map_err(|error| error.to_string())?;
            profile_files::replace(path, &bytes, MissingDirectory::Create).map_err(|error| error.to_string())?;
        }
        self.overrides = changes;
        Ok(())
    }
}

#[derive(Debug, Default)]
pub struct Commands {
    loaded: HashMap<String, Loaded>,
    session_overrides: HashMap<String, Map<String, Value>>,
    reserved: HashSet<String>,
    bindings: HashMap<String, Vec<(String, String)>>,
}

impl Commands {
    pub fn reserve(&mut self, keys: &[&str]) {
        self.reserved
            .extend(keys.iter().filter_map(|key| shortcut(key, false).map(|s| s.key)));
    }

    pub fn load(&mut self, id: &str, commands: &[Command], path: Option<PathBuf>, platform: &str) {
        if commands.is_empty() {
            return;
        }
        let overrides = match &path {
            Some(path) => read(path).unwrap_or_default(),
            None => self.session_overrides.remove(id).unwrap_or_default(),
        };
        let mut entries: Vec<_> = commands
            .iter()
            .map(|command| {
                let suggested = command.suggested_key.as_ref().and_then(|value| {
                    value
                        .as_str()
                        .or_else(|| value.get(platform).and_then(Value::as_str).filter(|s| !s.is_empty()))
                        .or_else(|| value.get("default").and_then(Value::as_str))
                });
                let default = suggested.and_then(|s| shortcut(s, true)).unwrap_or_default();
                let description = command.description.clone().unwrap_or_default();
                Entry {
                    name: command.name.clone(),
                    description: description.clone(),
                    default_description: description,
                    default,
                    assigned: Shortcut::default(),
                }
            })
            .collect();
        let mut order: Vec<_> = entries.iter_mut().collect();
        order.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        for entry in order {
            let saved = overrides.get(&entry.name);
            if let Some(description) = saved.and_then(|value| value["description"].as_str()) {
                entry.description = description.to_owned();
            }
            entry.assigned = match saved.and_then(|value| value["shortcut"].as_str()) {
                Some(text) => shortcut(text, false).unwrap_or_default(),
                None => self.available_default(&entry.default),
            };
            self.bind(id, &entry.name, &entry.assigned);
        }
        self.loaded.insert(
            id.to_owned(),
            Loaded {
                entries,
                path,
                overrides,
            },
        );
    }

    fn available_default(&self, default: &Shortcut) -> Shortcut {
        if self.reserved.contains(&default.key) || self.bindings.contains_key(&default.key) {
            Shortcut::default()
        } else {
            default.clone()
        }
    }

    fn bind(&mut self, id: &str, name: &str, assigned: &Shortcut) {
        if !assigned.key.is_empty() {
            self.bindings
                .entry(assigned.key.clone())
                .or_default()
                .push((id.to_owned(), name.to_owned()));
        }
    }

    fn unbind(&mut self, id: &str, name: &str, key: &str) {
        if let Some(bindings) = self.bindings.get_mut(key) {
            bindings.retain(|(owner, command)| owner != id || command != name);
            if bindings.is_empty() {
                self.bindings.remove(key);
            }
        }
    }

    pub fn forget(&mut self, id: &str) {
        self.session_overrides.remove(id);
    }

    pub fn unload(&mut self, id: &str) {
        if let Some(extension) = self.loaded.remove(id) {
            if extension.path.is_none() && !extension.overrides.is_empty() {
                self.session_overrides.insert(id.to_owned(), extension.overrides);
            }
            for entry in extension.entries {
                self.unbind(id, &entry.name, &entry.assigned.key);
            }
        }
    }

    pub fn shortcuts(&self) -> impl Iterator<Item = (&str, &str)> {
        self.bindings
            .keys()
            .filter_map(|key| self.target(key).map(|(id, _)| (key.as_str(), id)))
    }

    pub fn target(&self, key: &str) -> Option<(&str, &str)> {
        if self.reserved.contains(key) {
            return None;
        }
        let (id, name) = self.bindings.get(key)?.first()?;
        Some((id, name))
    }

    pub fn request(
        &mut self,
        id: &str,
        function: &str,
        arguments: &[Value],
        from_settings: bool,
    ) -> Result<(Value, Option<Value>), String> {
        match (function, arguments) {
            ("getAll", []) => return Ok((self.all(id), None)),
            ("reset", [Value::String(name)]) => self.reset(id, name)?,
            ("update", [Value::Object(details)]) => {
                let field = |key: &str| {
                    details
                        .get(key)
                        .map(|value| value.as_str().ok_or_else(|| format!("Expected a string for {key}")))
                        .transpose()
                };
                let name = field("name")?.ok_or("Missing command name")?;
                let text = field("shortcut")?;
                // commands.update() lets extensions share a binding, with only the first one active.
                // Don't let the user save a shortcut that won't run their command.
                if from_settings && let Some(text) = text.filter(|text| !text.is_empty()) {
                    let shortcut = shortcut(text, false).ok_or("Enter a valid shortcut, such as Alt+Shift+D.")?;
                    if self.reserved.contains(&shortcut.key) {
                        return Err("Ladybird uses this shortcut.".to_owned());
                    }
                    if self.target(&shortcut.key).is_some_and(|target| target != (id, name)) {
                        return Err("Another command uses this shortcut.".to_owned());
                    }
                }
                let change = self.update(id, name, field("description")?, text)?;
                return Ok((Value::Null, change));
            }
            _ => return Err("Invalid command arguments".to_owned()),
        }
        Ok((Value::Null, None))
    }

    pub fn all(&self, id: &str) -> Value {
        Value::Array(
            self.loaded
                .get(id)
                .into_iter()
                .flat_map(|extension| &extension.entries)
                .map(|entry| json!({"name":entry.name,"description":entry.description,"shortcut":entry.assigned.text}))
                .collect(),
        )
    }

    fn lookup(&mut self, id: &str, name: &str) -> Result<(&mut Loaded, usize), String> {
        self.loaded
            .get_mut(id)
            .and_then(|extension| {
                let index = extension.entries.iter().position(|entry| entry.name == name)?;
                Some((extension, index))
            })
            .ok_or_else(|| format!("Unknown command \"{name}\""))
    }

    pub fn update(
        &mut self,
        id: &str,
        name: &str,
        description: Option<&str>,
        text: Option<&str>,
    ) -> Result<Option<Value>, String> {
        let (extension, index) = self.lookup(id, name)?;
        let entry = &extension.entries[index];
        let mut patch = Map::new();
        let description = description.filter(|s| !s.is_empty() && *s != entry.description);
        if let Some(description) = description {
            patch.insert("description".into(), json!(description));
        }
        let assigned = match text {
            None => entry.assigned.clone(),
            Some("") => Shortcut::default(),
            Some(text) => shortcut(text, false).ok_or("Invalid command shortcut")?,
        };
        let old = &entry.assigned;
        if text.is_some() {
            patch.insert("shortcut".into(), json!(assigned.text));
        }
        let change = (assigned.text != old.text)
            .then(|| json!({"name":name,"oldShortcut":old.text,"newShortcut":assigned.text}));
        if patch.is_empty() {
            return Ok(None);
        }
        extension.save(name, Some(patch))?;
        let entry = &mut extension.entries[index];
        if let Some(description) = description {
            entry.description = description.to_owned();
        }
        let previous = std::mem::replace(&mut entry.assigned, assigned.clone());
        if previous.key != assigned.key {
            self.unbind(id, name, &previous.key);
            self.bind(id, name, &assigned);
        }
        Ok(change)
    }

    pub fn reset(&mut self, id: &str, name: &str) -> Result<(), String> {
        let (extension, index) = self.lookup(id, name)?;
        extension.save(name, None)?;
        let entry = &mut extension.entries[index];
        entry.description.clone_from(&entry.default_description);
        let default = entry.default.clone();
        let old = std::mem::take(&mut entry.assigned);
        self.unbind(id, name, &old.key);
        let assigned = self.available_default(&default);
        self.bind(id, name, &assigned);
        self.loaded.get_mut(id).unwrap().entries[index].assigned = assigned;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::manifest::{Manifest, parse_json};
    use super::super::resource_path::tests::TemporaryDirectory;
    use super::*;

    fn declarations(commands: Value) -> Vec<Command> {
        let manifest = json!({"manifest_version":2,"name":"Test","version":"1","commands":commands});
        Manifest::from_json(&parse_json(&manifest.to_string()).unwrap())
            .unwrap()
            .commands
    }

    #[test]
    fn shortcut_grammar() {
        for text in [
            "Ctrl+Alt+7",
            "Shift+F1",
            "F12",
            "Command + PageUp",
            "MacCtrl+Comma",
            "Alt+Shift+D",
            "Ctrl+Left",
        ] {
            assert!(shortcut(text, true).is_some(), "{text}");
        }
        for text in [
            "A",
            "Shift+D",
            "Ctrl+D+X",
            "Alt+Alt+A",
            "Ctrl+Command+A",
            "Ctrl+Shift+Alt+X",
            "alt+A",
            "Alt+a",
            "F01",
            "F13",
            "F20",
            "Ctrl+Tab",
            "Shift+MediaStop",
        ] {
            assert!(shortcut(text, true).is_none(), "{text}");
        }
        assert!(shortcut("Alt+F19", false).is_some());
        assert!(shortcut("Alt+F20", false).is_none());
        assert_eq!(
            shortcut("Command + Shift + D", true).unwrap().key,
            shortcut("Shift+Ctrl+D", true).unwrap().key
        );
    }

    #[test]
    fn update_shortcut_grammar() {
        let mut table = Commands::default();
        table.load("id", &declarations(json!({"test":{}})), None, PLATFORM);
        let both_controls = if cfg!(target_os = "macos") {
            "Ctrl+MacCtrl+D"
        } else {
            "Ctrl+D"
        };
        for (input, reported, key) in [
            ("MacCtrl+Ctrl+D", "MacCtrl+Ctrl+D", both_controls),
            ("Ctrl+MacCtrl+D", "Ctrl+MacCtrl+D", both_controls),
            ("Command+D", "Command+D", "Ctrl+D"),
            (" Ctrl+Shift +D ", "Ctrl+Shift+D", "Ctrl+Shift+D"),
            ("F13", "F13", "F13"),
            ("F19", "F19", "F19"),
            ("Shift+F13", "Shift+F13", "Shift+F13"),
        ] {
            table.update("id", "test", None, Some(input)).unwrap();
            assert_eq!(table.all("id")[0]["shortcut"], reported, "{input}");
            assert_eq!(table.target(key), Some(("id", "test")), "{input}");
        }
        for input in ["F20", "Ctrl+MediaStop"] {
            assert!(table.update("id", "test", None, Some(input)).is_err(), "{input}");
        }
        table.update("id", "test", None, Some("MediaStop")).unwrap();
        assert_eq!(table.all("id")[0]["shortcut"], "MediaStop");
        assert!(table.target("Shift+F13").is_none());
    }

    #[test]
    fn platform_and_unsupported_defaults() {
        let commands = declarations(json!({
            "one":{"suggested_key":{"mac":"MacCtrl+Y","windows":"Ctrl+W","default":"Alt+Y"}},
            "two":{"suggested_key":"Alt + Shift + D"},
            "three":{"suggested_key":"Alt+T","global":true},
            "four":{"suggested_key":"MediaNextTrack"},
            "five":{"suggested_key":"Shift+Y"}
        }));
        let mut table = Commands::default();
        table.load("id", &commands, None, "mac");
        let all = table.all("id");
        assert_eq!(all[0]["shortcut"], "MacCtrl+Y");
        assert_eq!(all[1]["shortcut"], "Alt+Shift+D");
        assert_eq!(all[2]["shortcut"], "Alt+T");
        assert_eq!(all[3]["shortcut"], "MediaNextTrack");
        assert_eq!(all[4]["shortcut"], "");
        table.unload("id");
        table.load("id", &commands, None, "linux");
        assert_eq!(table.all("id")[0]["shortcut"], "Alt+Y");
        table.unload("id");
        table.load("id", &commands, None, "windows");
        assert_eq!(table.all("id")[0]["shortcut"], "Ctrl+W");
    }

    #[test]
    fn defaults_yield_to_the_browser_and_earlier_assignments() {
        let mut table = Commands::default();
        table.reserve(&["Ctrl+T"]);
        let commands = declarations(
            json!({"z":{"suggested_key":"Shift+Alt+D"},"a":{"suggested_key":"Alt+Shift+D"},"b":{"suggested_key":"Ctrl+T"}}),
        );
        table.load("one", &commands, None, "linux");
        table.load("two", &commands, None, "linux");
        let all = table.all("one");
        assert_eq!(all[0]["name"], "z");
        assert_eq!(all[0]["shortcut"], "");
        assert_eq!(all[1]["shortcut"], "Alt+Shift+D");
        assert_eq!(all[2]["shortcut"], "");
        assert_eq!(table.all("two")[1]["shortcut"], "");
        table.update("two", "a", None, Some("Shift+Alt+D")).unwrap();
        table.update("one", "b", None, Some("Ctrl+T")).unwrap();
        assert_eq!(table.all("one")[2]["shortcut"], "Ctrl+T");
        assert!(table.target("Ctrl+T").is_none());
        assert_eq!(table.target("Alt+Shift+D"), Some(("one", "a")));
        table.update("one", "a", Some("renamed"), None).unwrap();
        assert_eq!(table.target("Alt+Shift+D"), Some(("one", "a")));
        table.update("one", "a", None, Some("")).unwrap();
        assert_eq!(table.target("Alt+Shift+D"), Some(("two", "a")));
        table.reset("one", "a").unwrap();
        assert_eq!(table.all("one")[1]["shortcut"], "");
        table.unload("two");
        table.reset("one", "a").unwrap();
        assert_eq!(table.all("one")[1]["shortcut"], "Alt+Shift+D");
    }

    #[test]
    fn shortcut_settings_do_not_assign_inactive_bindings() {
        let mut table = Commands::default();
        table.reserve(&["Ctrl+T"]);
        let commands = declarations(json!({"first": {"suggested_key":"Alt+Shift+D"}, "second": {}}));
        table.load("one", &commands, None, "linux");
        table.load("two", &commands, None, "linux");
        let assign = |table: &mut Commands, id: &str, name: &str, shortcut: &str| {
            table.request(id, "update", &[json!({"name":name, "shortcut":shortcut})], true)
        };
        assert!(assign(&mut table, "one", "first", "Ctrl+T").is_err());
        assert!(assign(&mut table, "one", "second", "Shift+Alt+D").is_err());
        assert!(assign(&mut table, "two", "first", "Alt+Shift+D").is_err());
        assert_eq!(table.target("Alt+Shift+D"), Some(("one", "first")));
        let (_, change) = assign(&mut table, "one", "first", "").unwrap();
        assert_eq!(
            change,
            Some(json!({"name":"first", "oldShortcut":"Alt+Shift+D", "newShortcut":""}))
        );
        assign(&mut table, "two", "first", "Shift+Alt+D").unwrap();
        assert_eq!(table.target("Alt+Shift+D"), Some(("two", "first")));
    }

    #[test]
    fn explicit_choice_is_kept_when_it_changes_nothing() {
        let profile = TemporaryDirectory::new("commands-unchanged");
        let path = profile.path.join("commands.json");
        let commands = declarations(json!({"toggle":{"suggested_key":"Alt+D"}}));
        let mut table = Commands::default();
        table.load("other", &commands, None, "linux");
        table.load("id", &commands, Some(path.clone()), "linux");
        assert_eq!(table.all("id")[0]["shortcut"], "");
        assert!(table.update("id", "toggle", None, Some("")).unwrap().is_none());
        let mut restarted = Commands::default();
        restarted.load("id", &commands, Some(path), "linux");
        assert_eq!(restarted.all("id")[0]["shortcut"], "");
    }

    #[test]
    fn overrides_survive_restart_and_reset_restores_the_manifest() {
        let profile = TemporaryDirectory::new("commands");
        let path = profile.path.join("commands.json");
        let commands = declarations(json!({"toggle":{"description":"Toggle","suggested_key":"Alt+D"}}));
        let load = || {
            let mut table = Commands::default();
            table.load("id", &commands, Some(path.clone()), "linux");
            table
        };
        let mut table = load();
        let change = table.update("id", "toggle", Some("Changed"), Some("")).unwrap();
        assert_eq!(
            change,
            Some(json!({"name":"toggle","oldShortcut":"Alt+D","newShortcut":""}))
        );
        assert!(table.update("id", "toggle", None, Some("")).unwrap().is_none());
        assert!(table.update("id", "toggle", Some("Invalid"), Some("Shift+Y")).is_err());
        let mut restarted = load();
        assert_eq!(
            restarted.all("id"),
            json!([{"name":"toggle","description":"Changed","shortcut":""}])
        );
        restarted.reset("id", "toggle").unwrap();
        assert_eq!(
            load().all("id"),
            json!([{"name":"toggle","description":"Toggle","shortcut":"Alt+D"}])
        );
    }
}
