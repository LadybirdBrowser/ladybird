/*
 * Copyright (c) 2026, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use libwebcommon_rust::json::Members;
use serde_json::{Value, json};

use crate::actor::{Actor, ActorContext};
use crate::actors::page_style::PageStyleActor;
use crate::host::dom::NodeIdentifier;
use crate::host::{InspectedTab, NodeId};
use crate::json::Object;
use crate::reply::{Reply, Request};

/// The type that the page gives to a style attribute, which is no rule of CSSOM.
const STYLE_ATTRIBUTE: u32 = 100;

/// What can be edited, as the page knows it again after an edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EditableRule {
    Rule { sheet: u64, rule: u64 },
    StyleAttribute(NodeId),
}

impl EditableRule {
    /// Returns nothing for a rule that cannot be edited, such as one of the browser.
    pub fn of(rule: &Object) -> Option<Self> {
        if rule.integer("type") == Some(STYLE_ATTRIBUTE) {
            return rule.integer("nodeId").map(Self::StyleAttribute);
        }
        Self::named_by(rule.get("identity"))
    }

    /// The rule with the identity that the page gave it.
    pub fn named_by(identity: Option<&Value>) -> Option<Self> {
        let identity = identity?.as_object()?;
        Some(Self::Rule {
            sheet: identity.integer("sheet")?,
            rule: identity.integer("rule")?,
        })
    }
}

pub struct StyleRuleActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    page_style: Weak<PageStyleActor>,
    editable_rule: Option<EditableRule>,
    /// The node that the client last got the rule for.
    node: Cell<NodeIdentifier>,
    rule: RefCell<Object>,
}

impl StyleRuleActor {
    pub fn register(
        parent: &Rc<ActorContext>,
        tab: &InspectedTab,
        page_style: Weak<PageStyleActor>,
        editable_rule: Option<EditableRule>,
        node: NodeIdentifier,
    ) -> Rc<Self> {
        parent.register_child("style-rule", |context| Self {
            context,
            tab: tab.clone(),
            page_style,
            editable_rule,
            node: Cell::new(node),
            rule: RefCell::default(),
        })
    }

    /// Takes what the page says of the rule now.
    pub fn set_rule(&self, mut rule: Object, node: NodeIdentifier) {
        rule.insert("actor".to_owned(), self.context.name().into());
        rule.insert(
            "traits".to_owned(),
            json!({ "canSetRuleText": self.editable_rule.is_some() }),
        );
        rule.insert("ancestorData".to_owned(), json!([]));
        self.rule.replace(rule);
        self.node.set(node);
    }

    pub fn serialize_rule(&self) -> Object {
        self.rule.borrow().clone()
    }

    /// What is to be edited. Replies if it cannot be.
    fn edited_rule(self: &Rc<Self>, reply: Reply) -> Option<(Reply, Rc<PageStyleActor>, EditableRule)> {
        let Some(rule) = self.editable_rule else {
            reply.wrong_state("This rule cannot be changed");
            return None;
        };
        // NB: What names a rule of the last page may name another one of this page.
        let Some(page_style) = self.page_style.upgrade().filter(|it| it.has_rule(rule, self)) else {
            reply.unknown_actor(self.context.name());
            return None;
        };
        Some((reply, page_style, rule))
    }

    fn set_rule_text(self: &Rc<Self>, text: &str, reply: Reply) {
        let Some((reply, page_style, rule)) = self.edited_rule(reply) else {
            return;
        };
        let node = self.node.get();
        let request = match rule {
            EditableRule::Rule { sheet, rule } => json!({
                "type": "setRuleText",
                "node": node.id,
                "rule": { "sheet": sheet, "rule": rule },
                "text": text,
            }),
            EditableRule::StyleAttribute(node) => json!({ "type": "setStyleAttribute", "node": node, "text": text }),
        };
        let style_rule = self.clone();
        let text = text.to_owned();
        self.tab.answer_request(&request, move |answer| {
            if let Err(error) = answer {
                return reply.refuse(&error);
            }
            page_style.find_rule(rule, node, move |entry| {
                if entry.is_none() {
                    style_rule.change("authoredText", text.into());
                    style_rule.update_css_text();
                }
                reply.send(json!({ "rule": style_rule.serialize_rule() }));
            });
        });
    }

    fn modify_selector(self: &Rc<Self>, data: &Object, reply: Reply) {
        let Some(selector) = reply.required::<&str>(data, "value") else {
            return;
        };
        let Some((reply, page_style, rule)) = self.edited_rule(reply) else {
            return;
        };
        let EditableRule::Rule { sheet, rule: rule_id } = rule else {
            reply.wrong_state("A style attribute has no selector");
            return;
        };
        let node = data.string("node").and_then(|actor| page_style.node(actor));
        let node = node.unwrap_or_else(|| self.node.get());
        let request = json!({
            "type": "setRuleSelector",
            "node": node.id,
            "rule": { "sheet": sheet, "rule": rule_id },
            "selector": selector,
        });
        let style_rule = self.clone();
        let selector = selector.to_owned();
        self.tab.answer_request(&request, move |answer| {
            if let Err(error) = answer {
                return reply.refuse(&error);
            }
            page_style.find_rule(rule, node, move |entry| {
                let is_matching = entry.is_some();
                let entry = entry.unwrap_or_else(|| {
                    style_rule.change("selectors", json!([selector]));
                    style_rule.change("selectorText", selector.into());
                    style_rule.update_css_text();
                    let mut entry = Object::new();
                    entry.insert("rule".to_owned(), style_rule.serialize_rule().into());
                    entry.insert("isSystem".to_owned(), false.into());
                    entry.insert("matchedSelectorIndexes".to_owned(), json!([]));
                    entry
                });
                reply.send(json!({ "isMatching": is_matching, "ruleProps": { "entries": [entry] } }));
            });
        });
    }

    /// Notes an edit of a rule that the page does not tell of any more, as it does not apply to the node.
    fn change(&self, name: &str, value: Value) {
        self.rule.borrow_mut().insert(name.to_owned(), value);
    }

    /// Puts the text of the rule together from its parts, after an edit that the page does not tell of.
    fn update_css_text(&self) {
        let text = {
            let rule = self.rule.borrow();
            let member = |name| rule.string(name).unwrap_or_default().trim().to_owned();
            format!("{} {{ {} }}", member("selectorText"), member("authoredText"))
        };
        self.change("cssText", text.into());
    }
}

impl Actor for StyleRuleActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "getRuleText" => {
                let text = self.rule.borrow().string("cssText").unwrap_or_default().to_owned();
                reply.send(json!({ "text": text }));
            }
            "modifySelector" => self.modify_selector(&data, reply),
            "setRuleText" => {
                let Some(text) = reply.required::<&str>(&data, "newText") else {
                    return;
                };
                self.set_rule_text(text, reply);
            }
            // NB: Firefox only asks for this where the text of a rule cannot be set.
            "modifyProperties" => reply.fail("unsupported", "Live CSS rule editing is not supported"),
            "getQueryContainerForNode" => reply.send(json!({ "container": null })),
            _ => reply.unrecognized(&kind),
        }
    }
}
