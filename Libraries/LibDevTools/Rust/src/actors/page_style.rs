/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use libwebcommon_rust::json::{Members, integer};
use serde_json::{Value, json};

use crate::actor::{Actor, ActorContext, ActorMap};
use crate::actors::inspector::InspectorActor;
use crate::actors::style_rule::{EditableRule, StyleRuleActor};
use crate::actors::walker::WalkerActor;
use crate::host::InspectedTab;
use crate::host::dom::NodeIdentifier;
use crate::host::styles::{DomNodeProperty, StyleSheetIdentifier};
use crate::json::{Object, number};
use crate::reply::{IntoObject, Reply, Request, error};

pub struct PageStyleActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    inspector: Weak<InspectorActor>,
    /// The rules that can be edited, which stay the same actors for as long as the page is there.
    editable_rules: ActorMap<EditableRule, StyleRuleActor>,
    /// The other rules of the last answer, which the next one replaces.
    fixed_rules: RefCell<Vec<Weak<StyleRuleActor>>>,
}

impl PageStyleActor {
    pub fn register(parent: &Rc<ActorContext>, tab: &InspectedTab, inspector: Weak<InspectorActor>) -> Rc<Self> {
        parent.register_child("page-style", |context| Self {
            context,
            tab: tab.clone(),
            inspector,
            editable_rules: ActorMap::default(),
            fixed_rules: RefCell::default(),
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
                "addNewRule": true,
            },
        })
    }

    pub fn document_unloaded(&self) {
        self.editable_rules.unregister_all();
        self.unregister_fixed_rules();
    }

    fn unregister_fixed_rules(&self) {
        for style_rule in self.fixed_rules.take().iter().filter_map(Weak::upgrade) {
            style_rule.context().unregister();
        }
    }

    fn walker(&self) -> Option<Rc<WalkerActor>> {
        self.inspector.upgrade()?.walker()
    }

    /// The node of the actor, if the client knows it.
    pub fn node(&self, actor: &str) -> Option<NodeIdentifier> {
        self.walker()?.node(actor)
    }

    /// Whether the actor is the one of the rule, and not that of a rule of the last page.
    pub fn has_rule(&self, rule: EditableRule, actor: &Rc<StyleRuleActor>) -> bool {
        self.editable_rules
            .get(&rule)
            .is_some_and(|current_actor| Rc::ptr_eq(&current_actor, actor))
    }

    fn inspect_dom_node(self: &Rc<Self>, property: DomNodeProperty, data: &Object, reply: Reply) {
        let Some(actor) = reply.required::<&str>(data, "node") else {
            return;
        };
        let Some(node) = self.node(actor) else {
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
            options.insert("ruleIdentity".to_owned(), true.into());
        }
        let page_style = self.clone();
        let reply = reply.with(move |properties| match property {
            DomNodeProperty::AppliedStyleRules => page_style.serialize_applied_rules(properties, node),
            DomNodeProperty::ComputedStyle => serialize_computed_style(properties),
            DomNodeProperty::Layout => serialize_layout(&properties),
            DomNodeProperty::UsedFonts => serialize_fonts(&properties),
        });
        self.tab.inspect_dom_node(property, node, &options, reply);
    }

    fn serialize_applied_rules(self: &Rc<Self>, applied_rules: Value, node: NodeIdentifier) -> Object {
        self.unregister_fixed_rules();
        let entries: Vec<_> = objects_of(applied_rules)
            .filter_map(|entry| self.serialize_applied_rule(entry, node))
            .collect();
        json!({ "entries": entries }).into_object()
    }

    /// The form of a rule that applies to the node.
    fn serialize_applied_rule(self: &Rc<Self>, mut entry: Object, node: NodeIdentifier) -> Option<Object> {
        let Value::Object(mut rule) = entry.get_mut("rule")?.take() else {
            return None;
        };
        // NB: Removing a member any other way changes the order of the rest.
        if let Some(style_sheet) = rule.shift_remove("styleSheet")
            && let Some(resource_id) = self.resource_id_for(style_sheet)
        {
            rule.insert("parentStyleSheet".to_owned(), resource_id.into());
        }
        let register = |editable_rule| {
            StyleRuleActor::register(&self.context, &self.tab, Rc::downgrade(self), editable_rule, node)
        };
        let style_rule = match EditableRule::of(&rule) {
            Some(editable_rule) => self
                .editable_rules
                .get_or_register(editable_rule, || register(Some(editable_rule))),
            None => {
                let style_rule = register(None);
                self.fixed_rules.borrow_mut().push(Rc::downgrade(&style_rule));
                style_rule
            }
        };
        style_rule.set_rule(rule, node);
        entry.insert("rule".to_owned(), style_rule.serialize_rule().into());

        if let Some(node) = entry.integer("inheritedNodeId") {
            let actor = self.walker().map(|walker| walker.actor_name_for(node));
            entry.insert("inherited".to_owned(), actor.into());
            entry.shift_remove("inheritedNodeId");
        }
        Some(entry)
    }

    /// Calls `on_found` with the form of the rule as it is now, or nothing if it does not apply to the node any more.
    pub fn find_rule(
        self: &Rc<Self>,
        rule: EditableRule,
        node: NodeIdentifier,
        on_found: impl FnOnce(Option<Object>) + 'static,
    ) {
        let page_style = self.clone();
        let options = json!({ "inherited": true, "ruleIdentity": true }).into_object();
        let on_answer = move |applied_rules: Result<Value, String>| {
            let mut entries = objects_of(applied_rules.unwrap_or_default());
            let entry = entries.find(|entry| entry.object("rule").and_then(EditableRule::of) == Some(rule));
            on_found(entry.and_then(|entry| page_style.serialize_applied_rule(entry, node)));
        };
        self.tab
            .inspect_dom_node(DomNodeProperty::AppliedStyleRules, node, &options, on_answer);
    }

    fn add_new_rule(self: &Rc<Self>, data: &Object, reply: Reply) {
        let Some(actor) = reply.required::<&str>(data, "node") else {
            return;
        };
        let Some(walker) = self.walker() else {
            reply.unknown_actor(actor);
            return;
        };
        let Some((reply, node)) = walker.find_dom_node(actor, reply) else {
            return;
        };
        let page_style = self.clone();
        let request = json!({ "type": "addRule", "node": node });
        self.tab.answer_request(&request, move |answer| {
            let rule = match answer {
                Ok(answer) => EditableRule::named_by(answer.get("rule")),
                Err(error) => return reply.refuse(&error),
            };
            let Some(rule) = rule else {
                return reply.fail(error::UNKNOWN_ERROR, "The page did not add a rule");
            };
            let node = NodeIdentifier::of_dom_node(node);
            let context = page_style.context.clone();
            page_style.find_rule(rule, node, move |entry| {
                reply.send(json!({ "entries": Vec::from_iter(entry) }));
                context.emit(json!({ "type": "styleSheetUpdated" }));
            });
        });
    }

    fn resource_id_for(&self, style_sheet: Value) -> Option<String> {
        let style_sheet: StyleSheetIdentifier = serde_json::from_value(style_sheet).ok()?;
        self.inspector.upgrade()?.style_sheets()?.resource_id_for(&style_sheet)
    }
}

