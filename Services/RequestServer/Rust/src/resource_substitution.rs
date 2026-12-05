/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Local files that stand in for the responses of some URLs.

use std::collections::HashMap;
use std::path::Path;

use libhttp_rust::status::is_valid_status_code;
use liburl_rust::url::ExcludeFragment;
use liburl_rust::{BasicParseOptions, Url};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceSubstitution {
    pub file_path: String,
    pub content_type: Option<String>,
    pub status_code: u32,
}

#[derive(Default)]
pub struct ResourceSubstitutionMap {
    substitutions: HashMap<String, ResourceSubstitution>,
}

fn normalize_url(url: &Url) -> String {
    let mut normalized = url.clone();
    normalized.set_query(None);
    normalized.set_fragment(None);
    normalized.serialize(ExcludeFragment::No).to_owned()
}

impl ResourceSubstitutionMap {
    pub fn load_from_file(path: &Path) -> Result<Self, String> {
        let content = std::fs::read(path).map_err(|error| error.to_string())?;
        Self::parse(&content)
    }

    fn parse(content: &[u8]) -> Result<Self, String> {
        let json: serde_json::Value = serde_json::from_slice(content).map_err(|error| error.to_string())?;
        let root = json
            .as_object()
            .ok_or("Resource substitution map must be a JSON object")?;
        let substitutions = root
            .get("substitutions")
            .and_then(serde_json::Value::as_array)
            .ok_or("Resource substitution map must contain a 'substitutions' array")?;

        let mut map = Self::default();
        for entry in substitutions {
            let Some(entry) = entry.as_object() else {
                ak::warnln!("Skipping non-object entry in resource substitution map");
                continue;
            };

            let Some(url) = entry.get("url").and_then(serde_json::Value::as_str) else {
                ak::warnln!("Skipping entry without valid 'url' string");
                continue;
            };
            let Some(file_path) = entry.get("file").and_then(serde_json::Value::as_str) else {
                ak::warnln!("Skipping entry without valid 'file' string");
                continue;
            };

            let status_code = match entry.get("status_code") {
                None => 200,
                Some(status_code) => {
                    let status_code = status_code
                        .as_u64()
                        .and_then(|status_code| u32::try_from(status_code).ok())
                        .filter(|&status_code| is_valid_status_code(status_code));
                    let Some(status_code) = status_code else {
                        ak::warnln!("Skipping entry without valid 'status_code' number");
                        continue;
                    };
                    status_code
                }
            };

            let substitution = ResourceSubstitution {
                file_path: file_path.to_owned(),
                content_type: entry
                    .get("content_type")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                status_code,
            };

            let Some(parsed_url) = liburl_rust::basic_parse(url, BasicParseOptions::new()) else {
                ak::warnln!("Skipping entry with invalid URL '{url}'");
                continue;
            };
            map.substitutions.insert(normalize_url(&parsed_url), substitution);
        }

        Ok(map)
    }

    pub fn lookup(&self, url: &Url) -> Option<&ResourceSubstitution> {
        self.substitutions.get(&normalize_url(url))
    }

    /// The files that requests are answered from, which the sandbox has to let this process read.
    pub fn file_paths(&self) -> Vec<String> {
        self.substitutions
            .values()
            .map(|substitution| substitution.file_path.clone())
            .collect()
    }
}
