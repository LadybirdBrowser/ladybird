/*
 * Copyright (c) 2026, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::{Rc, Weak};

use libwebcommon_rust::json::Members;
use serde_json::{Value, json};

use super::blackboxing::parse_range;
use super::watcher::WatcherActor;
use crate::actor::{Actor, ActorContext};
use crate::host::InspectedTab;
use crate::host::debugger::{DebuggerBlackboxingOperation, DebuggerSourcePosition};
use crate::host::sources::{SourceContent, SourceDescription};
use crate::json::Object;
use crate::reply::{IntoObject, Reply, Request, missing_parameter_packet};

/// A script of the page.
pub struct SourceActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    watcher: Weak<WatcherActor>,
    source: SourceDescription,
}

impl SourceActor {
    pub fn register(
        parent: &Rc<ActorContext>,
        tab: &InspectedTab,
        watcher: Weak<WatcherActor>,
        source: SourceDescription,
    ) -> Rc<Self> {
        parent.register_child("source", |context| Self {
            context,
            tab: tab.clone(),
            watcher,
            source,
        })
    }

    pub fn source(&self) -> &SourceDescription {
        &self.source
    }

    fn url(&self) -> &str {
        self.source.url.as_deref().unwrap_or(&self.source.display_url)
    }

    pub fn serialize_source(&self) -> Object {
        let url = self.url();
        let is_blackboxed = self
            .watcher
            .upgrade()
            .is_some_and(|watcher| watcher.is_source_fully_blackboxed(url));
        let inner_window_id = self.tab.inner_window_id();
        let id = self.source.id;
        json!({
            "actor": self.context.name(),
            "extensionName": null,
            "url": url,
            "isBlackBoxed": is_blackboxed,
            "sourceMapBaseURL": url,
            "sourceMapURL": null,
            "introductionType": self.source.introduction_type,
            "isInlineSource": self.source.is_inline_source,
            "sourceStartLine": self.source.source_start_line,
            "sourceStartColumn": self.source.source_start_column,
            "sourceLength": self.source.source_length,
            "browsingContextID": self.tab.id(),
            "innerWindowId": inner_window_id,
            "resourceId": format!("source-{inner_window_id}-{}-{}", id.document_id, id.script_id),
        })
        .into_object()
    }

    fn update_blackboxing(&self, data: &Object, operation: DebuggerBlackboxingOperation, reply: Reply) {
        let mut ranges = Vec::new();
        if let Some(range) = data.member("range").filter(|range| !range.is_null()) {
            let Some(range) = range.as_object().and_then(parse_range) else {
                reply.send(missing_parameter_packet("range"));
                return;
            };
            ranges.push(range);
        }

        let watcher = self.watcher.upgrade();
        if let Some(watcher) = &watcher {
            watcher.update_debugger_blackboxing(self.url(), &ranges, operation);
        }
        match operation {
            DebuggerBlackboxingOperation::Blackbox => {
                let is_paused = watcher.is_some_and(|watcher| watcher.is_paused_in_source(self.source.id));
                reply.send(json!({ "pausedInSource": is_paused }));
            }
            DebuggerBlackboxingOperation::Unblackbox => reply.done(),
        }
    }
}

/// The lines of the positions, which are sorted.
fn breakable_lines(positions: &[DebuggerSourcePosition]) -> Vec<u32> {
    let mut lines: Vec<_> = positions.iter().map(|position| position.line).collect();
    lines.dedup();
    lines
}

/// The columns of the positions within the query, by their line.
fn compressed_positions(positions: &[DebuggerSourcePosition], query: &Object) -> Object {
    let bound = |name: &str, default: u32| {
        let bound = query.object(name);
        let coordinate = |name| bound.and_then(|bound| bound.integer(name)).unwrap_or(default);
        DebuggerSourcePosition {
            line: coordinate("line"),
            column: coordinate("column"),
        }
    };
    let range = bound("start", 0)..bound("end", u32::MAX);

    let mut columns_by_line = Object::new();
    for position in positions.iter().filter(|position| range.contains(position)) {
        let columns = columns_by_line
            .entry(position.line.to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(columns) = columns {
            columns.push(position.column.into());
        }
    }
    columns_by_line
}

impl Actor for SourceActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "source" => self.tab.retrieve_source(
                self.source.id,
                // Firefox's longstring protocol accepts a primitive string and wraps it in a SimpleStringFront on the
                // client side.
                reply.with(
                    |content: SourceContent| json!({ "source": content.text, "contentType": content.content_type }),
                ),
            ),
            "getBreakableLines" => self.tab.retrieve_debugger_source_positions(
                self.source.id,
                reply.with(|positions: Vec<_>| json!({ "lines": breakable_lines(&positions) })),
            ),
            "getBreakpointPositionsCompressed" => {
                let query = data.object("query").cloned().unwrap_or_default();
                self.tab.retrieve_debugger_source_positions(
                    self.source.id,
                    reply.with(
                        move |positions: Vec<_>| json!({ "positions": compressed_positions(&positions, &query) }),
                    ),
                );
            }
            // FIXME: Apply source pause points when choosing stepping locations.
            "setPausePoints" => reply.done(),
            "blackbox" => self.update_blackboxing(&data, DebuggerBlackboxingOperation::Blackbox, reply),
            "unblackbox" => self.update_blackboxing(&data, DebuggerBlackboxingOperation::Unblackbox, reply),
            _ => reply.unrecognized(&kind),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_host::{TAB, TestBench, TestClient};
    use crate::host::HostRequest;
    use crate::host::sources::SourceIdentifier;
    use crate::scope::Scope;

    fn register_source(client: &TestClient, url: Option<&str>) -> Rc<SourceActor> {
        let source = SourceDescription {
            id: SourceIdentifier {
                document_id: 5,
                script_id: 6,
            },
            url: url.map(str::to_owned),
            display_url: "https://example.com/".to_owned(),
            introduction_type: "scriptElement".to_owned(),
            content_type: "text/javascript".to_owned(),
            is_inline_source: url.is_none(),
            source_start_line: 3,
            source_start_column: 8,
            source_length: 20,
        };
        SourceActor::register(&client.context(), &client.inspected_tab(TAB), Weak::new(), source)
    }

    #[test]
    fn the_form_has_all_members_in_order() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let source = register_source(&client, None);
        assert_eq!(
            Value::from(source.serialize_source()).to_string(),
            format!(
                concat!(
                    r#"{{"actor":"{}","extensionName":null,"url":"https://example.com/","isBlackBoxed":false,"#,
                    r#""sourceMapBaseURL":"https://example.com/","sourceMapURL":null,"#,
                    r#""introductionType":"scriptElement","isInlineSource":true,"sourceStartLine":3,"#,
                    r#""sourceStartColumn":8,"sourceLength":20,"browsingContextID":1,"innerWindowId":1,"#,
                    r#""resourceId":"source-1-5-6"}}"#
                ),
                source.context().name()
            )
        );
        let source = register_source(&client, Some("https://example.com/a.js")).serialize_source();
        assert_eq!(source["url"], "https://example.com/a.js");
    }

    #[test]
    fn requests() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let source = register_source(&client, None);
        let name = source.context().name();
        let request = |packet: Value| {
            let mut packet = packet;
            packet["to"] = name.into();
            client.request(packet)
        };

        bench.host.set_answer(
            HostRequest::RetrieveSource,
            Ok(json!({ "contentType": "text/javascript", "text": "a()" })),
        );
        assert_eq!(
            request(json!({ "type": "source" })),
            json!({ "source": "a()", "contentType": "text/javascript", "from": name })
        );

        let positions =
            [(1, 2), (1, 12), (2, 4), (5, 1)].map(|(line, column)| json!({ "line": line, "column": column }));
        bench
            .host
            .set_answer(HostRequest::RetrieveDebuggerSourcePositions, Ok(json!(positions)));
        assert_eq!(
            request(json!({ "type": "getBreakableLines" }))["lines"],
            json!([1, 2, 5])
        );
        let compressed = |query: Value| {
            request(json!({ "type": "getBreakpointPositionsCompressed", "query": query }))["positions"].clone()
        };
        assert_eq!(compressed(Value::Null), json!({ "1": [2, 12], "2": [4], "5": [1] }));
        assert_eq!(
            compressed(json!({ "start": { "line": 1, "column": 10 }, "end": { "line": 5, "column": 1 } })),
            json!({ "1": [12], "2": [4] })
        );
        assert_eq!(
            compressed(json!({ "start": 1, "end": { "line": 1 } })),
            json!({ "1": [2, 12] })
        );

        assert_eq!(
            request(json!({ "type": "blackbox", "range": null })),
            json!({ "pausedInSource": false, "from": name })
        );
        assert_eq!(request(json!({ "type": "unblackbox" })), json!({ "from": name }));
        assert_eq!(
            request(json!({ "type": "blackbox", "range": [] }))["error"],
            "missingParameter"
        );
        assert_eq!(request(json!({ "type": "setPausePoints" })), json!({ "from": name }));
    }
}
