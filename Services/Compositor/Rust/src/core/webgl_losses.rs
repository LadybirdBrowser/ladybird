/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::CompositorCore;
use crate::host::Timer;
use ak::time::Duration;
use libcompositing_rust::ipc_types::compositor_web_content_client::messages::DidLoseWebglContext;

const TIME_BETWEEN_CHECKS: Duration = Duration::from_seconds(1);

impl CompositorCore {
    /// Goes ahead of the answer to what the page asked of the context.
    pub(super) fn webgl_context_was_used(&self) {
        self.tell_of_lost_webgl_contexts();
        self.schedule_check_of_webgl_contexts();
    }

    pub(super) fn tell_of_lost_webgl_contexts(&self) {
        let lost_contexts = self.webgl_contexts().take_lost_contexts_to_tell(self.raster());
        for context in lost_contexts {
            self.host.post_to_web_content(
                context.client,
                DidLoseWebglContext {
                    canvas_id: context.canvas_id,
                },
            );
        }
    }

    fn schedule_check_of_webgl_contexts(&self) {
        if !self.check_of_webgl_contexts_is_scheduled.replace(true) {
            self.host.schedule(Timer::CheckOfWebGLContexts, TIME_BETWEEN_CHECKS);
        }
    }

    pub(super) fn check_webgl_contexts(&self) {
        self.check_of_webgl_contexts_is_scheduled.set(false);
        let have_to_be_checked_again = self.webgl_contexts().check_contexts_used_lately(self.raster());
        self.tell_of_lost_webgl_contexts();
        if have_to_be_checked_again {
            self.schedule_check_of_webgl_contexts();
        }
    }
}
