/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The remote layers that root contexts are shown in, which the window server of the presentation that made them shows
//! in views of their own, and the window resizes that hold what the window servers show until the presentation commits
//! them. A layer shows one of the contexts that belong to it, as a window shows one of its tabs.

use crate::host::PresentationId;
use crate::window_server::{RemoteLayer as WindowServerLayer, WindowServer};
use libcompositing_rust::display_list::commands::CompositorContextId;
use libcompositing_rust::ipc_types::compositor_control_server::messages::AwaitSynchronizedResizeFrameResponse;
use libcompositing_rust::ipc_types::{
    Compositing_RemoteLayerHostHandle, Compositing_RemoteLayerHostKind,
    Compositing_RemoteLayerWaitForFrame as RemoteLayerWaitForFrame,
};
use libgfx_rust::IntSize;
use libipc_rust::Reply;
use std::collections::HashMap;
use std::rc::Rc;

/// What a change of the layer a context belongs to does to how the context is presented.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerOfContextChange {
    Unchanged,
    /// The context belongs to a layer now, another one than before if it belonged to one, and renders its frames for
    /// the window server of that layer.
    Joined,
    /// The context belongs to no layer now, so its presentation shows its frames.
    Left,
}

/// What a layer does once it is told which of its contexts to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShownContextChange {
    Unchanged,
    /// The layer shows no context, and nothing.
    ShowsNothing,
    /// The layer shows the context once the context presents a frame. Until then it keeps the frame it shows, where
    /// it shows one, which is of a context it showed before, for as long as given.
    AwaitsFrameOfContext {
        keeps_frame_meanwhile: Option<RemoteLayerWaitForFrame>,
    },
}

/// What a layer has on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShownFrame {
    None,
    OfShownContext,
    /// Kept until the context that the layer shows presents a frame, so that the layer is not empty meanwhile, and
    /// only briefly where it is the frame of another tab.
    OfContextShownBefore(RemoteLayerWaitForFrame),
}

/// The layers that a presentation had, and the contexts that belonged to them.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DestroyedLayers {
    pub remote_layer_ids: Vec<u64>,
    pub contexts: Vec<CompositorContextId>,
}

/// The layer that a context belongs to, and the window server it is in.
#[derive(Clone)]
pub struct LayerOfContext {
    pub layer: Rc<dyn WindowServerLayer>,
    pub window_server: Rc<dyn WindowServer>,
}

pub struct RemoteLayer {
    presentation: PresentationId,
    layer: Rc<dyn WindowServerLayer>,
    window_server: Rc<dyn WindowServer>,
    shown_context: Option<CompositorContextId>,
    shown_frame: ShownFrame,
    fit_within: Option<IntSize>,
    // The size of the frame shown, where the page laid it out at that size.
    size_of_shown_frame_laid_out_by_page: Option<IntSize>,
}

impl RemoteLayer {
    pub fn shows_frame_of_shown_context(&self) -> bool {
        self.shown_frame == ShownFrame::OfShownContext
    }

    fn show_nothing(&mut self) {
        if self.shown_frame != ShownFrame::None {
            self.layer.show_nothing();
        }
        self.shown_frame = ShownFrame::None;
        self.size_of_shown_frame_laid_out_by_page = None;
    }

    pub fn layer_of_context(&self) -> LayerOfContext {
        LayerOfContext {
            layer: self.layer.clone(),
            window_server: self.window_server.clone(),
        }
    }

    pub fn presentation(&self) -> PresentationId {
        self.presentation
    }

    pub fn fit_within(&self) -> Option<IntSize> {
        self.fit_within
    }
}

struct SynchronizedResize {
    remote_layer_id: u64,
    token: u64,
    awaited_frame: Option<(IntSize, Reply<AwaitSynchronizedResizeFrameResponse>)>,
}

#[derive(Default)]
pub struct RemoteLayers {
    window_servers: HashMap<PresentationId, Rc<dyn WindowServer>>,
    layers: HashMap<u64, RemoteLayer>,
    layer_of_context: HashMap<CompositorContextId, u64>,
    synchronized_resizes: Vec<SynchronizedResize>,
    window_servers_holding_changes: Vec<Rc<dyn WindowServer>>,
}

fn no_host_handle() -> Compositing_RemoteLayerHostHandle {
    Compositing_RemoteLayerHostHandle {
        kind: Compositing_RemoteLayerHostKind::None,
        id: 0,
    }
}

impl RemoteLayers {
    /// Registers the presentation with its window server, which it has none of where frames reach the screen only
    /// through it.
    pub fn register_presentation(&mut self, presentation: PresentationId, window_server: Option<Rc<dyn WindowServer>>) {
        if let Some(window_server) = window_server {
            self.window_servers.insert(presentation, window_server);
        }
    }

