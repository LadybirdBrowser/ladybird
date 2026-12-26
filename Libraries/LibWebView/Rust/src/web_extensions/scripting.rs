/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Hub's side of the scripting API, which puts scripts and style sheets into the frames of tabs.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting

use serde_json::Value;

use super::manifest::{ContentScriptWorld, RunAt};
use super::tabs::{
    Action, Injection, InjectionKind, InjectionSource, Tab, TabAccess, invalid_tab_id, optional_bool, optional_string,
    optional_strings, parse_document_id, properties, tab_id_of,
};

/// The most files and frames that one injection may name.
const MAX_FILES: usize = 1024;
const MAX_FRAME_IDS: usize = 1024;

impl TabAccess {
    /// Runs the function of the scripting API that a page of the extension called, with its arguments, given the tabs.
    pub fn handle_scripting(&self, function: &str, arguments: &[Value], tabs: &[Tab]) -> Result<Action, String> {
        if !self.has_scripting_permission {
            return Err(format!("scripting.{function}() needs the scripting permission"));
        }
        match (function, arguments) {
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/executeScript
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/insertCSS
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/removeCSS
            ("executeScript" | "insertCSS" | "removeCSS", [details]) => {
                let kind = match function {
                    "executeScript" => InjectionKind::Script,
                    "insertCSS" => InjectionKind::InsertStyleSheet,
                    _ => InjectionKind::RemoveStyleSheet,
                };
                self.scripting_injection(kind, details, tabs)
            }
            ("executeScript" | "insertCSS" | "removeCSS", _) => Err("Wrong number of arguments".to_owned()),
            _ => Err(format!("scripting.{function}() is not supported")),
        }
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/ScriptInjection
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/CSSInjection
    fn scripting_injection(&self, kind: InjectionKind, details: &Value, tabs: &[Tab]) -> Result<Action, String> {
        let details = properties(details, "details")?.ok_or("The details are not an object")?;
        let target = details
            .get("target")
            .and_then(Value::as_object)
            .ok_or("The target is not an object")?;
        let tab_id = tab_id_of(target.get("tabId").unwrap_or(&Value::Null))?;
        if !tabs.iter().any(|tab| tab.id == tab_id) {
            return Err(invalid_tab_id(tab_id));
        }

        // NB: The page of the extension made the script of func, with its args, as func's source text called with
        //     them, as other browsers do.
        let code_key = if kind == InjectionKind::Script { "func" } else { "css" };
        let code = optional_string(details, code_key)?;
        let files = optional_strings(details, "files")?;
        if files.as_ref().is_some_and(|files| files.len() > MAX_FILES) {
            return Err("files has too many entries".to_owned());
        }
        if code.is_some() == files.is_some() {
            return Err(format!("Exactly one of files and {code_key} must be specified."));
        }
        let mut sources = Vec::new();
        if let Some(code) = code {
            sources.push(InjectionSource::Code(code.to_owned()));
        }
        for file in files.unwrap_or_default() {
            sources.push(
                self.file_of_extension(file)
                    .ok_or("Files to be injected must be within the extension")?,
            );
        }

        let frame_ids = match target.get("frameIds") {
            None | Some(Value::Null) => None,
            Some(Value::Array(ids)) => {
                if ids.len() > MAX_FRAME_IDS {
                    return Err("frameIds has too many entries".to_owned());
                }
                let mut frame_ids = Vec::with_capacity(ids.len());
                for id in ids {
                    let id = id
                        .as_u64()
                        .filter(|id| *id <= (1 << 53))
                        .ok_or_else(|| format!("{id} is not a frame ID"))?;
                    if !frame_ids.contains(&id) {
                        frame_ids.push(id);
                    }
                }
                Some(frame_ids)
            }
            Some(_) => return Err("frameIds is not a list of frame IDs".to_owned()),
        };
        let all_frames = optional_bool(target, "allFrames")?.unwrap_or(false);
        let has_document_ids = !matches!(target.get("documentIds"), None | Some(Value::Null));
        if has_document_ids && frame_ids.is_some() {
            return Err("Cannot specify both 'documentIds' and 'frameIds'.".to_owned());
        }
        if all_frames && frame_ids.is_some() {
            return Err("Cannot specify both 'allFrames' and 'frameIds'.".to_owned());
        }
        if all_frames && has_document_ids {
            return Err("Cannot specify both 'allFrames' and 'documentIds'.".to_owned());
        }
        let mut document_ids = Vec::new();
        if let Some(ids) = optional_strings(target, "documentIds")? {
            if ids.len() > MAX_FRAME_IDS {
                return Err("documentIds has too many entries".to_owned());
            }
            for id in ids {
                let id = parse_document_id(id).ok_or_else(|| format!("Invalid documentId: {id}"))?;
                if !document_ids.contains(&id) {
                    document_ids.push(id);
                }
            }
        }
        let frame_ids = if all_frames || has_document_ids {
            Vec::new()
        } else {
            frame_ids.unwrap_or_else(|| vec![0])
        };
        // NB: An empty list of frames or documents is not wrong, and nothing goes into it.
        if !all_frames && frame_ids.is_empty() && document_ids.is_empty() {
            return Ok(Action::Result("[]".to_owned()));
        }

        let world = match optional_string(details, "world")? {
            None | Some("ISOLATED") => ContentScriptWorld::Isolated,
            Some("MAIN") if kind == InjectionKind::Script => ContentScriptWorld::Main,
            Some(world) => return Err(format!("{world} is not a value of world")),
        };
        let is_user_style_sheet = match optional_string(details, "origin")? {
            None | Some("AUTHOR") => false,
            Some("USER") => true,
            Some(origin) => return Err(format!("{origin} is not a value of origin")),
        };
        let run_at = if optional_bool(details, "injectImmediately")?.unwrap_or(false) {
            RunAt::DocumentStart
        } else {
            RunAt::DocumentIdle
        };
        Ok(Action::Inject {
            tab_id,
            injection: Injection {
                kind,
                sources,
                all_frames,
                frame_ids,
                document_ids,
                // NB: An injection of the scripting API goes into about:blank and about:srcdoc frames, and into the
                //     frames of data: URLs and the like, as the document that they inherit their origin from.
                match_about_blank: true,
                run_at,
                world,
                is_user_style_sheet,
                is_of_scripting_api: true,
                clone_result: optional_bool(details, "cloneResult")?.unwrap_or(false),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use liburl_rust::url::ExtensionFlavor;
    use serde_json::json;

    use super::super::manifest::Manifest;
    use super::*;

    const SCHEME: &str = ExtensionFlavor::Firefox.scheme();
    const UUID: &str = "0b0c3e4a-5f6d-4e7a-8b9c-0d1e2f3a4b5c";

    fn access(permissions: &[&str]) -> TabAccess {
        let mut manifest = Manifest::default();
        manifest.permissions.api = permissions.iter().map(|name| (*name).to_owned()).collect();
        manifest.permissions.hosts.push("https://a.example/*".to_owned());
        TabAccess::new(&manifest, ExtensionFlavor::Firefox, UUID)
    }

    fn handle(access: &TabAccess, function: &str, details: Value) -> Result<Action, String> {
        let tabs = [Tab {
            id: 1,
            url: "https://a.example/",
            ..Tab::default()
        }];
        access.handle(&format!("scripting.{function}"), &[details], &tabs, &[], None)
    }

    fn injection(action: Result<Action, String>) -> Injection {
        match action {
            Ok(Action::Inject { tab_id: 1, injection }) => injection,
            other => panic!("not an injection: {other:?}"),
        }
    }

    #[test]
    fn needs_the_scripting_permission() {
        let details = json!({"target": {"tabId": 1}, "func": "1"});
        assert!(handle(&access(&[]), "executeScript", details.clone()).is_err());
        assert!(handle(&access(&["scripting"]), "executeScript", details).is_ok());
    }

    #[test]
    fn script_injections_default_to_the_top_level_frame_when_idle() {
        let access = access(&["scripting"]);
        let injection = injection(handle(
            &access,
            "executeScript",
            json!({"target": {"tabId": 1}, "files": ["a.js", "/b/c.js"]}),
        ));
        assert_eq!(injection.kind, InjectionKind::Script);
        assert_eq!(
            injection.sources,
            vec![
                InjectionSource::File {
                    url: format!("{SCHEME}://{UUID}/a.js"),
                    path: "/a.js".to_owned()
                },
                InjectionSource::File {
                    url: format!("{SCHEME}://{UUID}/b/c.js"),
                    path: "/b/c.js".to_owned()
                },
            ]
        );
        assert!(!injection.all_frames);
        assert_eq!(injection.frame_ids, vec![0]);
        assert!(injection.match_about_blank);
        assert_eq!(injection.run_at, RunAt::DocumentIdle);
        assert_eq!(injection.world, ContentScriptWorld::Isolated);
        assert!(injection.is_of_scripting_api);
    }

    #[test]
    fn script_injection_details_are_taken_over() {
        let access = access(&["scripting"]);
        let injection = injection(handle(
            &access,
            "executeScript",
            json!({"target": {"tabId": 1, "frameIds": [3, 0, 3]}, "func": "(f)();", "world": "MAIN",
                   "injectImmediately": true}),
        ));
        assert_eq!(injection.sources, vec![InjectionSource::Code("(f)();".to_owned())]);
        assert_eq!(injection.frame_ids, vec![3, 0]);
        assert_eq!(injection.run_at, RunAt::DocumentStart);
        assert_eq!(injection.world, ContentScriptWorld::Main);

        let injection = self::injection(handle(
            &access,
            "insertCSS",
            json!({"target": {"tabId": 1, "allFrames": true}, "css": "p {}", "origin": "USER"}),
        ));
        assert_eq!(injection.kind, InjectionKind::InsertStyleSheet);
        assert!(injection.all_frames);
        assert!(injection.frame_ids.is_empty());
        assert!(injection.is_user_style_sheet);
    }

    #[test]
    fn an_empty_list_of_frames_gets_no_injection() {
        let access = access(&["scripting"]);
        let details = json!({"target": {"tabId": 1, "frameIds": []}, "func": "1"});
        assert_eq!(
            handle(&access, "executeScript", details),
            Ok(Action::Result("[]".to_owned()))
        );
    }

    #[test]
    fn wrong_details_are_refused() {
        let access = access(&["scripting"]);
        let refusal = |function: &str, details: Value| handle(&access, function, details).unwrap_err();
        assert_eq!(
            refusal("executeScript", json!({"target": {"tabId": 1}})),
            "Exactly one of files and func must be specified."
        );
        assert_eq!(
            refusal("insertCSS", json!({"target": {"tabId": 1}, "css": "", "files": []})),
            "Exactly one of files and css must be specified."
        );
        assert_eq!(
            refusal(
                "executeScript",
                json!({"target": {"tabId": 1}, "files": ["https://a.example/a.js"]})
            ),
            "Files to be injected must be within the extension"
        );
        assert_eq!(
            refusal(
                "executeScript",
                json!({"target": {"tabId": 1}, "files": [format!("{SCHEME}://other/a.js")]})
            ),
            "Files to be injected must be within the extension"
        );
        assert_eq!(
            refusal(
                "executeScript",
                json!({"target": {"tabId": 1, "allFrames": true, "frameIds": [0]}, "func": "1"})
            ),
            "Cannot specify both 'allFrames' and 'frameIds'."
        );
        assert_eq!(
            refusal(
                "executeScript",
                json!({"target": {"tabId": 1, "documentIds": ["a"], "frameIds": [0]}, "func": "1"})
            ),
            "Cannot specify both 'documentIds' and 'frameIds'."
        );
        assert_eq!(
            refusal("executeScript", json!({"target": {"tabId": 7}, "func": "1"})),
            "Invalid tab ID: 7"
        );
        assert!(
            handle(
                &access,
                "executeScript",
                json!({"target": {"tabId": 1, "documentIds": ["a"]}, "func": "1"})
            )
            .is_err()
        );
        assert!(
            handle(
                &access,
                "executeScript",
                json!({"target": {"tabId": 1, "frameIds": [-1]}, "func": "1"})
            )
            .is_err()
        );
        assert!(
            handle(
                &access,
                "executeScript",
                json!({"target": {"tabId": 1}, "func": "1", "world": "USER_SCRIPT"})
            )
            .is_err()
        );
        assert!(
            handle(
                &access,
                "insertCSS",
                json!({"target": {"tabId": 1}, "css": "", "world": "MAIN"})
            )
            .is_err()
        );
        assert!(
            handle(
                &access,
                "insertCSS",
                json!({"target": {"tabId": 1}, "css": "", "origin": "author"})
            )
            .is_err()
        );
        assert!(handle(&access, "executeScript", json!({"func": "1"})).is_err());
        assert!(handle(&access, "executeScript", json!(null)).is_err());
        assert!(access.handle("scripting.executeScript", &[], &[], &[], None).is_err());
    }
}
