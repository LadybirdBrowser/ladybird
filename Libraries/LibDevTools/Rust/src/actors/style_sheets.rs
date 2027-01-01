/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::json;

use crate::actor::{Actor, ActorContext};
use crate::host::InspectedTab;
use crate::host::styles::StyleSheetIdentifier;
use crate::reply::Request;

pub struct StyleSheetsActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    style_sheets: RefCell<Vec<StyleSheetIdentifier>>,
}

impl StyleSheetsActor {
    pub fn register(parent: &Rc<ActorContext>, tab: &InspectedTab) -> Rc<Self> {
        parent.register_child("style-sheets", |context| Self {
            context,
            tab: tab.clone(),
            style_sheets: RefCell::default(),
        })
    }

    /// The style sheets that the client was told of, in the order of their resource IDs.
    pub fn set_style_sheets(&self, style_sheets: Vec<StyleSheetIdentifier>) {
        self.style_sheets.replace(style_sheets);
    }

    pub fn resource_id_for(&self, style_sheet: &StyleSheetIdentifier) -> Option<String> {
        let index = self.style_sheets.borrow().iter().position(|it| it == style_sheet)?;
        Some(Self::resource_id_for_index(self.context.name(), index))
    }

    pub fn resource_id_for_index(actor_name: &str, index: usize) -> String {
        format!("{actor_name}-stylesheet:{index}")
    }

    fn style_sheet_for(&self, resource_id: &str) -> Option<StyleSheetIdentifier> {
        let index = resource_id.rsplit(':').next()?.parse().ok()?;
        // NB: The client may still have the ID of a style sheet of the page before.
        if resource_id != Self::resource_id_for_index(self.context.name(), index) {
            return None;
        }
        self.style_sheets.borrow().get(index).cloned()
    }
}

impl Actor for StyleSheetsActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "getText" => {
                let Some(resource_id) = reply.required::<&str>(&data, "resourceId") else {
                    return;
                };
                let Some(style_sheet) = self.style_sheet_for(resource_id) else {
                    reply.unknown_actor(resource_id);
                    return;
                };
                // FIXME: Use longString for large style sheets.
                self.tab
                    .retrieve_style_sheet_source(&style_sheet, reply.with(|text| json!({ "text": text })));
            }
            _ => reply.unrecognized(&kind),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::fake_host::{TAB, TestBench};
    use crate::host::HostRequest;
    use crate::reply::error;
    use crate::scope::Scope;

    #[test]
    fn the_text_of_a_style_sheet_goes_by_its_resource_id() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let actor = StyleSheetsActor::register(&client.context(), &client.inspected_tab(TAB));
        let name = actor.context.name();
        let sheet = |id: i64| json!({ "type": "StyleElement", "domElementUniqueId": id, "url": null, "ruleCount": 0 });
        let sheets: Vec<StyleSheetIdentifier> = serde_json::from_value(json!([sheet(1), sheet(2)])).unwrap();
        actor.set_style_sheets(sheets.clone());
        assert_eq!(actor.resource_id_for(&sheets[1]), Some(format!("{name}-stylesheet:1")));

        bench
            .host
            .set_answer(HostRequest::RetrieveStyleSheetSource, Ok(json!("p { }")));
        let get_text =
            |resource_id: Value| client.request(json!({ "to": name, "type": "getText", "resourceId": resource_id }));
        assert_eq!(
            get_text(json!(format!("{name}-stylesheet:1"))),
            json!({ "text": "p { }", "from": name })
        );
        assert_eq!(bench.host.take_requests()[0].2, sheet(2));

        for resource_id in [
            format!("{name}-stylesheet:2"),
            format!("{name}-stylesheet:-1"),
            format!("{name}-stylesheet:"),
            "another-stylesheet:1".to_owned(),
            "missing:99".to_owned(),
            String::new(),
        ] {
            assert_eq!(get_text(json!(resource_id))["error"], error::UNKNOWN_ACTOR);
        }
        assert_eq!(get_text(json!(1))["error"], error::MISSING_PARAMETER);
        assert!(bench.host.take_requests().is_empty());
    }
}
