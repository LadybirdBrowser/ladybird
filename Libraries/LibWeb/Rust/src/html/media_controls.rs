/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The controls that a media element shows in its user agent shadow tree: how they follow the state of the media, what
//! the input of the user on them does, and which events stay inside them.
//!
//! The controls live in the shadow tree of their host, and play the media of their media element. The two are one
//! element unless the host shows another element's media, as the player of a Picture-in-Picture window does.

use core::cell::{Cell, OnceCell, RefCell};
use core::ptr::NonNull;
use std::rc::Rc;

use ak::float_format::format_f64;
use ak::{Utf16FlyString, Utf16String};
use libcompositing_rust::ipc_types::Web_UIEvents_KeyCode as KeyCode;
use libgc_api::Trace;
use libmediaclient_rust::media_statistics::{MediaStatisticsRow, MediaStatisticsSection};

use crate::css::property_metadata::property_id;
use crate::dom::bindings::main_thread_and_node;
use crate::dom::bindings::{OnMainThread, may_run_script_and_node};
use crate::dom::cssom_view::bounding_client_rect_of;
use crate::dom::dispatch::{ListenerSteps, hooks as event_hooks, listen_for_events};
use crate::dom::element::{set_class, set_inline_style_property};
use crate::dom::element_factory::{CreatedElementName, create_html_element};
use crate::dom::entry_node::EntryNode;
use crate::dom::event::EventRef;
use crate::dom::fullscreen::{fullscreen_flag, toggle_fullscreen};
use crate::dom::hooks::{self, MediaStep};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::dom::pre_insert::append;
use crate::dom::queries::is_shadow_including_inclusive_descendant_of;
use crate::dom::remove::{remove, remove_all_children};
use crate::dom::shadow_root::{create_user_agent_shadow_root, remove_shadow_root};
use crate::dom::trace::fields_without_cells;
use crate::dom::weak_node::{NodeTimer, Repeats, WeakNode};
use crate::html::focus::focused_area;
use crate::html::html_video_element::{self, VideoRepresentation, visual_clones, visual_source};
use crate::html::input_shadow_tree::replace_all_text;
use crate::html::key_input::is_key;
use crate::html::media::{
    self, MEDIA_ENDED, MEDIA_MUTED, MEDIA_SEEKING, MEDIA_SHOWS_STATISTICS, buffered_ranges, current_time,
    has_content_attribute, media_core, seekable_range, set_muted, set_volume,
};
use crate::html::media_data::ops;
use crate::html::media_statistics;
use crate::html::window_hooks::request_animation_frame;
use crate::page;
use crate::selection::core::get_selection;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    /// Copies `text`, the statistics of `element`, to the clipboard. They are not the page's to read back, so the copy
    /// is not attributed to it.
    fn web_html_media_element_copy_statistics(element: RawNodeRef, text: ak::Span<'_, u8>);
}

mod tree;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slider {
    Timeline,
    Volume,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scrubbing {
    No,
    WhilePaused,
    WhilePlaying,
}

fields_without_cells!(Slider, Scrubbing);

/// The part of the media timeline that the timeline shows, in seconds.
#[derive(Clone, Copy)]
struct TimelineRange {
    start: f64,
    end: f64,
}

impl TimelineRange {
    fn span(self) -> f64 {
        self.end - self.start
    }

    fn time_at(self, progress: f64) -> f64 {
        self.start + (progress * self.span())
    }

