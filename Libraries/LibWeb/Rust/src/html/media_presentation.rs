/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How a media element shows its playback: the video sink that holds its frames, whether that sink ticks, what its box
//! paints of them, whether it keeps the screen awake, and whether it counts as playing audio.

use core::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use ak::time::{Duration, MonotonicTime};
use libcompositing_rust::display_list::commands::VideoSinkHandle;
use libcompositing_rust::video_frame_hold::VideoFrameHold;
use libcompositing_rust::video_frame_presentation_page::PresentedFrame;
use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::{LoopBoundWeak, Timer};
use libgc_api::WeakImpl;
use libmedia_rust::video_sink_handle::VideoSinkHandle as MediaVideoSinkHandle;

use crate::compositor::active_video_sink::{ActiveVideoSink, VideoFrameCounts};
use crate::compositor::connection::CompositorConnection;
use crate::css::css_enums::visibility;
use crate::css::resolved_value::{has_committed_box, node_style};
use crate::css::style::dom_inputs::record_element_state_changed;
use crate::css::style::input_types::StateFact;
use crate::css::style::reaction_application::{DisplayListInvalidation, request_document_repaint};
use crate::css::style::scope_sheets::layout_node_arena_host;
use crate::dom::cssom_view::{host_of, layout_node};
use crate::dom::document::layout_is_up_to_date;
use crate::dom::entry_node::EntryNode;
use crate::dom::hooks::MediaStep;
use crate::dom::intersection_observation::intersection_observer_hooks;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::html::html_video_element::{
    self, VideoRepresentation, current_representation, has_video_frame_request_callbacks, is_shown_elsewhere,
    visual_clones, visual_source,
};
use crate::html::media::{
    HAVE_CURRENT_DATA, MEDIA_HAS_STARTED_PLAYBACK, MEDIA_HOLDS_SCREEN_WAKE_LOCK, MEDIA_IS_PLAYING_AUDIO,
    MediaElementState, media_core, playback_manager, step, weak_element, with_live_element,
};
use crate::html::media_controls;
use crate::html::media_data::ops;
use crate::painting::paint_changes::{poster_frame_paint_facts, set_video_paint_facts};
use crate::painting::replaced_paint_facts::{VideoFrameFacts, VideoPaintFacts};
use crate::stage::MainThread;

unsafe extern "C" {
    /// The connection of the page of the element to the compositor, or null where there is none or the navigable of the
    /// element's document is not composited.
    #[expect(improper_ctypes, reason = "C++ holds the connection opaque, by pointer")]
    fn web_html_media_element_compositor_connection(element: RawNodeRef) -> *const CompositorConnection;
    fn web_html_window_in_test_mode() -> bool;
    /// Counts one more or one fewer screen wake lock that the page of the document holds.
    fn web_dom_document_hold_screen_wake_lock(document: RawNodeRef, holds: bool);
}

