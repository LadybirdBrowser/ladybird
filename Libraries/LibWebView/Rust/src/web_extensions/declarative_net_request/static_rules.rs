/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};

use super::super::profile_files::{self, MissingDirectory};
use super::super::registry::{Extension, ResourceAccess, url_path_of};
use super::{REGEX_LIMIT, Rule, Rules, array};

pub(super) const STATIC_RULE_LIMIT: usize = 30000;
pub(super) const RULESET_LIMIT: usize = 100;
pub(super) const ENABLED_RULESET_LIMIT: usize = 20;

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

// A change of extension version restores the defaults in the new manifest.
fn read_enabled(file: &Path, version: &str) -> Result<Option<HashSet<String>>, String> {
    let bytes = match std::fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let Ok(data) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(None);
    };
    if data["version"] != version {
        return Ok(None);
    }
    Ok(data["enabled"]
        .as_array()
        .and_then(|ids| ids.iter().map(|id| id.as_str().map(str::to_owned)).collect()))
}

impl Rules {
    fn settings_file(&self) -> Option<PathBuf> {
        self.file.as_ref().map(|file| file.with_file_name("static-rules.json"))
    }

    pub fn load_static(&mut self, extension: &Extension) {
        let resources = resources(extension);
        if resources.is_empty() {
            return;
        }
        let saved = self.settings_file().and_then(|file| {
            read_enabled(&file, &extension.manifest.version).unwrap_or_else(|error| {
                eprintln!(
                    "Could not load static request rule settings from {}: {error}",
                    file.display()
                );
                None
            })
        });
        let enabled = saved.unwrap_or_else(|| {
            resources
                .iter()
                .filter(|item| item.enabled)
                .map(|item| item.id.to_owned())
                .collect()
        });
        match self.prepare_rulesets(extension, &resources, &enabled) {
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

    pub fn update_enabled_rulesets(&mut self, extension: &Extension, arguments: &[Value]) -> Result<Value, String> {
        let [options @ Value::Object(_)] = arguments else {
            return Err("Expected ruleset update options".into());
        };
        let resources = resources(extension);
        let file = self.settings_file();
        let _lock = file
            .as_ref()
            .map(|file| profile_files::lock(&file.with_extension("json.lock"), MissingDirectory::Create))
            .transpose()?;
        let version = &extension.manifest.version;
        let mut enabled = file
            .as_deref()
            .map(|file| read_enabled(file, version))
            .transpose()?
            .flatten()
            .unwrap_or_else(|| self.static_rulesets.iter().map(|set| set.id.clone()).collect());
        for (field, enable) in [("disableRulesetIds", false), ("enableRulesetIds", true)] {
            for value in array(options, field)? {
                let id = value.as_str().ok_or("Expected a ruleset ID")?;
                if !resources.iter().any(|resource| resource.id == id) {
                    return Err(format!("Invalid ruleset id: {id:?}"));
                }
                if enable {
                    enabled.insert(id.to_owned());
                } else {
                    enabled.remove(id);
                }
            }
        }

        // Do not publish a partial update if validation, compilation or saving fails.
        let sets = self.prepare_rulesets(extension, &resources, &enabled)?;
        if let Some(file) = &file {
            let enabled: Vec<_> = sets.iter().map(|set| &set.id).collect();
            let data = json!({ "version": version, "enabled": enabled });
            profile_files::replace(file, data.to_string().as_bytes(), MissingDirectory::Fail)
                .map_err(|error| error.to_string())?;
        }
        self.static_rulesets = sets;
        self.sort_for_evaluation();
        Ok(Value::Null)
    }
}