    fn progress_at(self, time: f64) -> f64 {
        (time - self.start) / self.span()
    }
}

/// What the controls of a media element keep while they are there.
#[derive(Trace)]
pub(super) struct MediaControls {
    parts: tree::Parts,
    scrubbing_timeline: Cell<Scrubbing>,
    pending_scrub_seek_time: Cell<Option<f64>>,
    #[gc(untraced)]
    scrub_seek_preemption_timer: OnceCell<NodeTimer>,
    #[gc(untraced)]
    hover_timer: OnceCell<NodeTimer>,
    /// The slider that a pointer drags, wherever it moves, until it is released.
    dragged_slider: Cell<Option<Slider>>,
    hovering_controls: Cell<bool>,
    picture_in_picture_window_controls_in_use: Cell<bool>,
    control_bar_is_shown: Cell<bool>,
    last_timeline_progress: Cell<f64>,
    /// The time and the duration that the timestamp shows, in seconds.
    last_timestamp: Cell<Option<(i64, Option<i64>)>>,
    /// Where each of the buffered ranges in the timeline track starts, and how wide it is.
    #[gc(untraced)]
    buffered_ranges: RefCell<Vec<(f64, f64)>>,
    #[gc(untraced)]
    statistics: RefCell<Vec<MediaStatisticsSection>>,
    statistics_refresh_is_held_for_selection: Cell<bool>,
}

impl MediaControls {
    fn new() -> Self {
        Self {
            parts: tree::Parts::default(),
            scrubbing_timeline: Cell::new(Scrubbing::No),
            pending_scrub_seek_time: Cell::new(None),
            scrub_seek_preemption_timer: OnceCell::new(),
            hover_timer: OnceCell::new(),
            dragged_slider: Cell::new(None),
            hovering_controls: Cell::new(false),
            picture_in_picture_window_controls_in_use: Cell::new(false),
            control_bar_is_shown: Cell::new(false),
            last_timeline_progress: Cell::new(0.0),
            last_timestamp: Cell::new(None),
            buffered_ranges: RefCell::default(),
            statistics: RefCell::default(),
            statistics_refresh_is_held_for_selection: Cell::new(false),
        }
    }
}

/// The controls of a media element, and the elements they are for.
struct Controls {
    host: NodeRef,
    media_element: NodeRef,
    state: Rc<MediaControls>,
}

/// The element whose media the controls of `host` play.
fn media_element_for_controls_of(host: NodeRef) -> NodeRef {
    if host.class_id() != NodeClassId::HTMLVideoElement {
        return host;
    }
    visual_source(&host).unwrap_or(host)
}

/// The controls that `host` shows, if any.
fn controls_of(host: NodeRef) -> Option<Controls> {
    let state = media_core(&host).state.get()?.controls.borrow().clone()?;
    Some(Controls {
        host,
        media_element: media_element_for_controls_of(host),
        state,
    })
}

/// Runs `steps` with each of the controls that play the media of `media_element`: its own, and those of the elements
/// that show its frames.
fn for_each_controls_of_media(media_element: NodeRef, mut steps: impl FnMut(&Controls)) {
    let clones = visual_clones(&media_element);
    for host in core::iter::once(media_element).chain(clones.iter().filter_map(|clone| clone.get())) {
        if let Some(controls) = controls_of(host).filter(|controls| controls.media_element == media_element) {
            steps(&controls);
        }
    }
}

/// Whether the user agent shows a user interface for `element`.
/// https://html.spec.whatwg.org/multipage/media.html#attr-media-controls
fn should_expose_user_interface(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    // If the attribute is present, or if scripting is disabled for the media element, then the user agent should
    // expose a user interface to the user.
    has_content_attribute(main_thread, element, ak::fly_string_raw!("controls"))
        || hooks::scripting_is_disabled(main_thread, element)
}

pub(crate) fn is_picture_in_picture_element(element: NodeRef) -> bool {
    element.document().document_core().picture_in_picture_element() == Some(element)
}

fn shows_statistics(host: NodeRef) -> bool {
    media_core(&host).has(MEDIA_SHOWS_STATISTICS)
}

/// Creates, updates or removes the controls of `host`, as it now needs.
pub(super) fn update(main_thread: &mut MayRunScript<'_>, host: NodeRef) {
    // The controls also show the Picture-in-Picture placeholder and the statistics overlay, so they exist while any of
    // them is shown.
    if !should_expose_user_interface(main_thread, host)
        && !is_picture_in_picture_element(host)
        && !shows_statistics(host)
    {
        remove_controls(main_thread, host);
        return;
    }
    match controls_of(host) {
        Some(controls) => controls.update_visibility(main_thread),
        None => create_controls(main_thread, host),
    }
}

/// Makes the controls of `host`, if it has some, anew, as they are for another media element from now on.
pub(super) fn media_element_changed(main_thread: &mut MayRunScript<'_>, host: NodeRef) {
    if remove_controls(main_thread, host) {
        update(main_thread, host);
    }
}

fn remove_controls(main_thread: &mut MayRunScript<'_>, host: NodeRef) -> bool {
    let Some(controls) = controls_of(host) else {
        return false;
    };
    if let Some(state) = media_core(&host).state.get() {
        state.controls.take();
    }
    controls.state.parts.clear();
    remove_shadow_root(main_thread, host);
    update_debug_info_reports(main_thread, controls.media_element);
    true
}

fn create_controls(main_thread: &mut MayRunScript<'_>, host: NodeRef) {
    let is_video = host.class_id() == NodeClassId::HTMLVideoElement;
    let shadow_root = create_user_agent_shadow_root(main_thread, host, false);

    let state = Rc::new(MediaControls::new());
    media_core(&host).state.ensure().controls.replace(Some(state.clone()));
    let controls = Controls {
        host,
        media_element: media_element_for_controls_of(host),
        state,
    };

    let is_player = controls.is_picture_in_picture_player();
    let parts = &controls.state.parts;
    // SAFETY: The host traces the controls, and remove_controls clears the parts before removing the shadow root.
    unsafe { parts.build(main_thread, shadow_root, is_video, is_player) };
    let container = parts.container();
    let class = if is_video {
        ak::fly_string!("video")
    } else {
        ak::fly_string!("audio")
    };
    set_class(main_thread, container, &class, true);
    if is_player {
        set_class(
            main_thread,
            container,
            &Utf16FlyString::from_utf8("picture-in-picture-player"),
            true,
        );
    }

    controls.update_play_pause_icon(main_thread);
    controls.update_volume_and_mute_indicator(main_thread);
    controls.update_fullscreen_icon(main_thread);
    controls.update_visibility(main_thread);
    controls.show(main_thread);
    controls.listen_for_input(main_thread);
}

/// Has the controls that play the media of `media_element` follow an event of the type `event_type`, the raw word of an
/// interned string, that is fired at it.
pub(super) fn follow_media_event(main_thread: &mut MayRunScript<'_>, media_element: NodeRef, event_type: usize) {
    for_each_controls_of_media(media_element, |controls| match event_type {
        ak::fly_string_raw!("play") | ak::fly_string_raw!("pause") => {
            controls.update_play_pause_icon(main_thread);
            controls.update_placeholder_visibility(main_thread);
        }
        ak::fly_string_raw!("playing") => {
            controls.update_play_pause_icon(main_thread);
            controls.update_placeholder_visibility(main_thread);
            controls.request_timeline_update(main_thread);
        }
        ak::fly_string_raw!("seeked") => {
            controls.update_placeholder_visibility(main_thread);
            if controls.state.scrubbing_timeline.get() != Scrubbing::No {
                controls.submit_pending_scrub_seek(main_thread);
            }
        }
        ak::fly_string_raw!("timeupdate") | ak::fly_string_raw!("durationchange") => {
            controls.update_timeline(main_thread);
            controls.update_timestamp(main_thread);
        }
        ak::fly_string_raw!("progress") => controls.update_timeline(main_thread),
        ak::fly_string_raw!("volumechange") => controls.update_volume_and_mute_indicator(main_thread),
        ak::fly_string_raw!("loadedmetadata") => {
            controls.update_timestamp(main_thread);
            controls.update_volume_and_mute_indicator(main_thread);
        }
        ak::fly_string_raw!("emptied") => {
            controls.update_placeholder_visibility(main_thread);
            controls.update_timeline(main_thread);
            controls.update_timestamp(main_thread);
            controls.update_volume_and_mute_indicator(main_thread);
            media::clear_latest_playback_debug_info(main_thread, media_element);
            controls.refresh_statistics(main_thread);
        }
        ak::fly_string_raw!("loadstart")
        | ak::fly_string_raw!("suspend")
        | ak::fly_string_raw!("abort")
        | ak::fly_string_raw!("error")
        | ak::fly_string_raw!("ratechange") => controls.refresh_statistics(main_thread),
        _ => {}
    });
}

// No event announces a change of the seekable ranges alone.
pub(super) fn seekable_ranges_changed(main_thread: &mut MayRunScript<'_>, media_element: NodeRef) {
    for_each_controls_of_media(media_element, |controls| controls.update_timeline(main_thread));
}

/// Follows a change of what the volume controls of `media_element` show that no event of the element announces: its
/// audio tracks, or its muted content attribute while the muted state is "default".
pub(crate) fn volume_state_changed(main_thread: &mut MayRunScript<'_>, media_element: NodeRef) {
    for_each_controls_of_media(media_element, |controls| {
        controls.update_volume_and_mute_indicator(main_thread);
    });
}

pub(crate) fn fullscreen_flag_changed(main_thread: &mut MayRunScript<'_>, host: NodeRef) {
    if let Some(controls) = controls_of(host) {
        controls.update_fullscreen_icon(main_thread);
    }
}

/// Has the playback manager of `media_element` report how it decodes and plays the media while some controls show that.
pub(super) fn update_debug_info_reports(main_thread: &mut MainThread<'_>, media_element: NodeRef) {
    let mut reports = false;
    for_each_controls_of_media(media_element, |controls| reports |= shows_statistics(controls.host));
    media::report_playback_debug_info(main_thread, media_element, reports);
}

pub(super) fn debug_info_reported(main_thread: &mut MayRunScript<'_>, media_element: NodeRef) {
    let mut is_shown = false;
    for_each_controls_of_media(media_element, |controls| {
        is_shown |= shows_statistics(controls.host);
        controls.refresh_statistics(main_thread);
    });
    // NB: The player that showed the statistics was collected.
    if !is_shown {
        update_debug_info_reports(main_thread, media_element);
    }
}

/// The text for the time `time` in seconds, with at least `minute_digits` digits for the minutes, or for the hours
/// where it has some.
fn digital_time(time: i64, minute_digits: usize) -> String {
    let (hours, minutes, seconds) = (time / 3600, time % 3600 / 60, time % 60);
    if hours > 0 {
        return format!("{hours:0minute_digits$}:{minutes:02}:{seconds:02}");
    }
    format!("{minutes:0minute_digits$}:{seconds:02}")
}

/// Where `viewport_x` is along `element`, from 0 to 1.
fn progress_along_element(main_thread: &mut MayRunScript<'_>, element: NodeRef, viewport_x: f64) -> Option<f64> {
    let rect = bounding_client_rect_of(main_thread, element);
    let (left, width) = (rect.x.to_double(), rect.width.to_double());
    (width > 0.0).then(|| ((viewport_x - left) / width).clamp(0.0, 1.0))
}

fn set_length_percentage(main_thread: &mut MayRunScript<'_>, element: NodeRef, property: u16, fraction: f64) {
    let value = Utf16String::from_utf8(&format!("{}%", format_f64(fraction * 100.0)));
    set_inline_style_property(main_thread, element, property, Some(&value));
}

/// A new div element with the class `class`, as the last child of `parent`.
fn append_div(main_thread: &mut MayRunScript<'_>, parent: NodeRef, class: &str) -> NodeRef {
    let element = create_html_element(main_thread, parent.document(), CreatedElementName::Div);
    set_class(main_thread, element, &Utf16FlyString::from_utf8(class), true);
    append(main_thread, parent, element);
    element
}

impl Controls {
    fn slider_element(&self, slider: Slider) -> NodeRef {
        match slider {
            Slider::Timeline => self.state.parts.timeline(),
            Slider::Volume => self.state.parts.volume_area(),
        }
    }