    /// Destroys the layers of the presentation.
    pub fn unregister_presentation(&mut self, presentation: PresentationId) -> DestroyedLayers {
        let mut remote_layer_ids: Vec<u64> = self
            .layers
            .iter()
            .filter(|(_, layer)| layer.presentation == presentation)
            .map(|(&id, _)| id)
            .collect();
        remote_layer_ids.sort_unstable();
        let contexts = remote_layer_ids
            .iter()
            .flat_map(|&remote_layer_id| self.destroy_remote_layer(remote_layer_id))
            .collect();
        if let Some(window_server) = self.window_servers.remove(&presentation)
            && let Some(index) = self
                .window_servers_holding_changes
                .iter()
                .position(|holding| Rc::ptr_eq(holding, &window_server))
        {
            self.window_servers_holding_changes.remove(index);
            window_server.release_changes_held_off_screen();
        }
        DestroyedLayers {
            remote_layer_ids,
            contexts,
        }
    }

    /// The host handle that the presentation shows the layer by, whose kind is none where the presentation has no
    /// remote layers or the layer exists already.
    pub fn create_remote_layer(
        &mut self,
        presentation: PresentationId,
        remote_layer_id: u64,
    ) -> Compositing_RemoteLayerHostHandle {
        if self.layers.contains_key(&remote_layer_id) {
            return no_host_handle();
        }
        let Some(window_server) = self.window_servers.get(&presentation).cloned() else {
            return no_host_handle();
        };
        let Some(layer) = window_server.create_remote_layer() else {
            return no_host_handle();
        };
        let host_handle = layer.host_handle();
        self.layers.insert(
            remote_layer_id,
            RemoteLayer {
                presentation,
                layer,
                window_server,
                shown_context: None,
                shown_frame: ShownFrame::None,
                fit_within: None,
                size_of_shown_frame_laid_out_by_page: None,
            },
        );
        host_handle
    }

    /// Answers the contexts that belonged to the layer.
    pub fn destroy_remote_layer(&mut self, remote_layer_id: u64) -> Vec<CompositorContextId> {
        self.layers.remove(&remote_layer_id);
        let mut left: Vec<CompositorContextId> = self
            .layer_of_context
            .iter()
            .filter(|(_, layer_id)| **layer_id == remote_layer_id)
            .map(|(&context_id, _)| context_id)
            .collect();
        left.sort_unstable_by_key(|context_id| context_id.0);
        for context_id in &left {
            self.layer_of_context.remove(context_id);
        }
        let had_synchronized_resizes = !self.synchronized_resizes.is_empty();
        self.synchronized_resizes
            .retain(|resize| resize.remote_layer_id != remote_layer_id);
        if had_synchronized_resizes && self.synchronized_resizes.is_empty() {
            self.release_synchronized_resize_hold();
        }
        left
    }

    /// Makes the context belong to the layer, where `can_belong` lets it, or to none. A layer that the context leaves
    /// while it shows it shows nothing from then on, as whoever shows the context next shows its frames elsewhere.
    pub fn set_remote_layer_of_context(
        &mut self,
        context_id: CompositorContextId,
        remote_layer_id: Option<u64>,
        can_belong: impl FnOnce(CompositorContextId) -> bool,
    ) -> LayerOfContextChange {
        let remote_layer_id = remote_layer_id
            .filter(|remote_layer_id| self.layers.contains_key(remote_layer_id))
            .filter(|_| can_belong(context_id));
        if self.layer_of_context.get(&context_id).copied() == remote_layer_id {
            return LayerOfContextChange::Unchanged;
        }
        self.remove_context_from_its_layer(context_id);
        match remote_layer_id {
            Some(remote_layer_id) => {
                self.layer_of_context.insert(context_id, remote_layer_id);
                LayerOfContextChange::Joined
            }
            None => LayerOfContextChange::Left,
        }
    }

    /// Has the layer show the context instead of the one it showed. The layer keeps the frame it shows until the
    /// context presents one: for as long as that takes where `wait_for_frame` says so, and otherwise no longer than
    /// `stop_showing_frame_awaited_too_long` lets it. Without a context it shows nothing at once, and so it does with
    /// a context that does not belong to it, as the frames of that one are shown elsewhere.
    pub fn show_context_in_remote_layer(
        &mut self,
        remote_layer_id: u64,
        context_id: Option<CompositorContextId>,
        wait_for_frame: RemoteLayerWaitForFrame,
    ) -> ShownContextChange {
        let context_id =
            context_id.filter(|context_id| self.layer_of_context.get(context_id) == Some(&remote_layer_id));
        let Some(layer) = self.layers.get_mut(&remote_layer_id) else {
            return ShownContextChange::Unchanged;
        };
        let Some(context_id) = context_id else {
            // A layer without a context still shows the last frame of one that is gone.
            if layer.shown_context.is_none() && layer.shown_frame == ShownFrame::None {
                return ShownContextChange::Unchanged;
            }
            layer.shown_context = None;
            layer.show_nothing();
            return ShownContextChange::ShowsNothing;
        };
        if layer.shown_context == Some(context_id) {
            return ShownContextChange::Unchanged;
        }
        layer.shown_context = Some(context_id);
        layer.size_of_shown_frame_laid_out_by_page = None;
        let keeps_frame_meanwhile = match layer.shown_frame {
            ShownFrame::None => None,
            // The frame of another tab stays one, whichever page the tab that is shown now displays next.
            ShownFrame::OfContextShownBefore(RemoteLayerWaitForFrame::Briefly) => {
                Some(RemoteLayerWaitForFrame::Briefly)
            }
            ShownFrame::OfShownContext | ShownFrame::OfContextShownBefore(RemoteLayerWaitForFrame::UntilItComes) => {
                Some(wait_for_frame)
            }
        };
        if let Some(wait_for_frame) = keeps_frame_meanwhile {
            layer.shown_frame = ShownFrame::OfContextShownBefore(wait_for_frame);
        }
        ShownContextChange::AwaitsFrameOfContext { keeps_frame_meanwhile }
    }

