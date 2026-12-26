/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};

use super::super::profile_files::{self, MissingDirectory};
use super::super::registry::{Extension, ResourceAccess, url_path_of};
use super::{REGEX_LIMIT, Rule, Rules, array, ids};

pub(super) const STATIC_RULE_LIMIT: usize = 30000;
pub(super) const RULESET_LIMIT: usize = 100;
pub(super) const ENABLED_RULESET_LIMIT: usize = 20;
pub(super) const DISABLED_RULE_LIMIT: usize = 5000;

// Keep the insertion order of the IDs, including those of currently disabled rulesets.
pub(super) type DisabledRules = BTreeMap<String, Vec<i64>>;

struct Settings {
    enabled: HashSet<String>,
    disabled: DisabledRules,
}

#[derive(Clone)]
pub(super) struct StaticRuleset {
    pub(super) id: String,
    pub(super) rules: Arc<[Rule]>,
}

struct Resource<'a> {
    id: &'a str,
    path: &'a str,
    enabled: bool,
}

enum InvalidRuleset {
    Skip,
    Reject,
}

fn resources(extension: &Extension) -> Vec<Resource<'_>> {
    let Some(entries) = extension
        .manifest_json
        .get("declarative_net_request")
        .and_then(|dnr| dnr["rule_resources"].as_array())
    else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    entries
        .iter()
        .take(RULESET_LIMIT)
        .filter_map(|entry| {
            let id = entry["id"].as_str()?;
            let path = entry["path"].as_str()?;
            let enabled = entry["enabled"].as_bool()?;
            if id.is_empty() || id.starts_with('_') || !seen.insert(id) {
                return None;
            }
            Some(Resource { id, path, enabled })
        })
        .collect()
}

fn read_rules(extension: &Extension, path: &str) -> Option<Vec<Rule>> {
    let path = url_path_of(path)?;
    let resource = extension.read_resource(&path, ResourceAccess::All).ok()?;
    let bytes = resource
        .contents
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(&resource.contents);
    let entries: Vec<Value> = serde_json::from_slice(bytes).ok()?;
    // A package can contain rules for newer versions of the browser. Skip individual
    // invalid rules, including duplicate IDs, without losing the rest of the ruleset.
    let mut ids = HashSet::new();
    let mut rules = Vec::new();
    let mut regex_count = 0;
    for entry in entries {
        let Ok(rule) = Rule::parse(entry, false) else {
            continue;
        };
        if !ids.insert(rule.id) {
            continue;
        }
        regex_count += usize::from(rule.regex.is_some());
        if rules.len() == STATIC_RULE_LIMIT || regex_count > REGEX_LIMIT {
            return None;
        }
        rules.push(rule);
    }
    Some(rules)
}

// Both callers hold the settings lock. Forget the previous version's choices even if the new
// version never makes an edit, so going back to the old version also uses its manifest defaults.
fn read_settings(file: &Path, version: &str) -> Result<Option<Settings>, String> {
    let bytes = match std::fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let Ok(data) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(None);
    };
    if data["version"] != version {
        if data["version"].is_string() {
            std::fs::remove_file(file).map_err(|error| error.to_string())?;
        }
        return Ok(None);
    }
    let Some(enabled) = data["enabled"]
        .as_array()
        .and_then(|ids| ids.iter().map(|id| id.as_str().map(str::to_owned)).collect())
    else {
        return Ok(None);
    };
    let mut disabled = DisabledRules::new();
    if let Some(sets) = data["disabled"].as_object() {
        for (id, entries) in sets.iter().take(RULESET_LIMIT) {
            if let Some(entries) = entries
                .as_array()
                .filter(|entries| entries.len() <= DISABLED_RULE_LIMIT)
            {
                disabled.insert(id.clone(), entries.iter().filter_map(Value::as_i64).collect());
            }
        }
    }
    Ok(Some(Settings { enabled, disabled }))
}

impl Rules {
    fn settings_file(&self) -> Option<PathBuf> {
        self.file.as_ref().map(|file| file.with_file_name("static-rules.json"))
    }

