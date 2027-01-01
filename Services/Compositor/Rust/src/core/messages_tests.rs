/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Sends a core the nesting and testing messages directly, also in the orders that two connections can bring about.

use super::CompositorCore;
use super::messages::{MessagesFromControl, MessagesFromWebContent};
use super::video_sinks::VideoSinks;
use crate::context_scene::tests::scene_fading_box_in_transparent_element;
use crate::host::{FfiCompositorCoreHost, FfiOverlayLabel, Host, PresentationId, WebContentClientId};
use crate::raster_host::{FfiRasterHost, NativeHandle, RasterHost};
use crate::resources::Resources;
use ak::time::MonotonicTime;
use libcompositing_rust::display_list::commands::CompositorContextId;
use libcompositing_rust::ipc_types::compositor_control_server::{self, messages::NestContext};
use libcompositing_rust::ipc_types::compositor_web_content_server::{
    self,
    messages::{DragImageForTesting, SetDelayBeforeDecodingStillImagesSmallerForTesting, SetParentContext},
};
use libcompositing_rust::scrolling::{
    DevicePixelPoint, KeyModifier, MouseButton, MouseEvent, MouseEventType, PointerInputData, ScrollGesturePhase,
    WheelDeltaPrecision,
};
use libcompositing_rust::visual_context::EffectNodeData;
use libcore_rust::test_support::ManuallyPumpedEventLoop;
use libgfx_rust::font::FontFacts;
use libipc_rust::transport_handle_ffi::FfiTransportHandle;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::Arc;

extern "C" fn worker_started() {}
unsafe extern "C" fn create_canvas_host(_: *mut c_void, _: u64) {}
unsafe extern "C" fn destroy_canvas_host(_: *mut c_void, _: u64) {}
unsafe extern "C" fn set_font_service(_: *mut c_void, _: FfiTransportHandle, _: NativeHandle, _: u64, _: u64) {}
unsafe extern "C" fn set_timer(_: *mut c_void, _: u64, _: i64) {}
unsafe extern "C" fn cancel_timer(_: *mut c_void, _: u64) {}
unsafe extern "C" fn destroy_timer(_: *mut c_void, _: u64) {}
unsafe extern "C" fn shape_overlay_label(
    _: *const FontFacts,
    _: f64,
    _: ak::Span<'_, u8>,
    _: *mut c_void,
    _: unsafe extern "C" fn(*mut c_void, *const FfiOverlayLabel<'_>),
) {
}

const PAGE_PROCESS: WebContentClientId = WebContentClientId(1);
const FRAME_PROCESS: WebContentClientId = WebContentClientId(2);

const PAGE: CompositorContextId = CompositorContextId(1);
const FRAME: CompositorContextId = CompositorContextId(2);
const FRAME_OF_PAGE_PROCESS: CompositorContextId = CompositorContextId(3);
const PAGE_OF_FRAME_PROCESS: CompositorContextId = CompositorContextId(4);
const GONE: CompositorContextId = CompositorContextId(99);

fn mouse_move() -> MouseEvent {
    MouseEvent {
        r#type: MouseEventType::MouseMove,
        position: DevicePixelPoint { x: 10, y: 10 },
        screen_position: DevicePixelPoint { x: 10, y: 10 },
        button: MouseButton::None,
        buttons: MouseButton::None,
        modifiers: KeyModifier::Mod_None,
        wheel_delta_x: 0.0,
        wheel_delta_y: 0.0,
        wheel_tick_120ths_x: 0.0,
        wheel_tick_120ths_y: 0.0,
        wheel_delta_precision: WheelDeltaPrecision::Discrete,
        scroll_gesture_phase: ScrollGesturePhase::None,
        click_count: 0,
        async_scroll_performed_default_action: false,
        id: 1,
        scrollbar_dragged_by_compositor: None,
        pointer_data: PointerInputData { properties: None },
        wheel_gesture_mark: None,
        locked_pointer_movement: None,
        ends_middle_button_scroll: false,
        ui_took_over_scroll_gesture: false,
    }
}

struct TestCore {
    core: *mut CompositorCore,
    _event_loop: Arc<ManuallyPumpedEventLoop>,
}

impl TestCore {
    fn new(answers_testing_messages: bool) -> Self {
        let event_loop = ManuallyPumpedEventLoop::create();
        let resources = Rc::new(Resources::default());
        let video_sinks = Rc::new(VideoSinks::default());
        // SAFETY: The entry points of the core's host do nothing, and those of its raster host aren't called by any
        // message the tests send.
        let (host, raster) = unsafe {
            (
                Host::new(
                    FfiCompositorCoreHost {
                        host: std::ptr::null_mut(),
                        worker_started,
                        create_canvas_host,
                        destroy_canvas_host,
                        set_font_service,
                        set_timer,
                        cancel_timer,
                        destroy_timer,
                        shape_overlay_label,
                    },
                    resources.clone(),
                ),
                RasterHost::new(FfiRasterHost::never_called(), video_sinks.clone(), resources),
            )
        };
        let core = CompositorCore::create(
            Rc::new(host),
            raster,
            video_sinks,
            event_loop.handle(),
            false,
            answers_testing_messages,
            false,
        );
        Self {
            core,
            _event_loop: event_loop,
        }
    }

    fn core(&mut self) -> &mut CompositorCore {
        // SAFETY: The core lives until this is dropped, and is borrowed through this alone.
        unsafe { &mut *self.core }
    }

    fn create_context(&mut self, context_id: CompositorContextId, owner: WebContentClientId) {
        self.core()
            .create_context(context_id, None, owner, MonotonicTime::default());
    }

    fn create_page_context(&mut self, context_id: CompositorContextId, owner: WebContentClientId) {
        self.core()
            .create_context(context_id, Some(context_id.0), owner, MonotonicTime::default());
    }

    fn from_process(&mut self, sender: WebContentClientId) -> MessagesFromWebContent<'_> {
        MessagesFromWebContent {
            core: self.core(),
            client_id: sender,
            now: MonotonicTime::default(),
        }
    }

    fn from_browser(&mut self) -> MessagesFromControl<'_> {
        MessagesFromControl {
            core: self.core(),
            now: MonotonicTime::default(),
        }
    }

    fn parent_of(&mut self, context_id: CompositorContextId) -> Option<CompositorContextId> {
        self.core()
            .context_if_present(context_id)
            .expect("context exists")
            .borrow()
            .parent_context_id()
    }
}