    /// The layer showed the frame of another tab for as long as it may, so it shows nothing until the context it
    /// shows presents a frame. That context may be gone by now, with its page moving to another one.
    pub fn stop_showing_frame_awaited_too_long(&mut self, remote_layer_id: u64) {
        if let Some(layer) = self.layers.get_mut(&remote_layer_id)
            && layer.shown_frame == ShownFrame::OfContextShownBefore(RemoteLayerWaitForFrame::Briefly)
        {
            layer.show_nothing();
        }
    }

    /// The layer keeps the last frame of a context that is gone until another context is shown in it, as a page that
    /// another process takes over is replaced by a new context.
    pub fn context_destroyed(&mut self, context_id: CompositorContextId) {
        if let Some(remote_layer_id) = self.layer_of_context.remove(&context_id)
            && let Some(layer) = self.layers.get_mut(&remote_layer_id)
            && layer.shown_context == Some(context_id)
        {
            layer.shown_context = None;
            layer.size_of_shown_frame_laid_out_by_page = None;
            if layer.shown_frame == ShownFrame::OfShownContext {
                layer.shown_frame = ShownFrame::OfContextShownBefore(RemoteLayerWaitForFrame::UntilItComes);
            }
        }
    }

    /// The context no longer belongs to the layer it belonged to, as when the layer could not show its frame. The
    /// layer shows nothing from then on if it showed the context.
    pub fn remove_context_from_its_layer(&mut self, context_id: CompositorContextId) {
        if let Some(remote_layer_id) = self.layer_of_context.remove(&context_id)
            && let Some(layer) = self.layers.get_mut(&remote_layer_id)
            && layer.shown_context == Some(context_id)
        {
            layer.shown_context = None;
            layer.show_nothing();
        }
    }

    /// The layer that the context belongs to, whether or not the layer shows it.
    pub fn layer_of(&self, context_id: CompositorContextId) -> Option<&RemoteLayer> {
        self.layers.get(self.layer_of_context.get(&context_id)?)
    }

    pub fn layer_showing(&self, context_id: CompositorContextId) -> Option<&RemoteLayer> {
        self.layer_of(context_id)
            .filter(|layer| layer.shown_context == Some(context_id))
    }

    pub fn context_shown_in(&self, remote_layer_id: u64) -> Option<CompositorContextId> {
        self.layers.get(&remote_layer_id)?.shown_context
    }

    pub fn set_remote_layer_fit(&mut self, remote_layer_id: u64, fit_within: Option<IntSize>) {
        let Some(layer) = self.layers.get_mut(&remote_layer_id) else {
            return;
        };
        if layer.fit_within == fit_within {
            return;
        }
        layer.fit_within = fit_within;
        layer.layer.place_frame(fit_within);
    }

    /// Has every layer let go of what it stopped showing once the window server can no longer be reading it, and
    /// answers how soon to ask again, where a layer still holds some.
    pub fn release_content_window_server_let_go_of(&self) -> Option<std::time::Duration> {
        self.layers
            .values()
            .filter_map(|layer| layer.layer.release_content_window_server_let_go_of())
            .min()
    }

    pub fn is_holding_changes(&self) -> bool {
        !self.window_servers_holding_changes.is_empty()
    }

    pub fn begin_synchronized_resize(&mut self, remote_layer_id: u64, token: u64) {
        let Some(layer) = self.layers.get(&remote_layer_id) else {
            return;
        };
        if !self
            .window_servers_holding_changes
            .iter()
            .any(|holding| Rc::ptr_eq(holding, &layer.window_server))
        {
            self.window_servers_holding_changes.push(layer.window_server.clone());
            layer.window_server.hold_changes_on_screen();
        }
        self.synchronized_resizes.push(SynchronizedResize {
            remote_layer_id,
            token,
            awaited_frame: None,
        });
    }