    fn is_picture_in_picture_player(&self) -> bool {
        self.host != self.media_element
    }

    fn update_visibility(&self, main_thread: &mut MayRunScript<'_>) {
        let hidden = !should_expose_user_interface(main_thread, self.host);
        let container = self.state.parts.container();
        set_class(
            main_thread,
            container,
            &Utf16FlyString::from_utf8("controls-hidden"),
            hidden,
        );
        set_class(
            main_thread,
            container,
            &Utf16FlyString::from_utf8("picture-in-picture"),
            is_picture_in_picture_element(self.host),
        );
        self.update_placeholder_visibility(main_thread);
        self.update_statistics_visibility(main_thread);

        self.update_timeline(main_thread);
        self.update_timestamp(main_thread);
        self.request_timeline_update(main_thread);
    }

    fn listen_for_input(&self, main_thread: &mut MainThread<'_>) {
        let parts = &self.state.parts;
        let mut listen = |target: NodeRef, event_types: &[Utf16FlyString]| {
            for event_type in event_types {
                listen_for_events(
                    main_thread,
                    target,
                    event_type.clone(),
                    self.host,
                    ListenerSteps(handle_event),
                );
            }
        };

        // Keys pressed on the controls stay inside the shadow tree. See keep_events().
        listen(parts.container(), &[ak::fly_string!("keydown")]);
        listen(parts.play_button(), &[ak::fly_string!("click")]);
        listen(parts.mute_button(), &[ak::fly_string!("click")]);
        for button in [
            parts.exit_picture_in_picture_button(),
            parts.fullscreen_button(),
            parts.statistics_copy_button(),
            parts.statistics_close_button(),
        ]
        .into_iter()
        .flatten()
        {
            listen(button, &[ak::fly_string!("click")]);
        }
        let overlay = parts.video_overlay();
        if let Some(overlay) = overlay {
            listen(overlay, &[ak::fly_string!("click"), ak::fly_string!("dblclick")]);
            listen(
                parts.control_bar(),
                &[ak::fly_string!("mouseenter"), ak::fly_string!("mouseleave")],
            );
        }

        // Host listeners survive removal and recreation of the controls.
        if let Some(state) = media_core(&self.host).state.get()
            && !state.controls_listen_to_host.replace(true)
        {
            listen(self.host, &[ak::fly_string!("keydown")]);
            if overlay.is_some() {
                listen(
                    self.host,
                    &[
                        ak::fly_string!("mouseenter"),
                        ak::fly_string!("mousemove"),
                        ak::fly_string!("mouseleave"),
                    ],
                );
            }
        }
    }

