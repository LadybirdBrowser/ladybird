/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::HashSet;

use serde_json::Value;

use super::super::registry::{Extension, ResourceAccess, url_path_of};
use super::{REGEX_LIMIT, Rule, Rules};

pub(super) const STATIC_RULE_LIMIT: usize = 30000;
pub(super) const RULESET_LIMIT: usize = 100;
pub(super) const ENABLED_RULESET_LIMIT: usize = 20;

pub(super) struct StaticRuleset {
    pub(super) id: String,
    pub(super) rules: Vec<Rule>,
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

impl Rules {
    pub fn load_static(&mut self, extension: &Extension) {
        let Some(resources) = extension
            .manifest_json
            .get("declarative_net_request")
            .and_then(|dnr| dnr["rule_resources"].as_array())
        else {
            return;
        };
        let mut count = 0;
        let mut regex_count = 0;
        let mut seen = HashSet::new();
        for resource in resources.iter().take(RULESET_LIMIT) {
            let (Some(id), Some(path)) = (resource["id"].as_str(), resource["path"].as_str()) else {
                continue;
            };
            if id.is_empty() || id.starts_with('_') || !seen.insert(id) || resource["enabled"] != true {
                continue;
            }
            if self.static_rulesets.len() == ENABLED_RULESET_LIMIT {
                break;
            }
            let Some(rules) = read_rules(extension, path) else {
                eprintln!("Ignoring invalid request ruleset {id:?} for {}", extension.id);
                continue;
            };
            let regexes = rules.iter().filter(|rule| rule.regex.is_some()).count();
            if count + rules.len() > STATIC_RULE_LIMIT || regex_count + regexes > REGEX_LIMIT {
                eprintln!(
                    "Ignoring request ruleset {id:?} exceeding static rule limits for {}",
                    extension.id
                );
                continue;
            }
            count += rules.len();
            regex_count += regexes;
            self.static_rulesets.push(StaticRuleset {
                id: id.to_owned(),
                rules,
            });
        }
        self.sort_for_evaluation();
    }
}