    pub fn await_synchronized_resize_frame(
        &mut self,
        remote_layer_id: u64,
        token: u64,
        size: IntSize,
        reply: Reply<AwaitSynchronizedResizeFrameResponse>,
    ) {
        let Some(resize) = self
            .synchronized_resizes
            .iter_mut()
            .find(|resize| resize.remote_layer_id == remote_layer_id && resize.token == token)
        else {
            return;
        };
        if self.layers[&remote_layer_id].size_of_shown_frame_laid_out_by_page == Some(size) {
            reply.send(AwaitSynchronizedResizeFrameResponse);
        } else {
            resize.awaited_frame = Some((size, reply));
        }
    }

    pub fn commit_synchronized_resize(&mut self, remote_layer_id: u64, token: u64) -> bool {
        self.synchronized_resizes
            .retain(|resize| !(resize.remote_layer_id == remote_layer_id && resize.token == token));
        if self.synchronized_resizes.is_empty() {
            self.release_synchronized_resize_hold();
        }
        self.layers.contains_key(&remote_layer_id)
    }

    pub fn release_synchronized_resize_hold(&mut self) {
        self.synchronized_resizes.clear();
        for window_server in std::mem::take(&mut self.window_servers_holding_changes) {
            window_server.release_changes_held_off_screen();
        }
    }