    /// Handles a press of the key numbered `key`. Answers whether it does something.
    fn handle_keydown(&self, main_thread: &mut MayRunScript<'_>, key: u32) -> bool {
        const ARROW_TIME_STEP: f64 = 5.0;
        const ARROW_VOLUME_STEP: f64 = 0.1;

        if !should_expose_user_interface(main_thread, self.host) {
            return false;
        }
        if focused_area(self.host.document()).is_some_and(|focused| self.is_in_statistics(focused)) {
            return false;
        }

        let media_element = self.media_element;
        match key {
            _ if is_key(key, KeyCode::Key_Space) => self.toggle_playback(main_thread),
            _ if is_key(key, KeyCode::Key_Home) => self.set_current_time(main_thread, 0.0),
            _ if is_key(key, KeyCode::Key_End) => {
                let Some(range) = self.timeline_range(main_thread) else {
                    return false;
                };
                self.set_current_time(main_thread, range.end);
            }
            _ if is_key(key, KeyCode::Key_Right) => {
                let time = current_time(main_thread, media_element);
                self.set_current_time(main_thread, time + ARROW_TIME_STEP);
            }
            _ if is_key(key, KeyCode::Key_Left) => {
                let time = current_time(main_thread, media_element);
                self.set_current_time(main_thread, time - ARROW_TIME_STEP);
            }
            _ if is_key(key, KeyCode::Key_Up) => {
                self.set_volume(main_thread, media_core(&media_element).volume.get() + ARROW_VOLUME_STEP);
            }
            _ if is_key(key, KeyCode::Key_Down) => {
                self.set_volume(main_thread, media_core(&media_element).volume.get() - ARROW_VOLUME_STEP);
            }
            _ if is_key(key, KeyCode::Key_M) => {
                self.toggle_mute(main_thread);
                self.show(main_thread);
            }
            _ if is_key(key, KeyCode::Key_F) => toggle_fullscreen(main_thread, self.host),
            _ => return false,
        }
        true
    }

    fn keep_events(&self, target: NodeRef, events: KeptEvents) -> bool {
        let parts = &self.state.parts;
        match events {
            // A click on the video itself toggles playback and still reaches the page.
            KeptEvents::UserInteraction => {
                is_shadow_including_inclusive_descendant_of(target, parts.control_bar())
                    || self.is_in_statistics(target)
                    || parts
                        .exit_picture_in_picture_button()
                        .is_some_and(|button| is_shadow_including_inclusive_descendant_of(target, button))
            }
            KeptEvents::PointerMove => {
                self.state.dragged_slider.get().is_some_and(|slider| {
                    is_shadow_including_inclusive_descendant_of(target, self.slider_element(slider))
                })
            }
        }
    }

    fn start_slider_drag(
        &self,
        main_thread: &mut MayRunScript<'_>,
        pressed_node: NodeRef,
        viewport_x: f64,
    ) -> Option<NodeRef> {
        self.end_slider_drag(main_thread);

        let slider = [Slider::Timeline, Slider::Volume]
            .into_iter()
            .find(|&slider| is_shadow_including_inclusive_descendant_of(pressed_node, self.slider_element(slider)))?;

        // Even an inactive slider, such as an unseekable timeline, keeps pointer events until release.
        self.state.dragged_slider.set(Some(slider));
        if slider == Slider::Timeline && self.timeline_range(main_thread).is_some() {
            let mut scrubbing = Scrubbing::WhilePaused;
            if !media_core(&self.media_element).paused() {
                media::pause(main_thread, self.media_element);
                scrubbing = Scrubbing::WhilePlaying;
            }
            self.state.scrubbing_timeline.set(scrubbing);
        }
        self.continue_slider_drag(main_thread, viewport_x);
        self.submit_pending_scrub_seek(main_thread);
        Some(self.slider_element(slider))
    }

    fn continue_slider_drag(&self, main_thread: &mut MayRunScript<'_>, viewport_x: f64) {
        match self.state.dragged_slider.get() {
            Some(Slider::Timeline) if self.state.scrubbing_timeline.get() != Scrubbing::No => {
                self.scrub_timeline_to(main_thread, viewport_x);
            }
            Some(Slider::Volume) => {
                if let Some(volume) = progress_along_element(main_thread, self.state.parts.volume(), viewport_x) {
                    self.set_volume(main_thread, volume);
                }
            }
            _ => {}
        }
    }

    fn end_slider_drag(&self, main_thread: &mut MayRunScript<'_>) {
        if self.state.dragged_slider.take().is_none() {
            return;
        }

        let scrubbing = self.state.scrubbing_timeline.replace(Scrubbing::No);
        if scrubbing != Scrubbing::No {
            if let Some(preemption) = self.state.scrub_seek_preemption_timer.get() {
                preemption.timer.stop();
            }
            if let Some(time) = self.state.pending_scrub_seek_time.take() {
                self.set_current_time(main_thread, time);
            }
            if scrubbing == Scrubbing::WhilePlaying && !media_core(&self.media_element).has(MEDIA_ENDED) {
                media::play_element(main_thread, self.media_element);
            }
            self.update_play_pause_icon(main_thread);
        }

        self.show(main_thread);
    }

    fn toggle_playback(&self, main_thread: &mut MayRunScript<'_>) {
        if self.state.scrubbing_timeline.get() != Scrubbing::No {
            return;
        }
        if media_core(&self.media_element).paused() {
            media::play_element(main_thread, self.media_element);
        } else {
            media::pause(main_thread, self.media_element);
        }
        self.show(main_thread);
    }

    fn set_current_time(&self, main_thread: &mut MayRunScript<'_>, time: f64) {
        media::seek_from_media_controls(main_thread, self.media_element, time);
        self.update_timeline(main_thread);
        self.update_timestamp(main_thread);
        self.show(main_thread);
    }

