/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libsnapshot_rust::Snapshot;

use crate::gc::visitor::{Trace, Visitor};
use crate::runtime::completion::Completion;
use crate::runtime::promise_capability::IntrinsicPromiseCapability;

// 27.6.3.1 AsyncGeneratorRequest Records, https://tc39.es/ecma262/#sec-asyncgeneratorrequest-records
#[derive(Clone, Copy, Snapshot)]
pub struct AsyncGeneratorRequest {
    #[snapshot("[[Completion]]")]
    pub completion: Completion, // [[Completion]]
    #[snapshot("[[Capability]]")]
    pub capability: IntrinsicPromiseCapability, // [[Capability]]
}

// SAFETY: Visits the completion's value and the capability, the only cells a request reaches.
unsafe impl Trace for AsyncGeneratorRequest {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.completion.trace(visitor);
        self.capability.trace(visitor);
    }
}
