/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::HashMap;

use serde_json::{Value, json};

use super::action::{ActionIcon, Outcome, Request, icon_of_details};
use super::popup::{PopupError, popup_file_url_path};
use super::registry::Extension;
use super::tabs::{bounded_title, details};
use super::ui_text::{MAX_TITLE_LENGTH, sanitize_ui_text};

struct PanelPath {
    url_path: String,
    options_path: Option<String>,
}

impl PanelPath {
    fn from_options(extension: &Extension, path: &str) -> Result<Self, PopupError> {
        Ok(Self {
            url_path: popup_file_url_path(extension, path)?,
            options_path: Some(path.to_owned()),
        })
    }
}

#[derive(Default)]
struct Values {
    path: Option<PanelPath>,
    enabled: Option<bool>,
    title: Option<String>,
    icon: Option<ActionIcon>,
}

impl Values {
    fn has_options_path(&self) -> bool {
        self.path.as_ref().is_some_and(|path| path.options_path.is_some())
    }
}

pub struct Sidebar {
    extension_name: String,
    default_title: String,
    default_path: Option<PanelPath>,
    global: Values,
    pub open_on_click: bool,
    tabs: HashMap<u64, Values>,
}

impl Sidebar {
    pub fn new(extension: &Extension) -> Self {
        let manifest = &extension.manifest;
        let action = manifest.sidebar_action.as_ref();
        let path = manifest
            .side_panel
            .as_deref()
            .or_else(|| action.map(|a| a.default_panel.as_str()));
        Self {
            extension_name: sanitize_ui_text(&manifest.name, MAX_TITLE_LENGTH),
            default_title: action
                .and_then(|a| a.default_title.as_ref())
                .filter(|s| !s.is_empty())
                .unwrap_or(&manifest.name)
                .clone(),
            default_path: path.and_then(|path| PanelPath::from_options(extension, path).ok()),
            global: Values::default(),
            open_on_click: false,
            tabs: HashMap::new(),
        }
    }

    pub fn has_panel(&self, tab: Option<u64>) -> bool {
        self.enabled(tab)
            && match tab {
                Some(id) => self.tabs.get(&id).is_some_and(Values::has_options_path),
                None => self.path(None).is_some(),
            }
    }

    pub fn enabled(&self, tab: Option<u64>) -> bool {
        self.value(tab, |v| v.enabled.as_ref()).copied().unwrap_or(true)
    }

    fn tab_panel(&self, tab: Option<u64>) -> Option<&Values> {
        self.tabs
            .get(&tab?)
            .filter(|values| values.path.is_some() || values.enabled.is_some())
    }

    fn handle_options(&mut self, extension: &Extension, request: Request) -> Result<Outcome, String> {
        match request.function {
            "getLayout" => return Ok(Outcome::unchanged(json!({"side": "right"}))),
            "getPanelBehavior" => {
                return Ok(Outcome::unchanged(
                    json!({"openPanelOnActionClick": self.open_on_click}),
                ));
            }
            _ => {}
        }
        let options = details(request.arguments)?;
        if request.function == "setPanelBehavior" {
            if let Some(open) = super::tabs::optional_bool(options, "openPanelOnActionClick")?
                && open != self.open_on_click
            {
                self.open_on_click = open;
                return Ok(Outcome::changed());
            }
            return Ok(Outcome::unchanged(Value::Null));
        }
        let tab = options
            .get("tabId")
            .map(|value| value.as_u64().ok_or_else(|| "Invalid tab ID".to_owned()))
            .transpose()?;
        if request.function == "getOptions" {
            let mut result = json!({"enabled": self.enabled(tab)});
            if let Some(path) = self.panel_path(tab) {
                result["path"] = json!(path.options_path.as_ref().unwrap_or(&path.url_path));
            }
            if self.tab_panel(tab).is_some() {
                result["tabId"] = json!(tab);
            }
            return Ok(Outcome::unchanged(result));
        }
        if request.function != "setOptions" {
            return Err("Invalid side panel operation".to_owned());
        }
        if let Some(id) = tab
            && !request.tab_ids.contains(&id)
        {
            return Err(format!("No tab with id: {id}."));
        }
        let enabled = super::tabs::optional_bool(options, "enabled")?;
        let path = options
            .get("path")
            .map(|value| {
                let path = value.as_str().ok_or_else(|| "Invalid panel path".to_owned())?;
                PanelPath::from_options(extension, path).map_err(|_| "Invalid panel path".to_owned())
            })
            .transpose()?;
        let values = self.values_mut(tab);
        if path.is_some() {
            values.path = path;
        }
        values.enabled = Some(enabled.or(values.enabled).unwrap_or(true));
        Ok(Outcome::changed())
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

    fn panel_path(&self, tab: Option<u64>) -> Option<&PanelPath> {
        if let Some(panel) = self.tab_panel(tab) {
            return panel.path.as_ref();
        }
        self.global.path.as_ref().or(self.default_path.as_ref())
    }

    pub fn path(&self, tab: Option<u64>) -> Option<&str> {
        self.panel_path(tab).map(|path| path.url_path.as_str())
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
        if request.namespace == "sidePanel" {
            return self.handle_options(extension, request);
        }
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
                        Some(PanelPath {
                            url_path: popup_file_url_path(extension, file)
                                .map_err(|_| format!("Access denied for URL {url}"))?,
                            options_path: None,
                        })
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

    fn load() -> (TemporaryDirectory, Extension) {
        let directory = TemporaryDirectory::new("sidebar");
        directory.write(
            "manifest.json",
            r#"{"manifest_version": 2, "name": "Shelf", "version": "1", "permissions": ["sidePanel"],
                "sidebar_action": {"default_title": "Books", "default_panel": "panel.html"}}"#,
        );
        directory.write("panel.html", "panel");
        let extension = ExtensionRegistry::new(None, "en-US").load(&directory.path).unwrap();
        (directory, extension)
    }

    #[test]
    fn options_report_the_configured_path_and_get_panel_reports_the_url() {
        let (_directory, extension) = load();
        let mut sidebar = Sidebar::new(&extension);
        let mut call = |namespace, function, details| {
            sidebar
                .handle(
                    &extension,
                    Request {
                        namespace,
                        function,
                        arguments: &[details],
                        tab_ids: &[7],
                        model: &super::super::window_model::WindowModel::new(),
                        current_window: None,
                    },
                )
                .unwrap()
                .result
        };
        let url = format!("{}panel.html?own", extension.base_url());
        assert_eq!(call("sidePanel", "getOptions", json!({}))["path"], "panel.html");
        for target in [json!({}), json!({"tabId": 7})] {
            for path in ["panel.html?own", "/panel.html?own", "./panel.html?own"] {
                let mut options = target.clone();
                options["path"] = json!(path);
                call("sidePanel", "setOptions", options);
                assert_eq!(call("sidePanel", "getOptions", target.clone())["path"], path);
                assert_eq!(call("sidebarAction", "getPanel", target.clone()), url);
            }
            let mut panel = target.clone();
            panel["panel"] = json!(url);
            call("sidebarAction", "setPanel", panel);
            assert_eq!(call("sidePanel", "getOptions", target)["path"], "/panel.html?own");
        }
    }

    #[test]
    fn empty_titles_show_the_extension_name() {
        let (_directory, extension) = load();
        let mut sidebar = Sidebar::new(&extension);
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
                            model: &super::super::window_model::WindowModel::new(),
                            current_window: None,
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