    fn scrub_timeline_to(&self, main_thread: &mut MayRunScript<'_>, viewport_x: f64) {
        let Some(range) = self.timeline_range(main_thread) else {
            return;
        };
        let Some(progress) = progress_along_element(main_thread, self.state.parts.timeline(), viewport_x) else {
            return;
        };

        let time = range.time_at(progress);
        self.state.pending_scrub_seek_time.set(Some(time));
        if !media_core(&self.media_element).has(MEDIA_SEEKING) {
            self.submit_pending_scrub_seek(main_thread);
        }
        self.set_timeline_progress(main_thread, progress);
        self.set_timestamp(main_thread, time.round_ties_even() as i64);
    }

    fn submit_pending_scrub_seek(&self, main_thread: &mut MayRunScript<'_>) {
        const PREEMPTION_TIMEOUT_MS: i64 = 500;

        let Some(time) = self.state.pending_scrub_seek_time.take() else {
            return;
        };
        self.state
            .scrub_seek_preemption_timer
            .get_or_init(|| {
                NodeTimer::new(self.host, PREEMPTION_TIMEOUT_MS, Repeats::No, |main_thread, host| {
                    if let Some(controls) = controls_of(host) {
                        controls.submit_pending_scrub_seek(main_thread);
                    }
                })
            })
            .timer
            .restart();
        self.set_current_time(main_thread, time);
    }

    fn set_volume(&self, main_thread: &mut MayRunScript<'_>, volume: f64) {
        set_volume(main_thread, self.media_element, volume.clamp(0.0, 1.0));
        set_muted(main_thread, self.media_element, false);
        self.show(main_thread);
    }

    fn toggle_mute(&self, main_thread: &mut MayRunScript<'_>) {
        let muted = media_core(&self.media_element).has(MEDIA_MUTED);
        set_muted(main_thread, self.media_element, !muted);
    }

    fn update_play_pause_icon(&self, main_thread: &mut MayRunScript<'_>) {
        let playing = match self.state.scrubbing_timeline.get() {
            Scrubbing::No => !media_core(&self.media_element).paused(),
            scrubbing => scrubbing == Scrubbing::WhilePlaying,
        };
        set_class(
            main_thread,
            self.state.parts.play_pause_icon(),
            &ak::fly_string!("playing"),
            playing,
        );
    }

    fn timeline_range(&self, main_thread: &mut MainThread<'_>) -> Option<TimelineRange> {
        let (start, end) = seekable_range(main_thread, self.media_element)?;
        let range = TimelineRange { start, end };
        (start.is_finite() && end.is_finite() && range.span() > 0.0).then_some(range)
    }

    fn update_timeline(&self, main_thread: &mut MayRunScript<'_>) {
        if !self.timeline_is_shown(main_thread) {
            return;
        }

        let range = self.timeline_range(main_thread);
        if self.state.scrubbing_timeline.get() == Scrubbing::No {
            let progress = range.map_or(0.0, |range| {
                range
                    .progress_at(current_time(main_thread, self.media_element))
                    .clamp(0.0, 1.0)
            });
            self.set_timeline_progress(main_thread, progress);
        }

        let track = self.state.parts.timeline_track();
        let buffered_ranges: Vec<_> = range.map_or_else(Vec::new, |range| {
            buffered_ranges(main_thread, self.media_element)
                .into_iter()
                .map(|(start, end)| (range.progress_at(start), (end - start) / range.span()))
                .collect()
        });
        let shown_ranges = self.state.buffered_ranges.take();

        for _ in buffered_ranges.len()..shown_ranges.len() {
            let last = track.last_child().expect("the track has an element for each range");
            remove(main_thread, last, false);
        }
        // Buffered ranges follow the timeline fill.
        let mut previous = self.state.parts.timeline_fill();
        for (index, &(left, width)) in buffered_ranges.iter().enumerate() {
            let element = previous.next_sibling().unwrap_or_else(|| {
                let element = append_div(main_thread, track, "timeline-buffered");
                let block = Utf16String::from_ascii(b"block");
                set_inline_style_property(main_thread, element, property_id::DISPLAY, Some(&block));
                element
            });
            if shown_ranges.get(index) != Some(&(left, width)) {
                set_length_percentage(main_thread, element, property_id::LEFT, left);
                set_length_percentage(main_thread, element, property_id::WIDTH, width);
            }
            previous = element;
        }
        self.state.buffered_ranges.replace(buffered_ranges);
    }

    fn set_timeline_progress(&self, main_thread: &mut MayRunScript<'_>, progress: f64) {
        if self.state.last_timeline_progress.replace(progress) != progress {
            set_length_percentage(
                main_thread,
                self.state.parts.timeline_fill(),
                property_id::WIDTH,
                progress,
            );
        }
    }

    // A hidden video control bar is not kept up to date, so that a playing video does not need a rendering update every
    // frame. It catches up when it shows.
    fn timeline_is_shown(&self, main_thread: &mut MainThread<'_>) -> bool {
        self.host.class_id() != NodeClassId::HTMLVideoElement
            || (self.state.control_bar_is_shown.get() && should_expose_user_interface(main_thread, self.host))
    }

    fn request_timeline_update(&self, main_thread: &mut MainThread<'_>) {
        // NB: A request is lost along with the document it was made in, such as when the host moves out of an iframe that
        //     is then removed.
        let document = self.host.document();
        let state = media_core(&self.host).state.ensure();
        let requested_document = state.timeline_update_document.borrow().as_ref().and_then(WeakNode::get);
        if requested_document == Some(document)
            || !media_core(&self.media_element).potentially_playing()
            || !self.timeline_is_shown(main_thread)
        {
            return;
        }
        let serial = state.timeline_update_serial.get() + 1;
        state.timeline_update_serial.set(serial);
        let is_requested = request_animation_frame(main_thread, self.host, move |main_thread, host| {
            let state = media_core(&host).state.ensure();
            if state.timeline_update_serial.get() != serial {
                return;
            }
            state.timeline_update_document.take();
            if let Some(controls) = controls_of(host) {
                controls.update_timeline(main_thread);
                controls.request_timeline_update(main_thread);
            }
        });
        state
            .timeline_update_document
            .replace(is_requested.then(|| WeakNode::new(document)));
    }

