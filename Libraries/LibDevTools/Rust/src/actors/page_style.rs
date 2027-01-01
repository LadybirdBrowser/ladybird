/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use libwebcommon_rust::json::{Members, integer};
use serde_json::{Value, json};

use crate::actor::{Actor, ActorContext};
use crate::actors::inspector::InspectorActor;
use crate::actors::style_rule::StyleRuleActor;
use crate::host::InspectedTab;
use crate::host::styles::{DomNodeProperty, StyleSheetIdentifier};
use crate::json::{Object, number};
use crate::reply::{IntoObject, Reply, Request};

pub struct PageStyleActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    inspector: Weak<InspectorActor>,
    /// The rules of the last answer, which the next one replaces.
    style_rules: RefCell<Vec<Weak<StyleRuleActor>>>,
}

impl PageStyleActor {
    pub fn register(parent: &Rc<ActorContext>, tab: &InspectedTab, inspector: Weak<InspectorActor>) -> Rc<Self> {
        parent.register_child("page-style", |context| Self {
            context,
            tab: tab.clone(),
            inspector,
            style_rules: RefCell::default(),
        })
    }

    pub fn serialize_style(&self) -> Value {
        json!({
            "actor": self.context.name(),
            "traits": {
                "fontStyleLevel4": true,
                "fontWeightLevel4": true,
                "fontStretchLevel4": true,
                "fontVariations": true,
            },
        })
    }

    fn inspect_dom_node(self: &Rc<Self>, property: DomNodeProperty, data: &Object, reply: Reply) {
        let Some(actor) = reply.required::<&str>(data, "node") else {
            return;
        };
        let walker = self.inspector.upgrade().and_then(|inspector| inspector.walker());
        let Some(node) = walker.and_then(|walker| walker.node(actor)) else {
            reply.unknown_actor(actor);
            return;
        };
        let mut options = Object::new();
        if property == DomNodeProperty::AppliedStyleRules {
            for name in ["inherited", "matchedSelectors", "skipPseudo"] {
                if let Some(value) = data.bool(name) {
                    options.insert(name.to_owned(), value.into());
                }
            }
            if let Some(filter) = data.string("filter") {
                options.insert("filter".to_owned(), filter.into());
            }
        }
        let page_style = self.clone();
        let reply = reply.with(move |properties| match property {
            DomNodeProperty::AppliedStyleRules => page_style.serialize_applied_rules(properties),
            DomNodeProperty::ComputedStyle => serialize_computed_style(properties),
            DomNodeProperty::Layout => serialize_layout(&properties),
            DomNodeProperty::UsedFonts => serialize_fonts(&properties),
        });
        self.tab.inspect_dom_node(property, node, &options, reply);
    }

    fn serialize_applied_rules(&self, applied_rules: Value) -> Object {
        for style_rule in self.style_rules.take().iter().filter_map(Weak::upgrade) {
            style_rule.context().unregister();
        }
        let applied_rules = match applied_rules {
            Value::Array(applied_rules) => applied_rules,
            _ => Vec::new(),
        };
        let entries: Vec<_> = applied_rules
            .into_iter()
            .filter_map(|entry| match entry {
                Value::Object(entry) => self.serialize_applied_rule(entry),
                _ => None,
            })
            .collect();
        json!({ "entries": entries }).into_object()
    }

    fn serialize_applied_rule(&self, mut entry: Object) -> Option<Object> {
        let Value::Object(mut rule) = entry.get_mut("rule")?.take() else {
            return None;
        };
        // NB: Removing a member any other way changes the order of the rest.
        if let Some(style_sheet) = rule.shift_remove("styleSheet")
            && let Some(resource_id) = self.resource_id_for(style_sheet)
        {
            rule.insert("parentStyleSheet".to_owned(), resource_id.into());
        }
        let style_rule = StyleRuleActor::register(&self.context, rule);
        self.style_rules.borrow_mut().push(Rc::downgrade(&style_rule));
        entry.insert("rule".to_owned(), style_rule.serialize_rule().into());

        if let Some(node) = entry.integer("inheritedNodeId") {
            let walker = self.inspector.upgrade().and_then(|inspector| inspector.walker());
            let actor = walker.and_then(|walker| walker.actor_name_for(node));
            entry.insert("inherited".to_owned(), actor.into());
            entry.shift_remove("inheritedNodeId");
        }
        Some(entry)
    }

    fn resource_id_for(&self, style_sheet: Value) -> Option<String> {
        let style_sheet: StyleSheetIdentifier = serde_json::from_value(style_sheet).ok()?;
        self.inspector.upgrade()?.style_sheets()?.resource_id_for(&style_sheet)
    }
}