impl Drop for TestCore {
    fn drop(&mut self) {
        // SAFETY: The core was made by CompositorCore::create(), and nothing borrows it any more.
        drop(unsafe { Box::from_raw(self.core) });
    }
}

fn set_parent(context_id: CompositorContextId, parent_context_id: Option<CompositorContextId>) -> SetParentContext {
    SetParentContext {
        context_id,
        parent_context_id,
    }
}

fn nest(context_id: CompositorContextId, parent_context_id: Option<CompositorContextId>) -> NestContext {
    NestContext {
        context_id,
        parent_context_id,
    }
}

#[test]
fn a_process_cannot_nest_its_context_in_one_of_another_process() {
    use compositor_web_content_server::Handler;
    let mut test = TestCore::new(false);
    test.create_page_context(PAGE, PAGE_PROCESS);
    test.create_context(FRAME, FRAME_PROCESS);

    assert!(
        test.from_process(FRAME_PROCESS)
            .set_parent_context(set_parent(FRAME, Some(PAGE)))
            .is_err()
    );
    assert_eq!(test.parent_of(FRAME), None);
}

#[test]
fn a_process_nests_its_contexts_in_its_own() {
    use compositor_web_content_server::Handler;
    let mut test = TestCore::new(false);
    test.create_page_context(PAGE, PAGE_PROCESS);
    test.create_context(FRAME_OF_PAGE_PROCESS, PAGE_PROCESS);

    assert!(
        test.from_process(PAGE_PROCESS)
            .set_parent_context(set_parent(FRAME_OF_PAGE_PROCESS, Some(PAGE)))
            .is_ok()
    );
    assert_eq!(test.parent_of(FRAME_OF_PAGE_PROCESS), Some(PAGE));
}