    fn update_timestamp(&self, main_thread: &mut MayRunScript<'_>) {
        if !self.timeline_is_shown(main_thread) {
            return;
        }
        let time = match (self.state.scrubbing_timeline.get(), self.state.last_timestamp.get()) {
            (Scrubbing::WhilePaused | Scrubbing::WhilePlaying, Some((time, _))) => time,
            _ => current_time(main_thread, self.media_element).round_ties_even() as i64,
        };
        self.set_timestamp(main_thread, time);
    }

    fn set_timestamp(&self, main_thread: &mut MayRunScript<'_>, time: i64) {
        // A NaN duration displays as zero.
        let duration = media_core(&self.media_element).duration.get();
        let duration = (!duration.is_infinite()).then(|| duration.round_ties_even() as i64);
        if self.state.last_timestamp.replace(Some((time, duration))) == Some((time, duration)) {
            return;
        }
        let timestamp_element = self.state.parts.timestamp();

        // A Picture-in-Picture window's player shows the time and the duration on either side of its timeline.
        if self.is_picture_in_picture_player() {
            let duration = duration.map_or_else(String::new, |duration| digital_time(duration, 1));
            replace_all_text(
                main_thread,
                timestamp_element,
                &Utf16String::from_utf8(&digital_time(time, 1)),
            );
            replace_all_text(
                main_thread,
                self.state.parts.duration(),
                &Utf16String::from_utf8(&duration),
            );
            return;
        }

        let mut timestamp = digital_time(time, 2);
        if let Some(duration) = duration {
            timestamp = format!("{timestamp} / {}", digital_time(duration, 2));
        }
        replace_all_text(main_thread, timestamp_element, &Utf16String::from_utf8(&timestamp));
    }

    fn update_volume_and_mute_indicator(&self, main_thread: &mut MayRunScript<'_>) {
        let parts = &self.state.parts;
        let core = media_core(&self.media_element);
        let volume = core.volume.get();
        let has_audio = (ops().has_audio_track)(self.media_element.cell());
        let muted = !has_audio || core.has(MEDIA_MUTED);

        set_length_percentage(
            main_thread,
            parts.volume_fill(),
            property_id::WIDTH,
            if muted { 0.0 } else { volume },
        );
        let button = parts.mute_button();
        set_class(main_thread, button, &ak::fly_string!("high"), volume > 0.5);
        set_class(
            main_thread,
            button,
            &ak::fly_string!("low"),
            volume > 0.0 && volume <= 0.5,
        );
        set_class(main_thread, button, &ak::fly_string!("muted"), muted);
        set_class(main_thread, parts.volume_area(), &ak::fly_string!("hidden"), !has_audio);
    }

    fn update_fullscreen_icon(&self, main_thread: &mut MayRunScript<'_>) {
        if let Some(icon) = self.state.parts.fullscreen_icon() {
            set_class(
                main_thread,
                icon,
                &Utf16FlyString::from_utf8("fullscreen"),
                fullscreen_flag(self.host),
            );
        }
    }

    fn update_placeholder_visibility(&self, main_thread: &mut MayRunScript<'_>) {
        if let Some(placeholder) = self.state.parts.placeholder_circle() {
            let display: &[u8] = if self.should_show_placeholder(main_thread) {
                b"flex"
            } else {
                b"none"
            };
            let display = Utf16String::from_ascii(display);
            set_inline_style_property(main_thread, placeholder, property_id::DISPLAY, Some(&display));
        }
    }

    fn should_show_placeholder(&self, main_thread: &mut MainThread<'_>) -> bool {
        self.state.parts.placeholder_circle().is_some()
            && !is_picture_in_picture_element(self.host)
            && html_video_element::current_representation(main_thread, self.media_element)
                != VideoRepresentation::VideoFrame
    }

    fn show(&self, main_thread: &mut MayRunScript<'_>) {
        const HOVER_TIMEOUT_MS: i64 = 1000;

        self.set_control_bar_visibility(main_thread, true);
        self.state
            .hover_timer
            .get_or_init(|| {
                NodeTimer::new(self.host, HOVER_TIMEOUT_MS, Repeats::No, |main_thread, host| {
                    if let Some(controls) = controls_of(host) {
                        controls.hide(main_thread);
                    }
                })
            })
            .timer
            .restart();
    }

    fn hide(&self, main_thread: &mut MayRunScript<'_>) {
        if self.state.dragged_slider.get().is_some()
            || self.state.hovering_controls.get()
            || self.state.picture_in_picture_window_controls_in_use.get()
            || self.should_show_placeholder(main_thread)
        {
            return;
        }

        if let Some(hover) = self.state.hover_timer.get() {
            hover.timer.stop();
        }
        self.set_control_bar_visibility(main_thread, false);
    }

    fn set_control_bar_visibility(&self, main_thread: &mut MayRunScript<'_>, shown: bool) {
        if self.state.control_bar_is_shown.replace(shown) == shown {
            return;
        }
        set_class(
            main_thread,
            self.state.parts.control_bar(),
            &ak::fly_string!("visible"),
            shown,
        );
        if shown {
            self.update_timeline(main_thread);
            self.update_timestamp(main_thread);
            self.request_timeline_update(main_thread);
        }

        // The browser and player controls in a Picture-in-Picture window fade together.
        if self.is_picture_in_picture_player() {
            let is_shown = f64::from(u8::from(shown));
            hooks::media_step(
                main_thread,
                self.host,
                MediaStep::PictureInPicturePlayerControlsVisibilityChanged,
                is_shown,
            );
        }
    }

    fn update_statistics_visibility(&self, main_thread: &mut MayRunScript<'_>) {
        let shown = shows_statistics(self.host);
        set_class(
            main_thread,
            self.state.parts.container(),
            &Utf16FlyString::from_utf8("statistics-shown"),
            shown,
        );
        if !shown {
            self.state.statistics.take();
            if let Some(content) = self.state.parts.statistics_content() {
                remove_all_children(main_thread, content, false);
            }
        } else if self.state.statistics.borrow().is_empty() {
            self.refresh_statistics(main_thread);
        }
        update_debug_info_reports(main_thread, self.media_element);
    }