fn serialize_layout(layout: &Value) -> Object {
    let mut response = Object::new();
    let Some(layout) = layout.as_object() else {
        return response;
    };
    let computed_value = |name: &str| layout.get(name).cloned().unwrap_or_else(|| "".into());

    // FIXME: This response should also contain "top", "right", "bottom", and "left", but our box model metrics in
    //        WebContent do not provide this information.
    response.insert("autoMargins".to_owned(), json!({}));
    for name in ["width", "height"] {
        response.insert(name.to_owned(), computed_value(name));
    }
    for name in [
        "border-top-width",
        "border-right-width",
        "border-bottom-width",
        "border-left-width",
        "margin-top",
        "margin-right",
        "margin-bottom",
        "margin-left",
        "padding-top",
        "padding-right",
        "padding-bottom",
        "padding-left",
    ] {
        let pixels = number(layout.get(name).and_then(Value::as_f64).unwrap_or(0.0));
        response.insert(name.to_owned(), format!("{pixels}px").into());
    }
    for name in ["box-sizing", "display", "float", "line-height", "position", "z-index"] {
        response.insert(name.to_owned(), computed_value(name));
    }
    response
}

fn serialize_computed_style(computed_style: Value) -> Object {
    let computed_style = match computed_style {
        Value::Object(computed_style) => computed_style,
        _ => Object::new(),
    };
    let computed: Object = computed_style
        .into_iter()
        .map(|(name, value)| (name, json!({ "matched": true, "value": value })))
        .collect();
    json!({ "computed": computed }).into_object()
}

fn serialize_fonts(fonts: &Value) -> Object {
    let fonts = fonts.as_array().into_iter().flatten().filter(|font| font.is_object());
    let font_faces: Vec<_> = fonts
        .map(|font| {
            let name = font.string("name").unwrap_or_default();
            json!({
                "CSSFamilyName": name,
                "CSSGeneric": null,
                "format": "",
                "localName": "",
                "metadata": "",
                "name": name,
                "srcIndex": -1,
                "style": "",
                "URI": "",
                "variationAxes": [],
                "variationInstances": [],
                "weight": font.get("weight").and_then(integer::<i64>).unwrap_or(0),
            })
        })
        .collect();
    json!({ "fontFaces": font_faces }).into_object()
}