#[test]
fn the_browser_nests_a_context_in_one_of_another_process() {
    use compositor_control_server::Handler as _;
    use compositor_web_content_server::Handler as _;
    let mut test = TestCore::new(false);
    test.create_page_context(PAGE, PAGE_PROCESS);
    test.create_context(FRAME, FRAME_PROCESS);

    assert!(test.from_browser().nest_context(nest(FRAME, Some(PAGE))).is_ok());
    assert_eq!(test.parent_of(FRAME), Some(PAGE));

    assert!(
        test.from_process(FRAME_PROCESS)
            .set_parent_context(set_parent(FRAME, None))
            .is_ok()
    );
    assert_eq!(test.parent_of(FRAME), Some(PAGE));
    assert!(test.from_browser().nest_context(nest(FRAME, None)).is_ok());
    assert_eq!(test.parent_of(FRAME), None);
}

#[test]
fn a_late_message_from_the_browser_leaves_a_parent_the_process_gave() {
    use compositor_control_server::Handler as _;
    use compositor_web_content_server::Handler as _;
    let mut test = TestCore::new(false);
    test.create_page_context(PAGE, PAGE_PROCESS);
    test.create_context(FRAME_OF_PAGE_PROCESS, PAGE_PROCESS);
    assert!(
        test.from_process(PAGE_PROCESS)
            .set_parent_context(set_parent(FRAME_OF_PAGE_PROCESS, Some(PAGE)))
            .is_ok()
    );

    assert!(
        test.from_browser()
            .nest_context(nest(FRAME_OF_PAGE_PROCESS, None))
            .is_ok()
    );
    assert_eq!(test.parent_of(FRAME_OF_PAGE_PROCESS), Some(PAGE));
}

#[test]
fn the_browser_nests_no_context_that_is_gone_or_presents_to_its_process() {
    use compositor_control_server::Handler;
    let mut test = TestCore::new(false);
    test.create_page_context(PAGE, PAGE_PROCESS);
    test.create_page_context(PAGE_OF_FRAME_PROCESS, FRAME_PROCESS);
    test.create_context(FRAME, FRAME_PROCESS);

    assert!(test.from_browser().nest_context(nest(GONE, Some(PAGE))).is_ok());
    assert!(
        test.from_browser()
            .nest_context(nest(PAGE_OF_FRAME_PROCESS, Some(PAGE)))
            .is_ok()
    );
    assert_eq!(test.parent_of(PAGE_OF_FRAME_PROCESS), None);
    assert!(test.from_browser().nest_context(nest(FRAME, Some(FRAME))).is_ok());
    assert_eq!(test.parent_of(FRAME), None);
    assert!(test.from_browser().nest_context(nest(FRAME, Some(PAGE))).is_ok());
    assert!(test.from_browser().nest_context(nest(FRAME, Some(GONE))).is_ok());
    assert_eq!(test.parent_of(FRAME), None);
}

#[test]
fn testing_messages_are_answered_only_when_testing() {
    use compositor_web_content_server::Handler;
    for answers_testing_messages in [false, true] {
        let mut test = TestCore::new(answers_testing_messages);
        test.create_page_context(PAGE, PAGE_PROCESS);
        let result = test
            .from_process(PAGE_PROCESS)
            .set_delay_before_decoding_still_images_smaller_for_testing(
                SetDelayBeforeDecodingStillImagesSmallerForTesting {
                    delay_in_milliseconds: None,
                },
            );
        assert_eq!(result.is_ok(), answers_testing_messages);
        let result = test
            .from_process(PAGE_PROCESS)
            .drag_image_for_testing(DragImageForTesting {
                context_id: PAGE,
                pixel: libgfx_rust::IntPoint { x: 0, y: 0 },
            });
        assert_eq!(result.is_ok(), answers_testing_messages);
    }
}