/// A timer that runs its steps with a media element, unless that was collected.
pub(super) struct ElementTimer {
    pub(super) timer: Timer,
    _element: Rc<WeakImpl>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Repeats {
    No,
    Yes,
}

impl ElementTimer {
    pub(super) fn new(
        element: NodeRef,
        interval_in_milliseconds: i64,
        repeats: Repeats,
        steps: fn(&mut MainThread<'_>, NodeRef),
    ) -> Self {
        let element = Rc::new(weak_element(element));
        let event_loop = CoreEventLoop::current();
        let weak = LoopBoundWeak::new(event_loop.clone(), Rc::downgrade(&element));
        let interval = Duration::from_milliseconds(interval_in_milliseconds);
        let on_timeout = move || {
            if let Some(element) = weak.upgrade() {
                with_live_element(&element, steps);
            }
        };
        let timer = match repeats {
            Repeats::No => Timer::create_single_shot(event_loop, interval, on_timeout),
            Repeats::Yes => Timer::create_repeating(event_loop, interval, on_timeout),
        };
        Self {
            timer,
            _element: element,
        }
    }
}

/// What a media element keeps of the video sink that it shows, and of those it showed before.
#[derive(Default)]
pub(super) struct VideoSinkState {
    active: RefCell<Option<Rc<ActiveVideoSink>>>,
    /// Mirrors what the playback manager was last told. A freshly reserved sink is undecided, and leaves its input
    /// unstarted until the first decision.
    is_ticking: Cell<Option<bool>>,
    frame_was_recently_captured: Cell<bool>,
    capture_keepalive_timer: OnceCell<ElementTimer>,
    frame_counts_of_released_sinks: Cell<VideoFrameCounts>,
    frame_counts_at_last_load: Cell<VideoFrameCounts>,
}

fn state(element: &NodeRef) -> Option<&MediaElementState> {
    media_core(element).state.get()
}

fn active_video_sink(element: &NodeRef) -> Option<Rc<ActiveVideoSink>> {
    state(element)?.video_sink.active.borrow().clone()
}

fn is_video(element: NodeRef) -> bool {
    element.class_id() == NodeClassId::HTMLVideoElement
}

/// Has `element` show the video track of its playback manager with `track_identifier`.
pub(crate) fn attach_selected_video_track_sink(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    track_identifier: u64,
) {
    release_active_video_sink(main_thread, element);

    let playback_manager = playback_manager(main_thread, element).expect("the element has a playback manager");
    let handle = playback_manager.reserve_video_sink_handle(track_identifier);
    if is_video(element) {
        let weak = weak_element(element);
        playback_manager.set_video_resize_handler(
            handle,
            Some(Rc::new(move |size| {
                with_live_element(&weak, |main_thread, video| {
                    let dimensions = Some((size.width(), size.height()));
                    html_video_element::set_intrinsic_video_dimensions(main_thread, video, dimensions);
                });
            })),
        );
    }

    let state = &media_core(&element).state.ensure().video_sink;
    let sink = ActiveVideoSink::new(VideoSinkHandle(handle.value()));
    *state.active.borrow_mut() = Some(Rc::new(sink));
    state.is_ticking.set(None);
    if is_video(element) {
        (intersection_observer_hooks(main_thread).observe_a_video)(element.document().cell(), element.cell());
    }
    register_video_sink(main_thread, element);
    // NB: The input is not started until the sink's ticking state is decided, which a visible document does in the next
    //     rendering update.
    video_sink_ticking_inputs_changed(main_thread, element);
    push_video_paint_facts(main_thread, element);
}

/// Has the compositor present the frames of the video sink of `element`, if both are there.
pub(crate) fn register_video_sink(_: &mut MainThread<'_>, element: NodeRef) {
    let Some(sink) = active_video_sink(&element) else {
        return;
    };
    // NB: Without a compositor to hear of it, the sink is registered when one connects.
    // SAFETY: The element is live, and its page keeps the connection while this runs on the main thread.
    if let Some(connection) = unsafe { web_html_media_element_compositor_connection(element).as_ref() } {
        sink.register_with(connection.shared());
    }
}

pub(crate) fn unregister_video_sink(element: NodeRef) {
    if let Some(sink) = active_video_sink(&element) {
        sink.unregister();
    }
}

/// Lets go of the video sink that `element` shows, and answers whether there was one.
pub(crate) fn release_active_video_sink(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    let had_sink = take_active_video_sink(main_thread, element);
    if had_sink {
        push_video_paint_facts(main_thread, element);
    }
    had_sink
}

fn take_active_video_sink(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    let Some(state) = state(&element).map(|state| &state.video_sink) else {
        return false;
    };
    let frame_counts = video_frame_counts(element);
    let Some(sink) = state.active.take() else {
        return false;
    };
    state.frame_counts_of_released_sinks.set(frame_counts);
    if let Some(playback_manager) = playback_manager(main_thread, element) {
        playback_manager.disable_video_sink_by_handle(MediaVideoSinkHandle::new(sink.handle().0));
    }
    if is_video(element) {
        (intersection_observer_hooks(main_thread).unobserve_a_video)(element.document().cell(), element.cell());
    }
    true
}

/// Lets go of what `element` shows its playback with, as it is finalized.
pub(super) fn finalize(main_thread: &mut MainThread<'_>, element: NodeRef) {
    release_screen_wake_lock(element, element.document());
    take_active_video_sink(main_thread, element);
}

/// Has the new node document of `element` observe its video, and keep the screen awake for it, in place of
/// `old_document`.
pub(super) fn adopting_steps(main_thread: &mut MainThread<'_>, element: NodeRef, old_document: NodeRef) {
    if is_video(element) && active_video_sink(&element).is_some() {
        let hooks = intersection_observer_hooks(main_thread);
        (hooks.unobserve_a_video)(old_document.cell(), element.cell());
        (hooks.observe_a_video)(element.document().cell(), element.cell());
    }

    // NB: The new document may differ from the old one in visibility.
    update_screen_wake_lock(main_thread, element);
}

/// How many frames of its video tracks `element` has presented and dropped.
pub(crate) fn video_frame_counts(element: NodeRef) -> VideoFrameCounts {
    let Some(state) = state(&element).map(|state| &state.video_sink) else {
        return VideoFrameCounts::default();
    };
    let frame_counts = state.frame_counts_of_released_sinks.get();
    match active_video_sink(&element) {
        Some(sink) => frame_counts.plus(sink.frame_counts()),
        None => frame_counts,
    }
}

pub(crate) fn video_frame_counts_since_last_load(element: NodeRef) -> VideoFrameCounts {
    let at_last_load = state(&element).map(|state| state.video_sink.frame_counts_at_last_load.get());
    video_frame_counts(element).minus(at_last_load.unwrap_or_default())
}

/// https://w3c.github.io/media-playback-quality/#concepts
pub(super) fn reset_video_frame_counts(element: NodeRef) {
    // NB: The total and dropped video frame counts are "reset to 0 when the media element load algorithm is invoked".
    if let Some(state) = state(&element) {
        state
            .video_sink
            .frame_counts_at_last_load
            .set(video_frame_counts(element));
    }
}

/// Holds the frame that `video` presents for its video frame request callbacks, and answers it with the count of all
/// frames that the element has presented.
pub(crate) fn hold_presented_video_frame_for_callbacks(video: NodeRef) -> Option<PresentedFrame> {
    let presented_frame = active_video_sink(&video)?.hold_presented_frame_for_video_frame_callbacks()?;
    let of_released_sinks = state(&video)?.video_sink.frame_counts_of_released_sinks.get();
    Some(PresentedFrame {
        presented_frame_count: presented_frame
            .presented_frame_count
            .wrapping_add(of_released_sinks.presented),
        ..presented_frame
    })
}

pub(crate) fn release_presented_video_frame_held_for_callbacks(video: NodeRef) {
    if let Some(sink) = active_video_sink(&video) {
        sink.release_frame_held_for_video_frame_callbacks();
    }
}

/// The sink that `video` shows, if it shows one, with its frame ready to be captured.
fn sink_to_capture(main_thread: &mut MainThread<'_>, video: NodeRef) -> Option<Rc<ActiveVideoSink>> {
    const CAPTURE_KEEPALIVE_TIMEOUT_MS: i64 = 5000;
    const CAPTURE_CATCH_UP_LIMIT: Duration = Duration::from_milliseconds(500);

    let sink = active_video_sink(&video)?;
    let state = &state(&video)?.video_sink;
    state.frame_was_recently_captured.set(true);
    state
        .capture_keepalive_timer
        .get_or_init(|| {
            ElementTimer::new(
                video,
                CAPTURE_KEEPALIVE_TIMEOUT_MS,
                Repeats::No,
                |main_thread, video| {
                    if let Some(state) = self::state(&video) {
                        state.video_sink.frame_was_recently_captured.set(false);
                    }
                    video_sink_ticking_inputs_changed(main_thread, video);
                },
            )
        })
        .timer
        .restart();

    // NB: If the sink doesn't have an up-to-date frame, give it some time to catch up before capturing a stale or
    //     missing one instead. This blocks the main thread, so it must be bounded. After this initial wait, the
    //     sink will be kept ticking for a certain time, so subsequent captures won't block. Tests wait without a
    //     bound, so that a sink that never catches up times the test out rather than depending on load.
    if media_core(&video).ready_state.get() >= HAVE_CURRENT_DATA && !sink.frame_is_up_to_date() {
        sync_video_sink_ticking(main_thread, video, true);
        // SAFETY: The function reads a flag of the process.
        let in_test_mode = unsafe { web_html_window_in_test_mode() };
        sink.bring_frame_up_to_date((!in_test_mode).then(|| MonotonicTime::now() + CAPTURE_CATCH_UP_LIMIT));
    }
    Some(sink)
}

/// The frame that `video` shows, if it shows one.
pub(crate) fn capture_current_frame(main_thread: &mut MainThread<'_>, video: NodeRef) -> Option<Rc<VideoFrameHold>> {
    sink_to_capture(main_thread, video)?.capture_current_frame()
}

/// The frame that `video` shows, and the frame's time in the media, if it shows one.
pub(crate) fn capture_current_frame_and_media_time(
    main_thread: &mut MainThread<'_>,
    video: NodeRef,
) -> Option<(Rc<VideoFrameHold>, Duration)> {
    sink_to_capture(main_thread, video)?.capture_current_frame_and_media_time()
}

/// Whether the box of `element` paints in its document.
fn box_is_visible(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    let Some(host) = host_of(main_thread, element) else {
        return false;
    };
    let Some(node) = layout_node(main_thread, host, element) else {
        return false;
    };
    if !has_committed_box(host, node) {
        return false;
    }
    let style = node_style(host, node);
    style.visibility() == visibility::VISIBLE && style.effects().opacity != 0.0
}

/// Gives nothing if that depends on where a video is that no rendering update has observed yet.
fn video_sink_should_tick(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    document_was_laid_out: bool,
) -> Option<bool> {
    if state(&element)?.video_sink.frame_was_recently_captured.get() {
        return Some(true);
    }
    // Another element, such as one in a Picture-in-Picture window, shows the frames whatever happens to this one's box.
    if is_video(element) && is_shown_elsewhere(&element) {
        return Some(true);
    }
    if element.document().document_core().is_hidden() {
        return Some(false);
    }
    // NB: The rendering update runs the callbacks, which a hidden document does not get.
    if is_video(element) && has_video_frame_request_callbacks(element) {
        return Some(true);
    }
    // A document that the rendering update didn't lay out isn't rendered (one in a display: none iframe, e.g.), so
    // nothing of it is painted. Its layout isn't read either: A style update may be flying for it, which can make that
    // layout stale at any moment.
    if !document_was_laid_out || !box_is_visible(main_thread, element) {
        return Some(false);
    }
    // A video far enough outside the viewport isn't decoded, and resumes from the current time as it comes back.
    if is_video(element) {
        let hooks = intersection_observer_hooks(main_thread);
        return (hooks.video_is_near_the_viewport)(element.document().cell(), element.cell());
    }
    Some(true)
}

/// Decides whether the video sink of `element`, if any, ticks in a rendering update, which may have laid its document
/// out.
pub(crate) fn sync_video_sink_ticking(main_thread: &mut MainThread<'_>, element: NodeRef, document_was_laid_out: bool) {
    let Some(sink) = active_video_sink(&element) else {
        return;
    };

    // NB: A video attached beside a rendering update in flight is first observed by the next one. Its sink stays
    //     undecided until then, since the input of one that doesn't tick can end without being decoded.
    let Some(should_tick) = video_sink_should_tick(main_thread, element, document_was_laid_out) else {
        return;
    };
    let is_ticking = &media_core(&element).state.ensure().video_sink.is_ticking;
    if is_ticking.replace(Some(should_tick)) == Some(should_tick) {
        return;
    }

    if let Some(playback_manager) = playback_manager(main_thread, element) {
        playback_manager.set_video_sink_ticking(MediaVideoSinkHandle::new(sink.handle().0), should_tick);
    }
}

pub(crate) fn video_sink_is_ticking(element: NodeRef) -> bool {
    state(&element).is_some_and(|state| state.video_sink.is_ticking.get() == Some(true))
}

/// Visible documents re-evaluate sink ticking in a rendering update, once layout has settled. Hidden documents skip
/// that update, but decide without layout, so they re-evaluate right away.
pub(crate) fn video_sink_ticking_inputs_changed(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if element.document().document_core().is_hidden() {
        sync_video_sink_ticking(main_thread, element, true);
        return;
    }
    step(main_thread, element, MediaStep::RequestFrame);
}

/// Publishes what the box of `element` paints where it is a video, and those of the elements that show its frames.
pub(crate) fn push_video_paint_facts(main_thread: &mut MainThread<'_>, element: NodeRef) {
    for clone in visual_clones(&element) {
        if let Some(clone) = clone.get() {
            push_video_paint_facts(main_thread, clone);
        }
    }
    if !is_video(element) || !element.cpp_flags().has_layout_box() {
        return;
    }
    queue_video_paint_facts(main_thread, element);
    request_document_repaint(main_thread, element.document(), DisplayListInvalidation::PaintCommands);
}

fn queue_video_paint_facts(main_thread: &mut MainThread<'_>, video: NodeRef) {
    // NB: A node the style mirror has not named, or one of a document with no boxes, has no box.
    let Some(style_node) = video.style_node_id() else {
        return;
    };

    // An element that shows another element's frames paints whatever that element would.
    let source = visual_source(&video).unwrap_or(video);

    // https://w3c.github.io/picture-in-picture/#pip
    // It is RECOMMENDED that video frames are not rendered in the page and in the Picture-in-Picture window at the
    // same time but if they are, they MUST be kept in sync.
    let representation = if media_controls::is_picture_in_picture_element(video) {
        VideoRepresentation::TransparentBlack
    } else {
        current_representation(main_thread, source)
    };

    let facts =
        match representation {
            VideoRepresentation::FirstVideoFrame | VideoRepresentation::VideoFrame => {
                let dimensions = html_video_element::intrinsic_video_dimensions(source);
                VideoPaintFacts::VideoFrame(active_video_sink(&source).zip(dimensions).map(
                    |(sink, (width, height))| VideoFrameFacts {
                        src_width: width.cast_signed(),
                        src_height: height.cast_signed(),
                        sink_handle: sink.handle().0,
                    },
                ))
            }
            VideoRepresentation::PosterFrame => VideoPaintFacts::PosterFrame(poster_frame_paint_facts(source)),
            VideoRepresentation::TransparentBlack => VideoPaintFacts::TransparentBlack,
        };
    if let Some(host) = layout_node_arena_host(video.document(), false) {
        set_video_paint_facts(host, style_node, facts);
    }
}

fn should_hold_screen_wake_lock(element: NodeRef) -> bool {
    is_video(element)
        && media_core(&element).potentially_playing()
        && (ops().has_selected_video_track)(element.cell())
        && (ops().has_enabled_audio_track)(element.cell())
        && (!element.document().document_core().is_hidden() || media_controls::is_picture_in_picture_element(element))
}

/// Takes or releases the screen wake lock of `element` as it now needs.
pub(crate) fn update_screen_wake_lock(_: &mut MainThread<'_>, element: NodeRef) {
    if !should_hold_screen_wake_lock(element) {
        release_screen_wake_lock(element, element.document());
        return;
    }
    let core = media_core(&element);
    if !core.has(MEDIA_HOLDS_SCREEN_WAKE_LOCK) {
        core.set(MEDIA_HOLDS_SCREEN_WAKE_LOCK, true);
        // SAFETY: The document is live.
        unsafe { web_dom_document_hold_screen_wake_lock(element.document(), true) };
    }
}

/// Releases the screen wake lock of `element`, if it holds one, which the page of `document` counts.
pub(super) fn release_screen_wake_lock(element: NodeRef, document: NodeRef) {
    let core = media_core(&element);
    if core.has(MEDIA_HOLDS_SCREEN_WAKE_LOCK) {
        core.set(MEDIA_HOLDS_SCREEN_WAKE_LOCK, false);
        // SAFETY: The document is live.
        unsafe { web_dom_document_hold_screen_wake_lock(document, false) };
    }
}

/// Updates whether `element` counts as playing audio.
pub(crate) fn update_audio_play_state(_: &mut MainThread<'_>, element: NodeRef) {
    // AD-HOC: The element counts as playing audio for its document's timer exemption only while it can produce audible
    //         output.
    let core = media_core(&element);
    let is_playing_audio = core.has(MEDIA_HAS_STARTED_PLAYBACK)
        && core.effective_media_volume() > 0.0
        && (ops().has_enabled_audio_track)(element.cell());
    if core.has(MEDIA_IS_PLAYING_AUDIO) == is_playing_audio {
        return;
    }
    core.set(MEDIA_IS_PLAYING_AUDIO, is_playing_audio);
    (ops().audio_play_state_changed)(element.cell());
}

pub(super) fn document_visibility_changed(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let document = element.document();
    let sink_predicate_may_query_layout_node = document.document_core().is_hidden() || layout_is_up_to_date(document);
    if sink_predicate_may_query_layout_node {
        sync_video_sink_ticking(main_thread, element, true);
    }
    update_screen_wake_lock(main_thread, element);
}

/// Has `element`, a media element, follow that it became or no longer is the Picture-in-Picture element of its
/// document.
fn picture_in_picture_element_changed(main_thread: &mut MainThread<'_>, element: NodeRef) {
    media_controls::update(main_thread, element);
    // NB: A Picture-in-Picture video stays on screen while its document is hidden, so it may keep the screen awake.
    update_screen_wake_lock(main_thread, element);
    // Being the Picture-in-Picture element is part of a video's paint facts, apart from anything its controls change.
    push_video_paint_facts(main_thread, element);
}

/// Sets the Picture-in-Picture element of `document`, a video element, or none.
pub(crate) fn set_picture_in_picture_element(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    element: Option<NodeRef>,
) {
    let old_element = document.document_core().picture_in_picture_element();
    if old_element == element {
        return;
    }
    document.document_core().set_picture_in_picture_element(element);
    if let Some(old_element) = old_element {
        record_element_state_changed(old_element, StateFact::PictureInPicture, false);
    }
    if let Some(element) = element {
        record_element_state_changed(element, StateFact::PictureInPicture, true);
    }
    for changed_element in [old_element, element].into_iter().flatten() {
        picture_in_picture_element_changed(main_thread, changed_element);
    }
}

/// Has the new box of `video` paint what the element shows.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_video_element_queue_paint_facts(video: EntryNode<'_>) {
    let (mut main_thread, video) = video.enter();
    queue_video_paint_facts(&mut main_thread, video);
}
