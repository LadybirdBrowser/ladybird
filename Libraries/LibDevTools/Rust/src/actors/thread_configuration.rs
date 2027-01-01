/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::Cell;
use std::rc::Rc;

use libwebcommon_rust::json::Members;
use serde_json::json;

use crate::actor::{Actor, ActorContext};
use crate::host::InspectedTab;
use crate::host::debugger::DebuggerConfiguration;
use crate::json::Object;
use crate::reply::{IntoObject, Request};

/// When the debugger pauses, which stays the same for all pages that the tab navigates to.
pub struct ThreadConfigurationActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    configuration: Cell<DebuggerConfiguration>,
}

impl ThreadConfigurationActor {
    pub fn register(parent: &Rc<ActorContext>, tab: &InspectedTab) -> Rc<Self> {
        parent.register_child("thread-configuration", |context| Self {
            context,
            tab: tab.clone(),
            configuration: Cell::default(),
        })
    }

    pub fn serialize_configuration(&self) -> Object {
        json!({ "actor": self.context.name() }).into_object()
    }

    /// Configures the debugger of a page that the tab navigated to.
    pub fn reapply_configuration(&self) {
        self.tab.configure_debugger(self.configuration.get());
    }
}

impl Actor for ThreadConfigurationActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "updateConfiguration" => {
                let Some(changes) = reply.required::<&Object>(&data, "configuration") else {
                    return;
                };
                let old = self.configuration.get();
                let changed = |name, old| changes.bool(name).unwrap_or(old);
                self.configuration.set(DebuggerConfiguration {
                    ignore_caught_exceptions: changed("ignoreCaughtExceptions", old.ignore_caught_exceptions),
                    pause_on_exceptions: changed("pauseOnExceptions", old.pause_on_exceptions),
                    should_pause_on_debugger_statement: changed(
                        "shouldPauseOnDebuggerStatement",
                        old.should_pause_on_debugger_statement,
                    ),
                    skip_breakpoints: changed("skipBreakpoints", old.skip_breakpoints),
                });
                self.reapply_configuration();
                reply.done();
            }
            _ => reply.unrecognized(&kind),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_host::{TAB, TestBench};
    use crate::host::HostCall;
    use crate::scope::Scope;

    #[test]
    fn changes_add_up() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let actor = ThreadConfigurationActor::register(&client.context(), &client.inspected_tab(TAB));
        let name = actor.context().name();
        let update = |configuration| {
            client.request(json!({ "to": name, "type": "updateConfiguration", "configuration": configuration }))
        };
        bench.host.take_calls();
        assert_eq!(
            update(json!({ "pauseOnExceptions": true, "skipBreakpoints": true })),
            json!({ "from": name })
        );
        update(json!({ "skipBreakpoints": false, "ignoreCaughtExceptions": 1, "other": {} }));
        assert_eq!(update(json!(3))["error"], "missingParameter");
        actor.reapply_configuration();
        let configuration = |skip_breakpoints| {
            let configuration = json!({
                "ignoreCaughtExceptions": true,
                "pauseOnExceptions": true,
                "shouldPauseOnDebuggerStatement": true,
                "skipBreakpoints": skip_breakpoints,
            });
            (HostCall::ConfigureDebugger, TAB, configuration)
        };
        assert_eq!(
            bench.host.take_calls(),
            [configuration(true), configuration(false), configuration(false)]
        );
    }
}