#[test]
fn every_testing_message_is_refused_when_not_testing() {
    use compositor_web_content_server::Handler;
    use compositor_web_content_server::messages::*;
    use libcompositing_rust::display_list::commands::{ImageFrameResourceId, UniqueNodeId};
    use libcompositing_rust::ipc_types::{Web_AsyncScrollNodeKind, Web_AsyncScrollNodeStableID};
    use libgfx_rust::FloatPoint;

    let mut test = TestCore::new(false);
    test.create_page_context(PAGE, PAGE_PROCESS);
    let mut process = test.from_process(PAGE_PROCESS);
    let image_id = ImageFrameResourceId(1);
    let origin = FloatPoint { x: 0.0, y: 0.0 };
    let refusals = [
        process
            .animated_image_state_for_testing(AnimatedImageStateForTesting { image_id })
            .is_err(),
        process
            .still_image_pixels_for_testing(StillImagePixelsForTesting { image_id })
            .is_err(),
        process
            .still_images_await_pixels_for_testing(StillImagesAwaitPixelsForTesting)
            .is_err(),
        process
            .discard_pixels_of_still_images_for_testing(DiscardPixelsOfStillImagesForTesting {
                includes_needed_pixels: false,
            })
            .is_err(),
        process
            .scroll_state_for_testing(ScrollStateForTesting {
                context_id: PAGE,
                stretched_scroller: Web_AsyncScrollNodeStableID {
                    node_id: UniqueNodeId(0),
                    kind: Web_AsyncScrollNodeKind::Viewport,
                    pseudo_element_type: 0,
                },
            })
            .is_err(),
        process.synchronize_for_testing(SynchronizeForTesting).is_err(),
        process
            .route_first_wheel_step_for_testing(RouteFirstWheelStepForTesting {
                context_id: PAGE,
                position: origin,
                delta_in_css_pixels: origin,
            })
            .is_err(),
        process
            .begin_input_trace_for_testing(BeginInputTraceForTesting { context_id: PAGE })
            .is_err(),
        process
            .clear_per_test_input_state_for_testing(ClearPerTestInputStateForTesting { context_id: PAGE })
            .is_err(),
        process
            .take_input_trace_for_testing(TakeInputTraceForTesting { context_id: PAGE })
            .is_err(),
    ];
    assert!(refusals.iter().all(|&refused| refused));
}

// No frame samples such an animation, and input that one context takes can be routed through the others of its page.
#[test]
fn a_mouse_event_samples_animations_in_transparent_elements_in_all_contexts_of_the_page() {
    use compositor_web_content_server::Handler as _;
    let mut test = TestCore::new(false);
    test.create_page_context(PAGE, PAGE_PROCESS);
    test.create_context(FRAME_OF_PAGE_PROCESS, PAGE_PROCESS);
    test.create_page_context(PAGE_OF_FRAME_PROCESS, FRAME_PROCESS);
    assert!(
        test.from_process(PAGE_PROCESS)
            .set_parent_context(set_parent(FRAME_OF_PAGE_PROCESS, Some(PAGE)))
            .is_ok()
    );
    let mut fading = None;
    for context_id in [PAGE, FRAME_OF_PAGE_PROCESS, PAGE_OF_FRAME_PROCESS] {
        let (scene, viewport_size, effect) = scene_fading_box_in_transparent_element();
        fading = Some(effect);
        let context = test.core().context_if_present(context_id).unwrap();
        context.borrow_mut().take_scene_for_testing(scene, viewport_size);
        context.borrow_mut().set_bound_presentation(Some(PresentationId(1)));
    }
    let fading = fading.unwrap();
    let mut opacities_after_mouse_event_at = |milliseconds: i64, context_id: CompositorContextId| {
        test.core().handle_and_dispatch_mouse_event(
            context_id,
            mouse_move(),
            MonotonicTime::from_nanoseconds(milliseconds * 1_000_000),
        );
        [PAGE, FRAME_OF_PAGE_PROCESS, PAGE_OF_FRAME_PROCESS].map(|context_id| {
            let context = test.core().context_if_present(context_id).unwrap();
            let tree = context.borrow_mut().sampled_visual_context_tree_for_testing();
            let EffectNodeData::Effects(effects) = &tree.effect_nodes[fading.0 as usize].data else {
                unreachable!();
            };
            effects.opacity
        })
    };
    let [page, frame, other_page] = opacities_after_mouse_event_at(250, PAGE);
    assert_eq!([page, frame], [0.75, 0.75]);
    assert_ne!(other_page, 0.75);
    assert_eq!(
        opacities_after_mouse_event_at(500, PAGE_OF_FRAME_PROCESS),
        [0.75, 0.75, 0.5]
    );
}