    /// The layer that shows the context showed a frame of it, which the page laid out at the size it was painted at
    /// where `laid_out_by_page` says so.
    pub fn did_show_frame(&mut self, context_id: CompositorContextId, painted_size: IntSize, laid_out_by_page: bool) {
        let Some(remote_layer_id) = self.layer_of_context.get(&context_id).copied() else {
            return;
        };
        let Some(layer) = self
            .layers
            .get_mut(&remote_layer_id)
            .filter(|layer| layer.shown_context == Some(context_id))
        else {
            return;
        };
        layer.shown_frame = ShownFrame::OfShownContext;
        layer.size_of_shown_frame_laid_out_by_page = laid_out_by_page.then_some(painted_size);
        if laid_out_by_page {
            for resize in &mut self.synchronized_resizes {
                if resize.remote_layer_id == remote_layer_id
                    && let Some((_, reply)) = resize.awaited_frame.take_if(|(size, _)| *size == painted_size)
                {
                    reply.send(AwaitSynchronizedResizeFrameResponse);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster_host::FrameHandOff;
    use crate::window_server::{Frame, MediaToShow};
    use libcompositing_rust::display_list::layers::WindowServerCompositing;
    use libcompositing_rust::display_list::window_server_placement::WindowServerPlacement;
    use std::cell::{Cell, RefCell};

    #[derive(Default)]
    struct Recording {
        next_host_handle_id: Cell<u64>,
        holds: Cell<usize>,
        releases: Cell<usize>,
        placed: RefCell<Vec<Option<IntSize>>>,
        times_shown_nothing: Cell<usize>,
    }

    struct RecordingWindowServer(Rc<Recording>);

    struct RecordingLayer {
        recording: Rc<Recording>,
        host_handle_id: u64,
    }

    impl WindowServer for RecordingWindowServer {
        fn compositing(&self) -> WindowServerCompositing {
            WindowServerCompositing::default()
        }

        fn frame_hand_off(&self) -> FrameHandOff {
            FrameHandOff::OnceGpuWorkIsScheduled
        }

        fn create_remote_layer(&self) -> Option<Rc<dyn WindowServerLayer>> {
            let host_handle_id = self.0.next_host_handle_id.get() + 1;
            self.0.next_host_handle_id.set(host_handle_id);
            Some(Rc::new(RecordingLayer {
                recording: self.0.clone(),
                host_handle_id,
            }))
        }

        fn hold_changes_on_screen(&self) {
            self.0.holds.set(self.0.holds.get() + 1);
        }

        fn release_changes_held_off_screen(&self) {
            self.0.releases.set(self.0.releases.get() + 1);
        }
    }

    impl WindowServerLayer for RecordingLayer {
        fn host_handle(&self) -> Compositing_RemoteLayerHostHandle {
            Compositing_RemoteLayerHostHandle {
                kind: Compositing_RemoteLayerHostKind::CoreAnimationContext,
                id: self.host_handle_id,
            }
        }

        fn can_show(&self, _: &WindowServerPlacement, _: MediaToShow<'_>) -> bool {
            true
        }

        fn show_frame(&self, _: Frame) -> bool {
            true
        }

        fn place_frame(&self, fit_within: Option<IntSize>) {
            self.recording.placed.borrow_mut().push(fit_within);
        }

        fn show_nothing(&self) {
            self.recording
                .times_shown_nothing
                .set(self.recording.times_shown_nothing.get() + 1);
        }
    }

    const PRESENTATION: PresentationId = PresentationId(1);
    const CONTEXT: CompositorContextId = CompositorContextId(7);
    const OTHER_CONTEXT: CompositorContextId = CompositorContextId(8);
    const SIZE: IntSize = IntSize {
        width: 800,
        height: 600,
    };

    fn layers_with_one_layer(recording: &Rc<Recording>) -> RemoteLayers {
        let mut layers = RemoteLayers::default();
        layers.register_presentation(PRESENTATION, Some(Rc::new(RecordingWindowServer(recording.clone()))));
        let handle = layers.create_remote_layer(PRESENTATION, 1);
        assert_eq!(handle.id, 1);
        layers
    }

    #[test]
    fn a_layer_is_created_once_per_id() {
        let recording = Rc::new(Recording::default());
        let mut layers = layers_with_one_layer(&recording);
        assert_eq!(
            layers.create_remote_layer(PRESENTATION, 1).kind,
            Compositing_RemoteLayerHostKind::None
        );
        assert_eq!(
            layers.create_remote_layer(PresentationId(2), 2).kind,
            Compositing_RemoteLayerHostKind::None
        );
    }

    fn join(layers: &mut RemoteLayers, context_id: CompositorContextId, remote_layer_id: u64) -> LayerOfContextChange {
        layers.set_remote_layer_of_context(context_id, Some(remote_layer_id), |_| true)
    }

    const BRIEFLY: RemoteLayerWaitForFrame = RemoteLayerWaitForFrame::Briefly;
    const UNTIL_IT_COMES: RemoteLayerWaitForFrame = RemoteLayerWaitForFrame::UntilItComes;
    const AWAITS_FIRST_FRAME: ShownContextChange = ShownContextChange::AwaitsFrameOfContext {
        keeps_frame_meanwhile: None,
    };
    const KEEPS_FRAME_BRIEFLY: ShownContextChange = ShownContextChange::AwaitsFrameOfContext {
        keeps_frame_meanwhile: Some(BRIEFLY),
    };
    const KEEPS_FRAME_UNTIL_NEXT_COMES: ShownContextChange = ShownContextChange::AwaitsFrameOfContext {
        keeps_frame_meanwhile: Some(UNTIL_IT_COMES),
    };

    #[test]
    fn a_layer_shows_one_of_the_contexts_that_belong_to_it() {
        let recording = Rc::new(Recording::default());
        let mut layers = layers_with_one_layer(&recording);
        assert_eq!(join(&mut layers, CONTEXT, 1), LayerOfContextChange::Joined);
        assert_eq!(join(&mut layers, CONTEXT, 1), LayerOfContextChange::Unchanged);
        assert_eq!(join(&mut layers, OTHER_CONTEXT, 1), LayerOfContextChange::Joined);
        assert!(layers.layer_of(CONTEXT).is_some());
        assert!(layers.layer_showing(CONTEXT).is_none());

        assert_eq!(
            layers.show_context_in_remote_layer(1, Some(CONTEXT), BRIEFLY),
            AWAITS_FIRST_FRAME
        );
        assert_eq!(
            layers.show_context_in_remote_layer(1, Some(CONTEXT), BRIEFLY),
            ShownContextChange::Unchanged
        );
        assert!(layers.layer_showing(CONTEXT).is_some());

        assert_eq!(
            layers.show_context_in_remote_layer(1, Some(OTHER_CONTEXT), BRIEFLY),
            AWAITS_FIRST_FRAME
        );
        assert!(layers.layer_showing(CONTEXT).is_none());
        assert!(layers.layer_of(CONTEXT).is_some());
        assert!(layers.layer_showing(OTHER_CONTEXT).is_some());
    }

    #[test]
    fn a_layer_shows_the_frame_of_the_context_before_until_it_shows_one_of_its_own() {
        let recording = Rc::new(Recording::default());
        let mut layers = layers_with_one_layer(&recording);
        join(&mut layers, CONTEXT, 1);
        join(&mut layers, OTHER_CONTEXT, 1);
        layers.show_context_in_remote_layer(1, Some(CONTEXT), BRIEFLY);
        assert!(!layers.layer_showing(CONTEXT).unwrap().shows_frame_of_shown_context());
        layers.did_show_frame(CONTEXT, SIZE, true);
        assert!(layers.layer_showing(CONTEXT).unwrap().shows_frame_of_shown_context());

        assert_eq!(
            layers.show_context_in_remote_layer(1, Some(OTHER_CONTEXT), BRIEFLY),
            KEEPS_FRAME_BRIEFLY
        );
        assert!(
            !layers
                .layer_showing(OTHER_CONTEXT)
                .unwrap()
                .shows_frame_of_shown_context()
        );
        // A frame of the context that the layer no longer shows was not shown.
        layers.did_show_frame(CONTEXT, SIZE, true);
        assert!(
            !layers
                .layer_showing(OTHER_CONTEXT)
                .unwrap()
                .shows_frame_of_shown_context()
        );
        assert_eq!(recording.times_shown_nothing.get(), 0);
    }

    #[test]
    fn a_layer_stops_showing_the_frame_of_the_context_before_once_it_awaited_a_frame_too_long() {
        let recording = Rc::new(Recording::default());
        let mut layers = layers_with_one_layer(&recording);
        join(&mut layers, CONTEXT, 1);
        join(&mut layers, OTHER_CONTEXT, 1);
        layers.show_context_in_remote_layer(1, Some(CONTEXT), BRIEFLY);
        // A layer that shows nothing yet has nothing to stop showing.
        layers.stop_showing_frame_awaited_too_long(1);
        assert_eq!(recording.times_shown_nothing.get(), 0);
        layers.did_show_frame(CONTEXT, SIZE, true);
        // Nor does a layer that shows a frame of its context.
        layers.stop_showing_frame_awaited_too_long(1);
        assert_eq!(recording.times_shown_nothing.get(), 0);

        layers.show_context_in_remote_layer(1, Some(OTHER_CONTEXT), BRIEFLY);
        layers.stop_showing_frame_awaited_too_long(1);
        assert_eq!(recording.times_shown_nothing.get(), 1);
        layers.stop_showing_frame_awaited_too_long(1);
        assert_eq!(recording.times_shown_nothing.get(), 1);
        // The layer is empty, so the context it showed before has no frame in it to keep either.
        assert_eq!(
            layers.show_context_in_remote_layer(1, Some(CONTEXT), BRIEFLY),
            AWAITS_FIRST_FRAME
        );
    }

    #[test]
    fn a_layer_keeps_the_frame_of_the_page_before_in_the_same_tab_until_the_next_comes() {
        let recording = Rc::new(Recording::default());
        let mut layers = layers_with_one_layer(&recording);
        join(&mut layers, CONTEXT, 1);
        join(&mut layers, OTHER_CONTEXT, 1);
        layers.show_context_in_remote_layer(1, Some(CONTEXT), BRIEFLY);
        layers.did_show_frame(CONTEXT, SIZE, true);

        assert_eq!(
            layers.show_context_in_remote_layer(1, Some(OTHER_CONTEXT), UNTIL_IT_COMES),
            KEEPS_FRAME_UNTIL_NEXT_COMES
        );
        layers.stop_showing_frame_awaited_too_long(1);
        assert_eq!(recording.times_shown_nothing.get(), 0);
    }

    #[test]
    fn a_frame_of_another_tab_is_kept_briefly_whichever_page_the_shown_tab_displays_next() {
        const THIRD_CONTEXT: CompositorContextId = CompositorContextId(9);
        let recording = Rc::new(Recording::default());
        let mut layers = layers_with_one_layer(&recording);
        join(&mut layers, CONTEXT, 1);
        join(&mut layers, OTHER_CONTEXT, 1);
        join(&mut layers, THIRD_CONTEXT, 1);
        layers.show_context_in_remote_layer(1, Some(CONTEXT), BRIEFLY);
        layers.did_show_frame(CONTEXT, SIZE, true);

        // Another tab is selected, and another page comes to display it before its first page presented a frame.
        layers.show_context_in_remote_layer(1, Some(OTHER_CONTEXT), BRIEFLY);
        assert_eq!(
            layers.show_context_in_remote_layer(1, Some(THIRD_CONTEXT), UNTIL_IT_COMES),
            KEEPS_FRAME_BRIEFLY
        );
        layers.stop_showing_frame_awaited_too_long(1);
        assert_eq!(recording.times_shown_nothing.get(), 1);
    }

    #[test]
    fn the_frame_of_a_page_that_is_being_replaced_is_kept_briefly_once_another_tab_is_selected() {
        const THIRD_CONTEXT: CompositorContextId = CompositorContextId(9);
        let recording = Rc::new(Recording::default());
        let mut layers = layers_with_one_layer(&recording);
        join(&mut layers, CONTEXT, 1);
        join(&mut layers, OTHER_CONTEXT, 1);
        join(&mut layers, THIRD_CONTEXT, 1);
        layers.show_context_in_remote_layer(1, Some(CONTEXT), BRIEFLY);
        layers.did_show_frame(CONTEXT, SIZE, true);

        layers.show_context_in_remote_layer(1, Some(OTHER_CONTEXT), UNTIL_IT_COMES);
        assert_eq!(
            layers.show_context_in_remote_layer(1, Some(THIRD_CONTEXT), BRIEFLY),
            KEEPS_FRAME_BRIEFLY
        );
    }

    #[test]
    fn a_layer_without_a_context_to_show_shows_nothing() {
        let recording = Rc::new(Recording::default());
        let mut layers = layers_with_one_layer(&recording);
        join(&mut layers, CONTEXT, 1);
        layers.show_context_in_remote_layer(1, Some(CONTEXT), BRIEFLY);
        layers.did_show_frame(CONTEXT, SIZE, true);
        assert_eq!(
            layers.show_context_in_remote_layer(1, None, BRIEFLY),
            ShownContextChange::ShowsNothing
        );
        assert_eq!(recording.times_shown_nothing.get(), 1);
        assert!(layers.layer_of(CONTEXT).is_some());
    }

    #[test]
    fn a_layer_keeps_the_frame_of_a_context_that_is_gone_and_not_that_of_one_that_left() {
        let recording = Rc::new(Recording::default());
        let mut layers = layers_with_one_layer(&recording);
        join(&mut layers, CONTEXT, 1);
        join(&mut layers, OTHER_CONTEXT, 1);
        layers.show_context_in_remote_layer(1, Some(CONTEXT), BRIEFLY);
        layers.did_show_frame(CONTEXT, SIZE, true);
        layers.context_destroyed(CONTEXT);
        assert_eq!(recording.times_shown_nothing.get(), 0);
        assert_eq!(
            layers.show_context_in_remote_layer(1, Some(OTHER_CONTEXT), BRIEFLY),
            KEEPS_FRAME_BRIEFLY
        );
        layers.did_show_frame(OTHER_CONTEXT, SIZE, true);

        layers.set_remote_layer_of_context(OTHER_CONTEXT, None, |_| true);
        assert_eq!(recording.times_shown_nothing.get(), 1);
    }

    #[test]
    fn a_layer_told_to_show_nothing_lets_go_of_the_frame_of_a_context_that_is_gone() {
        let recording = Rc::new(Recording::default());
        let mut layers = layers_with_one_layer(&recording);
        join(&mut layers, CONTEXT, 1);
        layers.show_context_in_remote_layer(1, Some(CONTEXT), BRIEFLY);
        layers.did_show_frame(CONTEXT, SIZE, true);
        layers.context_destroyed(CONTEXT);
        assert_eq!(
            layers.show_context_in_remote_layer(1, None, BRIEFLY),
            ShownContextChange::ShowsNothing
        );
        assert_eq!(recording.times_shown_nothing.get(), 1);
        assert_eq!(
            layers.show_context_in_remote_layer(1, None, BRIEFLY),
            ShownContextChange::Unchanged
        );
    }

    #[test]
    fn a_frame_of_another_tab_goes_once_awaited_too_long_though_the_awaited_context_is_gone() {
        let recording = Rc::new(Recording::default());
        let mut layers = layers_with_one_layer(&recording);
        join(&mut layers, CONTEXT, 1);
        join(&mut layers, OTHER_CONTEXT, 1);
        layers.show_context_in_remote_layer(1, Some(CONTEXT), BRIEFLY);
        layers.did_show_frame(CONTEXT, SIZE, true);
        layers.show_context_in_remote_layer(1, Some(OTHER_CONTEXT), BRIEFLY);
        layers.context_destroyed(OTHER_CONTEXT);
        layers.stop_showing_frame_awaited_too_long(1);
        assert_eq!(recording.times_shown_nothing.get(), 1);
    }

    #[test]
    fn a_layer_told_to_show_a_context_that_left_it_shows_nothing() {
        let recording = Rc::new(Recording::default());
        let mut layers = layers_with_one_layer(&recording);
        join(&mut layers, CONTEXT, 1);
        join(&mut layers, OTHER_CONTEXT, 1);
        layers.show_context_in_remote_layer(1, Some(CONTEXT), BRIEFLY);
        layers.did_show_frame(CONTEXT, SIZE, true);
        layers.set_remote_layer_of_context(OTHER_CONTEXT, None, |_| true);
        assert_eq!(
            layers.show_context_in_remote_layer(1, Some(OTHER_CONTEXT), BRIEFLY),
            ShownContextChange::ShowsNothing
        );
        assert_eq!(recording.times_shown_nothing.get(), 1);
        assert!(layers.layer_showing(CONTEXT).is_none());
    }

    #[test]
    fn a_layer_shows_only_a_context_that_belongs_to_it() {
        let recording = Rc::new(Recording::default());
        let mut layers = layers_with_one_layer(&recording);
        layers.create_remote_layer(PRESENTATION, 2);
        join(&mut layers, CONTEXT, 1);
        assert_eq!(
            layers.show_context_in_remote_layer(2, Some(CONTEXT), BRIEFLY),
            ShownContextChange::Unchanged
        );
        assert!(layers.layer_showing(CONTEXT).is_none());
    }

    #[test]
    fn a_context_moves_between_layers() {
        let recording = Rc::new(Recording::default());
        let mut layers = layers_with_one_layer(&recording);
        layers.create_remote_layer(PRESENTATION, 2);
        join(&mut layers, CONTEXT, 1);
        layers.show_context_in_remote_layer(1, Some(CONTEXT), BRIEFLY);
        assert_eq!(join(&mut layers, CONTEXT, 2), LayerOfContextChange::Joined);
        assert_eq!(layers.layers[&1].shown_context, None);
        assert!(layers.layer_showing(CONTEXT).is_none());
        layers.show_context_in_remote_layer(2, Some(CONTEXT), BRIEFLY);
        assert!(layers.layer_showing(CONTEXT).is_some());
        assert_eq!(layers.destroy_remote_layer(2), vec![CONTEXT]);
        assert!(layers.layer_of(CONTEXT).is_none());
    }

    #[test]
    fn a_context_leaves_its_layer() {
        let recording = Rc::new(Recording::default());
        let mut layers = layers_with_one_layer(&recording);
        join(&mut layers, CONTEXT, 1);
        layers.show_context_in_remote_layer(1, Some(CONTEXT), BRIEFLY);
        assert_eq!(
            layers.set_remote_layer_of_context(CONTEXT, None, |_| true),
            LayerOfContextChange::Left
        );
        assert_eq!(
            layers.set_remote_layer_of_context(CONTEXT, None, |_| true),
            LayerOfContextChange::Unchanged
        );
        assert_eq!(layers.layers[&1].shown_context, None);
    }

    #[test]
    fn a_context_that_cannot_belong_to_a_layer_is_ignored() {
        let recording = Rc::new(Recording::default());
        let mut layers = layers_with_one_layer(&recording);
        assert_eq!(
            layers.set_remote_layer_of_context(CONTEXT, Some(1), |_| false),
            LayerOfContextChange::Unchanged
        );
        assert_eq!(
            layers.set_remote_layer_of_context(CONTEXT, Some(3), |_| true),
            LayerOfContextChange::Unchanged
        );
        assert!(layers.layer_of(CONTEXT).is_none());
    }

    #[test]
    fn a_resize_is_held_until_the_frame_of_its_size_is_shown_and_released_when_committed() {
        use libipc_rust::{Attachment, CancellationCallback, MessageHeader, ReplyPoster, ReplyTo};
        use std::sync::{Arc, mpsc};

        struct Replies(mpsc::Sender<MessageHeader>);
        impl ReplyPoster for Replies {
            fn post_reply(&self, bytes: Vec<u8>, _: Vec<Attachment>) {
                self.0.send(MessageHeader::read(&bytes).unwrap()).unwrap();
            }

            fn set_cancellation_callback(&self, _: u64, _: Option<CancellationCallback>) {}
        }

        let recording = Rc::new(Recording::default());
        let mut layers = layers_with_one_layer(&recording);
        join(&mut layers, CONTEXT, 1);
        layers.show_context_in_remote_layer(1, Some(CONTEXT), BRIEFLY);
        layers.begin_synchronized_resize(1, 5);
        assert!(layers.is_holding_changes());
        assert_eq!(recording.holds.get(), 1);

        let (sender, replies) = mpsc::channel();
        let poster: Arc<dyn ReplyPoster> = Arc::new(Replies(sender));
        let reply = Reply::new(ReplyTo::new(Arc::downgrade(&poster), 17));
        layers.await_synchronized_resize_frame(1, 5, SIZE, reply);
        assert!(replies.try_recv().is_err());
        layers.did_show_frame(CONTEXT, SIZE, false);
        assert!(replies.try_recv().is_err());
        layers.did_show_frame(CONTEXT, SIZE, true);
        assert_eq!(
            replies.try_recv().unwrap(),
            MessageHeader {
                request_id: 17,
                ..MessageHeader::of::<AwaitSynchronizedResizeFrameResponse>()
            }
        );
        layers.did_show_frame(CONTEXT, SIZE, true);
        assert!(replies.try_recv().is_err());
        assert!(layers.commit_synchronized_resize(1, 5));
        assert!(!layers.is_holding_changes());
        assert_eq!(recording.releases.get(), 1);
    }

    #[test]
    fn destroying_the_presentation_releases_what_its_window_server_holds() {
        let recording = Rc::new(Recording::default());
        let mut layers = layers_with_one_layer(&recording);
        join(&mut layers, CONTEXT, 1);
        layers.show_context_in_remote_layer(1, Some(CONTEXT), BRIEFLY);
        layers.begin_synchronized_resize(1, 5);
        assert_eq!(
            layers.unregister_presentation(PRESENTATION),
            DestroyedLayers {
                remote_layer_ids: vec![1],
                contexts: vec![CONTEXT],
            }
        );
        assert!(!layers.is_holding_changes());
        assert_eq!(recording.releases.get(), 1);
    }

    #[test]
    fn the_frame_is_placed_again_only_when_the_fit_changes() {
        let recording = Rc::new(Recording::default());
        let mut layers = layers_with_one_layer(&recording);
        layers.set_remote_layer_fit(1, Some(SIZE));
        layers.set_remote_layer_fit(1, Some(SIZE));
        assert_eq!(*recording.placed.borrow(), vec![Some(SIZE)]);
    }
}
