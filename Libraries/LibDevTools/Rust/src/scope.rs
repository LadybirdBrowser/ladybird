/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which tabs a session can reach, and when it has to stop.

use std::cell::Cell;

use crate::host::{Host, TargetProcess, ViewId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// A client outside of the browser, which can already do all that the user can.
    AllTabs,
    /// The developer tools of one tab. They show what the page of the tab says, so that page may come to control them.
    /// That must not give it more than the tab, and no page of the browser that the user takes the tab to.
    OneTab(ViewId),
}

impl Scope {
    pub fn includes(self, view: ViewId) -> bool {
        match self {
            Scope::AllTabs => true,
            Scope::OneTab(tab) => tab == view,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reach {
    Yes,
    No,
    /// The tab now shows a page of the browser that it did not show before.
    BecamePrivileged,
}

/// Compares what a tab shows now with what it showed when the session last reached it.
pub(crate) struct TargetWatch {
    scope: Scope,
    last_target: Cell<Option<TargetProcess>>,
}

impl TargetWatch {
    pub(crate) fn new(scope: Scope, host: &dyn Host) -> Self {
        let last_target = match scope {
            Scope::AllTabs => None,
            Scope::OneTab(view) => host.target_process(view),
        };
        Self {
            scope,
            last_target: Cell::new(last_target),
        }
    }

    pub(crate) fn scope(&self) -> Scope {
        self.scope
    }

    pub(crate) fn check(&self, view: ViewId, host: &dyn Host) -> Reach {
        if !self.scope.includes(view) {
            return Reach::No;
        }
        if self.scope == Scope::AllTabs {
            return Reach::Yes;
        }
        let Some(target) = host.target_process(view) else {
            return Reach::No;
        };
        if self.last_target.get() != Some(target) {
            if target.is_privileged {
                return Reach::BecamePrivileged;
            }
            self.last_target.set(Some(target));
        }
        Reach::Yes
    }
}
