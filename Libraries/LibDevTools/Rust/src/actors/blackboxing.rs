/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::{Rc, Weak};

use libwebcommon_rust::json::Members;
use serde_json::Value;

use super::watcher::WatcherActor;
use crate::actor::{Actor, ActorContext};
use crate::host::debugger::{DebuggerBlackboxRange, DebuggerBlackboxingOperation, DebuggerSourcePosition};
use crate::json::Object;
use crate::reply::{Reply, Request, missing_parameter_packet};

/// Makes the debugger pass over sources, or parts of them.
pub struct BlackboxingActor {
    context: Rc<ActorContext>,
    watcher: Weak<WatcherActor>,
}

impl BlackboxingActor {
    pub fn register(parent: &Rc<ActorContext>, watcher: Weak<WatcherActor>) -> Rc<Self> {
        parent.register_child("blackboxing", |context| Self { context, watcher })
    }

    fn update(&self, data: &Object, operation: DebuggerBlackboxingOperation, reply: Reply) {
        let Some(url) = reply.required::<&str>(data, "url") else {
            return;
        };
        let Some(ranges) = reply.required::<&Vec<Value>>(data, "range") else {
            return;
        };
        let ranges: Option<Vec<_>> = ranges.iter().map(|range| parse_range(range.as_object()?)).collect();
        let Some(ranges) = ranges else {
            reply.send(missing_parameter_packet("range"));
            return;
        };
        if let Some(watcher) = self.watcher.upgrade() {
            watcher.update_debugger_blackboxing(url, &ranges, operation);
        }
        reply.done();
    }
}

/// The range that the client gives as `{ start: { line, column }, end: { line, column } }`, unless it is reversed.
pub fn parse_range(range: &Object) -> Option<DebuggerBlackboxRange> {
    let position = |name| {
        let position = range.object(name)?;
        Some(DebuggerSourcePosition {
            line: position.integer("line")?,
            column: position.integer("column")?,
        })
    };
    let start = position("start")?;
    let end = position("end")?;
    (start <= end).then_some(DebuggerBlackboxRange { start, end })
}

impl Actor for BlackboxingActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "blackbox" => self.update(&data, DebuggerBlackboxingOperation::Blackbox, reply),
            "unblackbox" => self.update(&data, DebuggerBlackboxingOperation::Unblackbox, reply),
            _ => reply.unrecognized(&kind),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::fake_host::{TAB, TestBench};
    use crate::scope::Scope;

    #[test]
    fn ranges_have_to_be_complete_and_in_order() {
        let parse = |range: Value| parse_range(range.as_object().unwrap());
        let position = |line, column| DebuggerSourcePosition { line, column };
        assert_eq!(
            parse(json!({ "start": { "line": 2, "column": 4 }, "end": { "line": 5, "column": 1 } })),
            Some(DebuggerBlackboxRange {
                start: position(2, 4),
                end: position(5, 1)
            })
        );
        for range in [
            json!({ "start": { "line": 5, "column": 1 }, "end": { "line": 2, "column": 4 } }),
            json!({ "start": { "line": 2, "column": 5 }, "end": { "line": 2, "column": 4 } }),
            json!({ "start": { "line": 2, "column": 4 } }),
            json!({ "start": { "line": -1, "column": 4 }, "end": { "line": 2, "column": 4 } }),
            json!({ "start": 2, "end": 3 }),
        ] {
            assert_eq!(parse(range.clone()), None, "{range}");
        }
    }

    #[test]
    fn requests_are_checked() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let watcher = WatcherActor::register(&client.context(), &client.inspected_tab(TAB));
        let actor = BlackboxingActor::register(watcher.context(), Rc::downgrade(&watcher));
        let name = actor.context().name();
        let request = |url: Value, range: Value| {
            client.request(json!({ "to": name, "type": "blackbox", "url": url, "range": range }))
        };
        assert_eq!(request(json!("a.js"), json!([])), json!({ "from": name }));
        for (url, range) in [
            (json!(null), json!([])),
            (json!("a.js"), json!(null)),
            (json!("a.js"), json!([1])),
            (json!("a.js"), json!([{}])),
        ] {
            assert_eq!(request(url, range)["error"], "missingParameter");
        }
    }
}