    fn is_in_statistics(&self, node: NodeRef) -> bool {
        self.state
            .parts
            .statistics_panel()
            .is_some_and(|panel| is_shadow_including_inclusive_descendant_of(node, panel))
    }

    fn statistics_text_is_selected(&self, main_thread: &MainThread<'_>) -> bool {
        let Some(selection) = get_selection(self.host.document()) else {
            return false;
        };
        !selection.is_collapsed_steps(main_thread)
            && [selection.anchor_point(main_thread), selection.focus_point(main_thread)]
                .into_iter()
                .flatten()
                .any(|(node, _)| self.is_in_statistics(node))
    }

    fn refresh_statistics(&self, main_thread: &mut MayRunScript<'_>) {
        let Some(content) = self.state.parts.statistics_content() else {
            return;
        };
        if !shows_statistics(self.host) {
            return;
        }
        let statistics = media_statistics::describe(main_thread, self.media_element);
        if statistics == *self.state.statistics.borrow() {
            return;
        }

        // Rebuilding the statistics would lose a selection within them, so they are left as they are while one is made.
        let is_held = self.statistics_text_is_selected(main_thread);
        self.state.statistics_refresh_is_held_for_selection.set(is_held);
        if is_held {
            let state = media_core(&self.host).state.ensure();
            if !state.controls_listen_to_selection.replace(true) {
                listen_for_events(
                    main_thread,
                    self.host.document(),
                    ak::fly_string!("selectionchange"),
                    self.host,
                    ListenerSteps(|main_thread, host, _| {
                        if let Some(controls) = controls_of(host)
                            && controls.state.statistics_refresh_is_held_for_selection.get()
                        {
                            controls.refresh_statistics(main_thread);
                        }
                    }),
                );
            }
            return;
        }

        fn append_text(main_thread: &mut MayRunScript<'_>, parent: NodeRef, class: &str, text: &str) {
            let element = append_div(main_thread, parent, class);
            replace_all_text(main_thread, element, &Utf16String::from_utf8(text));
        }
        fn append_rows(main_thread: &mut MayRunScript<'_>, parent: NodeRef, rows: &[MediaStatisticsRow]) {
            for row in rows {
                let element = append_div(main_thread, parent, "statistics-row");
                append_text(main_thread, element, "statistics-label", &row.label);
                append_text(main_thread, element, "statistics-value", &row.value);
            }
        }
        remove_all_children(main_thread, content, false);
        for section in &statistics {
            let section_element = append_div(main_thread, content, "statistics-section");
            append_text(main_thread, section_element, "statistics-title", &section.title);
            append_rows(main_thread, section_element, &section.rows);
            for group in &section.groups {
                let group_element = append_div(main_thread, section_element, "statistics-group");
                append_text(main_thread, group_element, "statistics-group-title", &group.title);
                append_rows(main_thread, group_element, &group.rows);
            }
        }
        self.state.statistics.replace(statistics);
    }
}

/// Handles an event of the user at a control of `host`, or at `host` itself.
fn handle_event(main_thread: &mut MayRunScript<'_>, host: NodeRef, event: EventRef) {
    let Some(controls) = controls_of(host) else {
        return;
    };
    let parts = &controls.state.parts;
    let Some(target) = event.current_target_node() else {
        return;
    };

    match event.type_raw() {
        ak::fly_string_raw!("keydown") => {
            let key = (event_hooks(main_thread).key_code)(event.cell());
            if !key.is_some_and(|key| controls.handle_keydown(main_thread, key)) {
                return;
            }
        }
        ak::fly_string_raw!("click") => {
            if target == parts.play_button() || Some(target) == parts.video_overlay() {
                controls.toggle_playback(main_thread);
            } else if target == parts.mute_button() {
                controls.toggle_mute(main_thread);
            } else if Some(target) == parts.fullscreen_button() {
                toggle_fullscreen(main_thread, host);
            } else if Some(target) == parts.exit_picture_in_picture_button() {
                // The placeholder of a video playing in Picture-in-Picture brings it back to the page.
                if is_picture_in_picture_element(host) {
                    (page::hooks().exit_picture_in_picture.get(main_thread))(host.document().cell());
                }
            } else if Some(target) == parts.statistics_copy_button() {
                let text = media_statistics::as_text(&controls.state.statistics.borrow());
                // SAFETY: The host is live, and the text is lent for the call.
                unsafe { web_html_media_element_copy_statistics(host, ak::Span::new(text.as_bytes())) };
            } else if Some(target) == parts.statistics_close_button() {
                set_showing_statistics(main_thread, host, false);
            }
        }
        ak::fly_string_raw!("dblclick") => {
            if parts.fullscreen_button().is_some() {
                toggle_fullscreen(main_thread, host);
            }
        }
        // The controls of a video show while a pointer moves over it, and stay while it is over them.
        ak::fly_string_raw!("mouseleave") if target == host => controls.hide(main_thread),
        event_type => {
            if target != host {
                let is_entered = event_type == ak::fly_string_raw!("mouseenter");
                controls.state.hovering_controls.set(is_entered);
            }
            controls.show(main_thread);
        }
    }
    event.set_the_canceled_flag();
}

pub(crate) fn set_showing_statistics(main_thread: &mut MayRunScript<'_>, host: NodeRef, shows: bool) {
    if shows_statistics(host) != shows {
        media_core(&host).set(MEDIA_SHOWS_STATISTICS, shows);
        update(main_thread, host);
    }
}

/// Notes whether the user uses the browser's controls over the Picture-in-Picture window that shows `document`.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_set_picture_in_picture_window_controls_in_use(document: EntryNode<'_>, in_use: bool) {
    let (mut main_thread, document) = document.enter_to_run_script();
    // NB: The document of the window holds one player.
    let player_controls = document
        .descendants()
        .filter(|node| node.class_id().is_a(NodeClassId::HTMLMediaElement))
        .filter_map(controls_of)
        .find(Controls::is_picture_in_picture_player);
    if let Some(controls) = player_controls {
        controls.state.picture_in_picture_window_controls_in_use.set(in_use);
        controls.show(&mut main_thread);
    }
}

