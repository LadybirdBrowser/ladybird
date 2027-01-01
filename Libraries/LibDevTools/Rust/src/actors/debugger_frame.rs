/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::{Rc, Weak};

use serde_json::{Value, json};

use super::environment::EnvironmentActor;
use super::thread::ThreadActor;
use crate::actor::{Actor, ActorContext};
use crate::host::debugger::{DebuggerEnvironment, DebuggerEnvironmentType, DebuggerFrame, DebuggerObjectScope};
use crate::json::Object;
use crate::reply::{IntoObject, Reply, Request};

/// The form of an environment holds that of the next outer one, and JSON that nests too deep overflows the stack.
const MAXIMUM_ENVIRONMENT_COUNT: usize = 100;

/// A frame of the stack of a paused page.
pub struct DebuggerFrameActor {
    context: Rc<ActorContext>,
    thread: Weak<ThreadActor>,
    frame: DebuggerFrame,
    source_actor: String,
    is_oldest: bool,
}

impl DebuggerFrameActor {
    pub fn register(
        parent: &Rc<ActorContext>,
        thread: Weak<ThreadActor>,
        frame: DebuggerFrame,
        source_actor: &str,
        is_oldest: bool,
    ) -> Rc<Self> {
        parent.register_child("debugger-frame", |context| Self {
            context,
            thread,
            frame,
            source_actor: source_actor.to_owned(),
            is_oldest,
        })
    }

    pub fn frame_id(&self) -> u64 {
        self.frame.id
    }

    pub fn serialize_frame(&self) -> Object {
        let serialize = |value| match self.thread.upgrade() {
            Some(thread) => thread.serialize_debugger_value(value, DebuggerObjectScope::Pause),
            None => json!({ "type": "undefined" }),
        };
        json!({
            "actor": self.context.name(),
            "type": "call",
            "state": "on-stack",
            "displayName": self.frame.display_name,
            "this": serialize(&self.frame.this_value),
            "arguments": self.frame.arguments.iter().map(serialize).collect::<Vec<_>>(),
            "where": {
                "actor": self.source_actor,
                "line": self.frame.location.line,
                "column": self.frame.location.column,
            },
            "oldest": self.is_oldest,
        })
        .into_object()
    }

    /// The thread, as long as it is paused in this frame.
    fn paused_thread(&self) -> Option<Rc<ThreadActor>> {
        self.thread.upgrade().filter(|thread| thread.holds_frame(self))
    }

    fn get_environment(self: Rc<Self>, reply: Reply) {
        let Some(thread) = self.paused_thread() else {
            reply.unknown_actor(self.context.name());
            return;
        };
        thread
            .tab()
            .retrieve_debugger_environments(self.frame.id, move |environments| {
                let Some(thread) = self.paused_thread() else {
                    reply.unknown_actor(self.context.name());
                    return;
                };
                match environments {
                    Ok(environments) if !environments.is_empty() => {
                        reply.send(self.serialize_environments(&thread, &environments));
                    }
                    _ => reply.wrong_state("The paused frame's environment is unavailable"),
                }
            });
    }

    /// The form of the innermost environment, in which the others are nested as the parent of each other.
    fn serialize_environments(&self, thread: &Rc<ThreadActor>, environments: &[DebuggerEnvironment]) -> Object {
        let mut outer_form = Object::new();
        for environment in environments.iter().take(MAXIMUM_ENVIRONMENT_COUNT).rev() {
            let mut form = serialize_environment(thread, environment);
            if !outer_form.is_empty() {
                form.insert("parent".to_owned(), outer_form.into());
            }
            let actor = EnvironmentActor::register(&self.context);
            form.insert("actor".to_owned(), actor.context().name().into());
            outer_form = form;
        }
        outer_form
    }
}

fn serialize_environment(thread: &Rc<ThreadActor>, environment: &DebuggerEnvironment) -> Object {
    let serialize = |value| thread.serialize_debugger_value(value, DebuggerObjectScope::Pause);
    let mut form = Object::new();
    let type_name = match environment.environment_type {
        DebuggerEnvironmentType::Block => "block",
        DebuggerEnvironmentType::Function => "function",
        DebuggerEnvironmentType::Object => "object",
    };
    form.insert("type".to_owned(), type_name.into());
    if let Some(name) = &environment.function_name {
        form.insert("function".to_owned(), json!({ "displayName": name }));
    }
    if let Some(object) = &environment.object {
        form.insert("object".to_owned(), serialize(object));
    }
    let variables: Object = environment
        .bindings
        .iter()
        .map(|binding| {
            let descriptor: Value = json!({
                "value": serialize(&binding.value),
                "configurable": false,
                "enumerable": true,
                "writable": binding.writable,
            });
            (binding.name.clone(), descriptor)
        })
        .collect();
    form.insert(
        "bindings".to_owned(),
        json!({ "arguments": [], "variables": variables }),
    );
    form
}

impl Actor for DebuggerFrameActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        match request.kind.as_str() {
            "getEnvironment" => self.get_environment(request.reply),
            _ => request.reply.unrecognized(&request.kind),
        }
    }
}