fn objects_of(array: Value) -> impl Iterator<Item = Object> {
    let values = match array {
        Value::Array(values) => values,
        _ => Vec::new(),
    };
    values.into_iter().filter_map(|value| match value {
        Value::Object(object) => Some(object),
        _ => None,
    })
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
            "addNewRule" => self.add_new_rule(&data, reply),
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
                "options": { "inherited": true, "filter": "ua", "ruleIdentity": true },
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
        assert!(applied["entries"][1]["rule"].get("styleSheet").is_none());
        assert!(applied["entries"][1]["rule"].get("parentStyleSheet").is_none());

        let request = |kind: &str| page.request(&rule_actors[0], json!({ "type": kind }));
        assert_eq!(request("getRuleText")["text"], "div { }");
        assert_eq!(request("getQueryContainerForNode")["container"], Value::Null);

        // The next answer replaces the rules.
        page.request(&page_style, get_applied);
        page.bench.pump();
        assert_eq!(page.client.context().actors::<StyleRuleActor>().len(), 3);
        assert_eq!(request("getRuleText")["error"], error::UNKNOWN_ACTOR);
    }

    #[test]
    fn rules_are_edited_by_the_page() {
        let page = InspectedPage::open();
        let page_style = get_page_style(&page);
        let div = page.find("div")["actor"].clone();
        let identity = json!({ "sheet": 5, "rule": 7 });
        let rule = |text: &str| json!({ "rule": { "type": 1, "authoredText": text, "identity": identity } });
        let style_attribute = json!({ "rule": { "type": 100, "authoredText": "", "nodeId": 4 } });
        let show = |rules: Value| page.bench.host.set_answer(HostRequest::InspectDomNode, Ok(rules));
        let get_applied = || {
            let applied = page.request(&page_style, json!({ "type": "getApplied", "node": div }));
            page.bench.host.take_requests();
            let rules = applied.array("entries").map(|entry| entry["rule"].clone());
            rules.collect::<Vec<_>>()
        };
        show(json!([style_attribute, rule("a: b"), { "rule": { "type": 1 }, "isSystem": true }]));
        let rules = get_applied();
        let can_edit: Vec<_> = rules
            .iter()
            .map(|rule| rule["traits"]["canSetRuleText"] == true)
            .collect();
        assert_eq!(can_edit, [true, true, false]);
        let actors: Vec<_> = rules
            .iter()
            .map(|rule| rule["actor"].as_str().unwrap().to_owned())
            .collect();
        let next_actors = get_applied();
        assert_eq!(next_actors[0]["actor"], actors[0]);
        assert_eq!(next_actors[1]["actor"], actors[1]);
        assert_ne!(next_actors[2]["actor"], actors[2]);

        let edit = |actor: &str, packet: Value| {
            page.bench.host.set_answer(HostRequest::AnswerRequest, Ok(json!({})));
            let reply = page.request(actor, packet);
            (reply, page.bench.host.take_requests().into_iter().next().map(|it| it.2))
        };
        show(json!([style_attribute, rule("c: d")]));
        let set_text = json!({ "type": "setRuleText", "newText": "c: d", "modifications": [] });
        let (reply, request) = edit(&actors[1], set_text.clone());
        assert_eq!(reply["rule"]["actor"], actors[1]);
        assert_eq!(reply["rule"]["authoredText"], "c: d");
        assert_eq!(
            request.unwrap(),
            json!({ "type": "setRuleText", "node": 4, "rule": identity, "text": "c: d" })
        );
        let (_, request) = edit(&actors[0], set_text.clone());
        assert_eq!(
            request.unwrap(),
            json!({ "type": "setStyleAttribute", "node": 4, "text": "c: d" })
        );
        let fixed_rule = next_actors[2]["actor"].as_str().unwrap();
        assert_eq!(edit(fixed_rule, set_text.clone()).0["error"], error::WRONG_STATE);
        let missing_text = edit(&actors[1], json!({ "type": "setRuleText" })).0;
        assert_eq!(missing_text["error"], error::MISSING_PARAMETER);

        // The rule stays, also where it does not apply any more.
        show(json!([]));
        let set_selector = json!({ "type": "modifySelector", "node": div, "value": "p", "editAuthored": true });
        let (reply, request) = edit(&actors[1], set_selector.clone());
        assert_eq!(reply["isMatching"], false);
        assert_eq!(reply["ruleProps"]["entries"][0]["rule"]["selectorText"], "p");
        assert_eq!(
            request.unwrap(),
            json!({ "type": "setRuleSelector", "node": 4, "rule": identity, "selector": "p" })
        );
        show(json!([rule("c: d")]));
        let (reply, _) = edit(&actors[1], set_selector.clone());
        assert_eq!(reply["isMatching"], true);
        assert_eq!(edit(&actors[0], set_selector).0["error"], error::WRONG_STATE);

        page.bench
            .host
            .set_answer(HostRequest::AnswerRequest, Ok(json!({ "error": "noSuchRule" })));
        assert_eq!(page.request(&actors[1], set_text)["error"], error::WRONG_STATE);

        page.bench
            .host
            .set_answer(HostRequest::AnswerRequest, Ok(json!({ "rule": identity })));
        page.client
            .send(&json!({ "to": page_style, "type": "addNewRule", "node": div, "pseudoClasses": [] }));
        let packets = page.client.take_packets();
        assert_eq!(packets[0]["entries"][0]["rule"]["actor"], actors[1]);
        assert_eq!(packets[1]["type"], "styleSheetUpdated");
    }

    #[test]
    fn a_rule_of_the_last_page_is_not_edited() {
        let page = InspectedPage::open();
        let page_style = get_page_style(&page);
        let rules = json!([{ "rule": { "type": 1, "identity": { "sheet": 1, "rule": 1 } } }]);
        page.bench.host.set_answer(HostRequest::InspectDomNode, Ok(rules));
        let get_applied = json!({ "type": "getApplied", "node": page.find("div")["actor"] });
        let applied = page.request(&page_style, get_applied);
        page.bench.host.take_requests();
        page.inspector.on_navigation_started();
        page.client.take_packets();
        let rule = applied["entries"][0]["rule"]["actor"].as_str().unwrap();
        let reply = page.request(rule, json!({ "type": "setRuleText", "newText": "" }));
        assert_eq!(reply["error"], error::UNKNOWN_ACTOR);
        assert!(page.bench.host.take_requests().is_empty());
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