impl Actor for PageStyleActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "getAllUsedFontFaces" => reply.send(json!({ "fontFaces": [] })),
            "getApplied" => self.inspect_dom_node(DomNodeProperty::AppliedStyleRules, &data, reply),
            "getComputed" => self.inspect_dom_node(DomNodeProperty::ComputedStyle, &data, reply),
            "getLayout" => self.inspect_dom_node(DomNodeProperty::Layout, &data, reply),
            "getUsedFontFaces" => self.inspect_dom_node(DomNodeProperty::UsedFonts, &data, reply),
            "isPositionEditable" => reply.send(json!({ "value": false })),
            _ => reply.unrecognized(&kind),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actors::inspector::test_support::{BEFORE, InspectedPage};
    use crate::host::HostRequest;
    use crate::reply::error;

    fn get_page_style(page: &InspectedPage) -> String {
        let page_style = page.inspector(json!({ "type": "getPageStyle" }));
        assert_eq!(page_style["pageStyle"]["traits"]["fontVariations"], true);
        assert_eq!(page.inspector(json!({ "type": "getPageStyle" })), page_style);
        page_style["pageStyle"]["actor"].as_str().unwrap().to_owned()
    }

    #[test]
    fn applied_rules_link_to_their_style_sheets_and_nodes() {
        let page = InspectedPage::open();
        let page_style = get_page_style(&page);
        let style_sheet = json!({ "type": "StyleElement", "domElementUniqueId": 77, "url": null, "ruleCount": 3 });
        let identifier = serde_json::from_value(style_sheet.clone()).unwrap();
        page.style_sheets.set_style_sheets(vec![identifier]);
        let entry = |rule: Value, inherited_node: Value| {
            json!({
                "rule": rule,
                "isSystem": false,
                "inheritedNodeId": inherited_node,
                "matchedSelectorIndexes": [0],
            })
        };
        let rules = json!([
            entry(
                json!({ "type": 1, "styleSheet": style_sheet, "cssText": "div { }", "line": 4, "column": 9 }),
                json!(3),
            ),
            entry(
                json!({ "type": 1, "styleSheet": { "type": "Nonsense" }, "line": 1 }),
                json!(1000)
            ),
            entry(json!({ "type": 100, "styleSheet": 5 }), json!(null)),
            entry(json!(5), json!(3)),
            {},
            null,
        ]);
        page.bench.host.set_answer(HostRequest::InspectDomNode, Ok(rules));
        let get_applied = json!({
            "type": "getApplied",
            "node": page.find("div")["actor"],
            "inherited": true,
            "matchedSelectors": 1,
            "filter": "ua",
        });
        let applied = page.request(&page_style, get_applied.clone());
        assert_eq!(
            page.bench.host.take_requests()[0].2,
            json!({
                "property": "appliedStyleRules",
                "nodeId": 4,
                "pseudoElement": null,
                "options": { "inherited": true, "filter": "ua" },
            })
        );
        let rule_actors: Vec<_> = applied["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["rule"]["actor"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(rule_actors.len(), 3);
        assert_eq!(
            applied["entries"][0].to_string(),
            json!({
                "rule": {
                    "type": 1,
                    "cssText": "div { }",
                    "line": 4,
                    "column": 9,
                    "parentStyleSheet": format!("{}-stylesheet:0", page.style_sheets.context().name()),
                    "actor": rule_actors[0],
                    "traits": { "canSetRuleText": false },
                    "ancestorData": [],
                },
                "isSystem": false,
                "matchedSelectorIndexes": [0],
                "inherited": page.find("body")["actor"],
            })
            .to_string()
        );
        assert_eq!(applied["entries"][1]["inherited"], Value::Null);
        assert!(applied["entries"][1]["rule"].get("styleSheet").is_none());
        assert!(applied["entries"][1]["rule"].get("parentStyleSheet").is_none());

        let request = |kind: &str| page.request(&rule_actors[0], json!({ "type": kind }));
        assert_eq!(request("getRuleText")["text"], "div { }");
        assert_eq!(request("setRuleText")["error"], "unsupported");
        assert_eq!(request("getQueryContainerForNode")["container"], Value::Null);

        // The next answer replaces the rules.
        page.request(&page_style, get_applied);
        page.bench.pump();
        assert_eq!(page.client.context().actors::<StyleRuleActor>().len(), 3);
        assert_eq!(request("getRuleText")["error"], error::UNKNOWN_ACTOR);
    }

    #[test]
    fn styles_have_the_form_that_firefox_reads() {
        let page = InspectedPage::open();
        let page_style = get_page_style(&page);
        let before = page.find_before("div")["actor"].clone();
        let inspect = |kind: &str, answer: Value| {
            page.bench.host.set_answer(HostRequest::InspectDomNode, Ok(answer));
            page.request(&page_style, json!({ "type": kind, "node": before }))
        };

        let computed = inspect("getComputed", json!({ "display": "block" }));
        assert_eq!(
            computed["computed"],
            json!({ "display": { "matched": true, "value": "block" } })
        );
        let arguments = page.bench.host.take_requests().remove(0).2;
        assert_eq!(arguments["nodeId"], 4);
        assert_eq!(arguments["pseudoElement"], BEFORE);
        assert_eq!(arguments["options"], json!({}));
        assert_eq!(inspect("getComputed", json!(null))["computed"], json!({}));

        let layout = inspect(
            "getLayout",
            json!({
                "width": "100px",
                "margin-top": 5,
                "padding-left": 1.5,
                "border-top-width": "x",
                "display": "block",
            }),
        );
        assert_eq!(
            layout.to_string(),
            json!({
                "autoMargins": {},
                "width": "100px",
                "height": "",
                "border-top-width": "0px",
                "border-right-width": "0px",
                "border-bottom-width": "0px",
                "border-left-width": "0px",
                "margin-top": "5px",
                "margin-right": "0px",
                "margin-bottom": "0px",
                "margin-left": "0px",
                "padding-top": "0px",
                "padding-right": "0px",
                "padding-bottom": "0px",
                "padding-left": "1.5px",
                "box-sizing": "",
                "display": "block",
                "float": "",
                "line-height": "",
                "position": "",
                "z-index": "",
                "from": page_style,
            })
            .to_string()
        );
        assert_eq!(inspect("getLayout", json!(null)), json!({ "from": page_style }));

        let fonts = inspect(
            "getUsedFontFaces",
            json!([{ "name": "Test Sans", "weight": 700 }, 5, {}]),
        );
        assert_eq!(fonts["fontFaces"].as_array().unwrap().len(), 2);
        assert_eq!(fonts["fontFaces"][0]["CSSFamilyName"], "Test Sans");
        assert_eq!(fonts["fontFaces"][0]["weight"], 700);
        assert_eq!(fonts["fontFaces"][1]["name"], "");
    }

    #[test]
    fn a_node_that_is_not_there_has_no_style() {
        let page = InspectedPage::open();
        let page_style = get_page_style(&page);
        for kind in ["getApplied", "getComputed", "getLayout", "getUsedFontFaces"] {
            let error = |packet: Value| page.request(&page_style, packet)["error"].clone();
            assert_eq!(error(json!({ "type": kind })), error::MISSING_PARAMETER);
            assert_eq!(error(json!({ "type": kind, "node": "nobody" })), error::UNKNOWN_ACTOR);
        }
        assert!(page.bench.host.take_requests().is_empty());
        assert_eq!(
            page.request(&page_style, json!({ "type": "isPositionEditable" }))["value"],
            false
        );
    }
}