/// The events that the media controls may keep from leaving the shadow tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeptEvents {
    /// The presses, clicks, touches and keys of the user, which every control keeps.
    UserInteraction,
    /// The moves of a pointer, which a slider keeps while it is dragged.
    PointerMove,
}

fn kept_events_with_type(event_type: usize) -> Option<KeptEvents> {
    match event_type {
        // NB: No other browser keeps auxclick, but a middle click on a control would open a link around the media element.
        ak::fly_string_raw!("auxclick")
        | ak::fly_string_raw!("click")
        | ak::fly_string_raw!("dblclick")
        | ak::fly_string_raw!("keydown")
        | ak::fly_string_raw!("keypress")
        | ak::fly_string_raw!("keyup")
        | ak::fly_string_raw!("mousedown")
        | ak::fly_string_raw!("mouseup")
        | ak::fly_string_raw!("pointercancel")
        | ak::fly_string_raw!("pointerdown")
        | ak::fly_string_raw!("pointerup")
        | ak::fly_string_raw!("touchcancel")
        | ak::fly_string_raw!("touchend")
        | ak::fly_string_raw!("touchmove")
        | ak::fly_string_raw!("touchstart") => Some(KeptEvents::UserInteraction),
        ak::fly_string_raw!("mousemove")
        | ak::fly_string_raw!("mouseout")
        | ak::fly_string_raw!("mouseover")
        | ak::fly_string_raw!("pointermove")
        | ak::fly_string_raw!("pointerout")
        | ak::fly_string_raw!("pointerover") => Some(KeptEvents::PointerMove),
        _ => None,
    }
}

/// Whether the media controls in the shadow tree of `host` keep an event of the type `event_type`, the raw word of an
/// interned string, that is dispatched at `target`, a node in that tree, from leaving the tree.
///
/// Runs no script, and leaves the tree as it is.
pub(crate) fn keep_event(_: &MainThread<'_>, host: NodeRef, target: NodeRef, event_type: usize) -> bool {
    if !host.class_id().is_a(NodeClassId::HTMLMediaElement) {
        return false;
    }
    kept_events_with_type(event_type)
        .is_some_and(|events| controls_of(host).is_some_and(|controls| controls.keep_events(target, events)))
}

fn media_element_with_controls_around(node: NodeRef) -> Option<NodeRef> {
    node.root()
        .host()
        .filter(|host| host.class_id().is_a(NodeClassId::HTMLMediaElement))
}

/// Whether `node` is in a control that keeps the presses on it.
pub(crate) fn keep_press_on(_: &MainThread<'_>, node: NodeRef) -> bool {
    media_element_with_controls_around(node)
        .and_then(controls_of)
        .is_some_and(|controls| controls.keep_events(node, KeptEvents::UserInteraction))
}

/// The node to fire an event at that releases what was pressed, where `target` is what is released on.
///
/// The controls keep the release of a press that they kept. The page saw any other press, and gets its release at the
/// media element, which is where it would see a release on a control.
pub(crate) fn target_of_release(main_thread: &MainThread<'_>, press_was_kept: bool, target: NodeRef) -> NodeRef {
    if press_was_kept || !keep_press_on(main_thread, target) {
        return target;
    }
    media_element_with_controls_around(target).unwrap_or(target)
}

/// See [`keep_press_on`].
pub fn press_is_kept(cx: impl OnMainThread, pressed_node: &NodeCell) -> bool {
    let (main_thread, pressed_node) = main_thread_and_node(cx, pressed_node);
    keep_press_on(&main_thread, pressed_node)
}

/// See [`target_of_release`].
pub fn target_of_pointer_release(cx: impl OnMainThread, press_was_kept: bool, target: &NodeCell) -> NonNull<NodeCell> {
    let (main_thread, target) = main_thread_and_node(cx, target);
    NonNull::from(target_of_release(&main_thread, press_was_kept, target).cell())
}

/// The media element whose controls `node` is in, if it is in some.
pub fn media_element_of_controls(cx: impl OnMainThread, node: &NodeCell) -> Option<NonNull<NodeCell>> {
    let (_, node) = main_thread_and_node(cx, node);
    media_element_with_controls_around(node).map(|host| NonNull::from(host.cell()))
}

/// The media element whose controls have a slider that is dragged, and that slider.
#[derive(Clone, Copy)]
pub struct DraggedSlider {
    pub host: NonNull<NodeCell>,
    pub slider: NonNull<NodeCell>,
}

/// Starts to drag the slider of media controls that `pressed_node` is in, if it is in one, to `viewport_x`.
pub fn start_slider_drag(cx: impl OnMainThread, pressed_node: &NodeCell, viewport_x: f64) -> Option<DraggedSlider> {
    let (mut main_thread, node) = may_run_script_and_node(cx, pressed_node);
    let host = media_element_with_controls_around(node)?;
    let slider = controls_of(host)?.start_slider_drag(&mut main_thread, node, viewport_x)?;
    Some(DraggedSlider {
        host: NonNull::from(host.cell()),
        slider: NonNull::from(slider.cell()),
    })
}

/// Goes on with the drag of a slider of the media controls of `host`, if one is dragged, to `viewport_x`.
pub fn continue_slider_drag(cx: impl OnMainThread, host: &NodeCell, viewport_x: f64) {
    let (mut main_thread, host) = may_run_script_and_node(cx, host);
    if let Some(controls) = controls_of(host) {
        controls.continue_slider_drag(&mut main_thread, viewport_x);
    }
}

/// Ends the drag of a slider of the media controls of `host`, if one is dragged, which leaves the slider where it is.
pub fn end_slider_drag(cx: impl OnMainThread, host: &NodeCell) {
    let (mut main_thread, host) = may_run_script_and_node(cx, host);
    if let Some(controls) = controls_of(host) {
        controls.end_slider_drag(&mut main_thread);
    }
}
