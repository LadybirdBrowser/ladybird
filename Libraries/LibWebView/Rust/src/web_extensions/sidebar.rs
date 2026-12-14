/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::HashMap;

use serde_json::Value;

use super::action::{ActionIcon, Outcome, Request, icon_of_details};
use super::popup::popup_file_url_path;
use super::registry::Extension;
use super::tabs::{bounded_title, details};
use super::ui_text::{MAX_TITLE_LENGTH, sanitize_ui_text};

#[derive(Default)]
struct Values {
    path: Option<String>,
    title: Option<String>,
    icon: Option<ActionIcon>,
}

pub struct Sidebar {
    extension_name: String,
    default_title: String,
    default_path: Option<String>,
    global: Values,
    tabs: HashMap<u64, Values>,
}

impl Sidebar {
    pub fn new(extension: &Extension) -> Option<Self> {
        let manifest = &extension.manifest;
        let action = manifest.sidebar_action.as_ref();
        let path = manifest
            .side_panel
            .as_deref()
            .or_else(|| action.map(|a| a.default_panel.as_str()))?;
        Some(Self {
            extension_name: sanitize_ui_text(&manifest.name, MAX_TITLE_LENGTH),
            default_title: action
                .and_then(|a| a.default_title.as_ref())
                .filter(|s| !s.is_empty())
                .unwrap_or(&manifest.name)
                .clone(),
            default_path: popup_file_url_path(extension, path).ok(),
            global: Values::default(),
            tabs: HashMap::new(),
        })
    }

    pub fn clear_tab(&mut self, tab_id: u64) {
        self.tabs.remove(&tab_id);
    }

    fn value<T>(&self, tab_id: Option<u64>, get: impl Fn(&Values) -> Option<&T>) -> Option<&T> {
        tab_id
            .and_then(|id| self.tabs.get(&id))
            .and_then(&get)
            .or_else(|| get(&self.global))
    }

    fn title(&self, tab: Option<u64>) -> &str {
        self.value(tab, |v| v.title.as_ref()).unwrap_or(&self.default_title)
    }

    pub fn shown_title(&self, tab: Option<u64>) -> String {
        let title = sanitize_ui_text(self.title(tab), MAX_TITLE_LENGTH);
        if title.is_empty() {
            self.extension_name.clone()
        } else {
            title
        }
    }

    pub fn path(&self, tab: Option<u64>) -> Option<&str> {
        self.value(tab, |v| v.path.as_ref())
            .or(self.default_path.as_ref())
            .map(String::as_str)
    }

    pub fn icon(&self, tab: Option<u64>) -> Option<&ActionIcon> {
        self.value(tab, |v| v.icon.as_ref())
    }

    fn values_mut(&mut self, tab: Option<u64>) -> &mut Values {
        match tab {
            Some(id) => self.tabs.entry(id).or_default(),
            None => &mut self.global,
        }
    }

    pub fn handle(&mut self, extension: &Extension, request: Request) -> Result<Outcome, String> {
        let details = details(request.arguments)?;
        let tab = details.get("tabId").filter(|v| !v.is_null());
        if details.get("windowId").is_some_and(|id| !id.is_null()) {
            if tab.is_some() {
                return Err("Only one of tabId and windowId can be specified.".to_owned());
            }
            return Err("windowId is not supported".to_owned());
        }
        let tab = tab
            .map(|id| {
                id.as_u64()
                    .filter(|id| request.tab_ids.contains(id))
                    .ok_or_else(|| format!("Invalid tab ID: {id}"))
            })
            .transpose()?;
        match request.function {
            "getTitle" => return Ok(Outcome::unchanged(Value::from(self.title(tab)))),
            "getPanel" => {
                let url = self
                    .path(tab)
                    .map(|path| format!("{}{}", extension.base_url().trim_end_matches('/'), path))
                    .unwrap_or_default();
                return Ok(Outcome::unchanged(Value::String(url)));
            }
            "setTitle" => {
                let title = match details.get("title") {
                    Some(Value::Null) => None,
                    Some(Value::String(text)) => Some(bounded_title(text).to_owned()),
                    _ => return Err("Invalid arguments".to_owned()),
                };
                self.values_mut(tab).title = title;
            }
            "setPanel" => {
                let path = match details.get("panel") {
                    Some(Value::Null) => None,
                    Some(Value::String(url)) if url.is_empty() => None,
                    Some(Value::String(url)) => {
                        let file = url
                            .strip_prefix(&extension.base_url())
                            .ok_or_else(|| format!("Access denied for URL {url}"))?;
                        Some(popup_file_url_path(extension, file).map_err(|_| format!("Access denied for URL {url}"))?)
                    }
                    _ => return Err("Invalid arguments".to_owned()),
                };
                self.values_mut(tab).path = path;
            }
            "setIcon" => self.values_mut(tab).icon = icon_of_details(details)?,
            _ => return Err("Invalid sidebar action".to_owned()),
        }
        Ok(Outcome::changed())
    }
}

#[cfg(test)]
mod tests {
    use super::super::registry::ExtensionRegistry;
    use super::super::resource_path::tests::TemporaryDirectory;
    use super::*;

    #[test]
    fn empty_titles_show_the_extension_name() {
        let directory = TemporaryDirectory::new("sidebar-title");
        directory.write(
            "manifest.json",
            r#"{"manifest_version": 2, "name": "Shelf", "version": "1",
                "sidebar_action": {"default_title": "Books", "default_panel": "panel.html"}}"#,
        );
        directory.write("panel.html", "panel");
        let extension = ExtensionRegistry::new(None, "en-US").load(&directory.path).unwrap();
        let mut sidebar = Sidebar::new(&extension).unwrap();
        assert_eq!(sidebar.shown_title(None), "Books");
        for tab in [Some(7), None] {
            let call = |sidebar: &mut Sidebar, function, details| {
                sidebar
                    .handle(
                        &extension,
                        Request {
                            namespace: "sidebarAction",
                            function,
                            arguments: &[details],
                            tab_ids: &[7],
                        },
                    )
                    .unwrap()
                    .result
            };
            call(&mut sidebar, "setTitle", json!({"tabId": tab, "title": ""}));
            assert_eq!(call(&mut sidebar, "getTitle", json!({"tabId": tab})), "");
            assert_eq!(sidebar.shown_title(tab), "Shelf");
            assert_eq!(sidebar.shown_title(Some(7)), "Shelf");
            call(&mut sidebar, "setTitle", json!({"tabId": tab, "title": null}));
            assert_eq!(sidebar.shown_title(Some(7)), "Books");
        }
    }
}