    pub fn load_static(&mut self, extension: &Extension) {
        let load = |file: &Path| {
            if !file.try_exists().map_err(|error| error.to_string())? {
                return Ok(None);
            }
            let _lock = profile_files::lock(&file.with_extension("json.lock"), MissingDirectory::Fail)?;
            read_settings(file, &extension.manifest.version)
        };
        let saved = self.settings_file().and_then(|file| {
            load(&file).unwrap_or_else(|error| {
                eprintln!(
                    "Could not load static request rule settings from {}: {error}",
                    file.display()
                );
                None
            })
        });
        let resources = resources(extension);
        if resources.is_empty() {
            return;
        }
        let enabled = saved
            .map(|settings| {
                self.disabled_static = settings.disabled;
                settings.enabled
            })
            .unwrap_or_else(|| {
                resources
                    .iter()
                    .filter(|item| item.enabled)
                    .map(|item| item.id.to_owned())
                    .collect()
            });
        match self.prepare_rulesets(extension, &resources, &enabled, InvalidRuleset::Skip) {
            Ok(sets) => self.static_rulesets = sets,
            Err(error) => eprintln!("Ignoring static request rules for {}: {error}", extension.id),
        }
        self.sort_for_evaluation();
    }

    fn prepare_rulesets(
        &self,
        extension: &Extension,
        resources: &[Resource<'_>],
        enabled: &HashSet<String>,
        invalid: InvalidRuleset,
    ) -> Result<Vec<StaticRuleset>, String> {
        let mut sets = Vec::new();
        let mut count = 0;
        let mut regex_count = 0;
        // Walk the manifest in declaration order even when the update enabled the sets in another order.
        for resource in resources.iter().filter(|item| enabled.contains(item.id)) {
            let set = if let Some(set) = self.static_rulesets.iter().find(|set| set.id == resource.id) {
                set.clone()
            } else {
                let Some(rules) = read_rules(extension, resource.path) else {
                    // At startup, load as much of the package as we can. An explicit switch must
                    // leave the previous rules enabled if we can't load their replacement.
                    if matches!(invalid, InvalidRuleset::Reject) {
                        return Err(format!("Could not load ruleset {:?}", resource.id));
                    }
                    eprintln!(
                        "Ignoring invalid request ruleset {:?} for {}",
                        resource.id, extension.id
                    );
                    continue;
                };
                StaticRuleset {
                    id: resource.id.to_owned(),
                    rules: rules.into(),
                }
            };
            count += set.rules.len();
            regex_count += set.rules.iter().filter(|rule| rule.regex.is_some()).count();
            if sets.len() == ENABLED_RULESET_LIMIT || count > STATIC_RULE_LIMIT || regex_count > REGEX_LIMIT {
                return Err("Enabled rulesets exceed the static rule limits".into());
            }
            sets.push(set);
        }
        Ok(sets)
    }

    pub fn handle_static(
        &mut self,
        extension: &Extension,
        function: &str,
        arguments: &[Value],
    ) -> Result<Value, String> {
        let [options @ Value::Object(_)] = arguments else {
            return Err("Expected ruleset update options".into());
        };
        let resources = resources(extension);
        let file = self.settings_file();
        let ruleset = if function == "updateEnabledRulesets" {
            None
        } else {
            let id = options["rulesetId"].as_str().ok_or("Expected a ruleset ID")?;
            if !resources.iter().any(|resource| resource.id == id) {
                return Err(format!("Invalid ruleset id: {id:?}"));
            }
            if function == "getDisabledRuleIds" {
                return Ok(json!(
                    self.disabled_static.get(id).map(Vec::as_slice).unwrap_or_default()
                ));
            }
            Some(id)
        };
        let _lock = file
            .as_ref()
            .map(|file| profile_files::lock(&file.with_extension("json.lock"), MissingDirectory::Create))
            .transpose()?;
        let version = &extension.manifest.version;
        let mut settings = file
            .as_deref()
            .map(|file| read_settings(file, version))
            .transpose()?
            .flatten()
            .unwrap_or_else(|| Settings {
                enabled: self.static_rulesets.iter().map(|set| set.id.clone()).collect(),
                disabled: self.disabled_static.clone(),
            });
        if let Some(id) = ruleset {
            settings.update_rules(id, options)?;
        } else {
            settings.update_sets(&resources, options)?;
        }
        let sets = self.prepare_rulesets(extension, &resources, &settings.enabled, InvalidRuleset::Reject)?;
        // Do not publish a partial update if validation, compilation or saving fails.
        if let Some(file) = &file {
            let enabled: Vec<_> = sets.iter().map(|set| &set.id).collect();
            let data = json!({ "version": version, "enabled": enabled, "disabled": settings.disabled });
            profile_files::replace(file, data.to_string().as_bytes(), MissingDirectory::Fail)
                .map_err(|error| error.to_string())?;
        }
        self.static_rulesets = sets;
        self.disabled_static = settings.disabled;
        self.sort_for_evaluation();
        Ok(Value::Null)
    }
}

impl Settings {
    fn update_sets(&mut self, resources: &[Resource<'_>], options: &Value) -> Result<(), String> {
        for (field, enable) in [("disableRulesetIds", false), ("enableRulesetIds", true)] {
            for value in array(options, field)? {
                let id = value.as_str().ok_or("Expected a ruleset ID")?;
                if !resources.iter().any(|resource| resource.id == id) {
                    return Err(format!("Invalid ruleset id: {id:?}"));
                }
                if enable {
                    self.enabled.insert(id.to_owned());
                } else {
                    self.enabled.remove(id);
                }
            }
        }

        Ok(())
    }

    fn update_rules(&mut self, id: &str, options: &Value) -> Result<(), String> {
        let enable = ids(options, "enableRuleIds")?;
        let disable = ids(options, "disableRuleIds")?;
        let disabled = self.disabled.entry(id.to_owned()).or_default();
        // Firefox leaves a rule alone when it occurs in both lists.
        disabled.retain(|rule| !enable.contains(rule) || disable.contains(rule));
        let mut seen: HashSet<_> = disabled.iter().copied().collect();
        for entry in array(options, "disableRuleIds")? {
            let rule = entry.as_i64().ok_or("Invalid rule ID")?;
            if !enable.contains(&rule) && seen.insert(rule) {
                if disabled.len() == DISABLED_RULE_LIMIT {
                    return Err("Number of individually disabled static rules exceeds MAX_NUMBER_OF_DISABLED_STATIC_RULES limit".into());
                }
                disabled.push(rule);
            }
        }
        if disabled.is_empty() {
            self.disabled.remove(id);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::registry::ExtensionRegistry;
    use super::super::super::resource_path::tests::TemporaryDirectory;
    use super::*;

    #[test]
    fn changing_version_forgets_the_old_ruleset_settings() {
        let package = TemporaryDirectory::new("static-rules");
        let profile = TemporaryDirectory::new("static-rules-profile");
        let load = |version| {
            let manifest = json!({
                "manifest_version": 3, "name": "Test", "version": version,
                "permissions": ["declarativeNetRequest"],
                "declarative_net_request": { "rule_resources": [
                    { "id": "test", "path": "rules.json", "enabled": true }
                ] }
            });
            package.write("manifest.json", &manifest.to_string());
            package.write("rules.json", "[]");
            let extension = ExtensionRegistry::new(None, "en-US").load(&package.path).unwrap();
            let mut rules = Rules::new(Some(profile.path.clone()));
            rules.load_static(&extension);
            (rules, extension)
        };
        let (mut rules, extension) = load("1");
        let disable = json!({"disableRulesetIds": ["test"]});
        rules
            .handle_static(&extension, "updateEnabledRulesets", &[disable])
            .unwrap();
        assert!(load("1").0.static_rulesets.is_empty());
        assert_eq!(load("2").0.static_rulesets.len(), 1);
        assert_eq!(load("1").0.static_rulesets.len(), 1);
    }
}
