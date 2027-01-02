/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::rc::Rc;

use crate::actor::{Actor, ActorContext};
use crate::reply::Request;

/// A scope of a paused frame. The client is told all there is to it along with its name, so it has no requests.
pub struct EnvironmentActor {
    context: Rc<ActorContext>,
}

impl EnvironmentActor {
    pub fn register(parent: &Rc<ActorContext>) -> Rc<Self> {
        parent.register_child("environment", |context| Self { context })
    }
}

impl Actor for EnvironmentActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        request.reply.unrecognized(&request.kind);
    }
}
