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
use ak::time::Duration;
use ak::{Utf16FlyString, Utf16String};
use libcompositing_rust::ipc_types::Web_UIEvents_KeyCode as KeyCode;
use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::{LoopBoundWeak, Timer};
use libgc_api::Trace;
use libgc_api::WeakImpl;
use libmediaclient_rust::media_statistics::{MediaStatisticsRow, MediaStatisticsSection};

use crate::css::property_metadata::property_id;
use crate::dom::bindings::{OnMainThread, main_thread_and_node};
use crate::dom::cssom_view::bounding_client_rect_of;
use crate::dom::dispatch::{ListenerSteps, hooks as event_hooks, listen_for_events};
use crate::dom::element::set_class;
use crate::dom::element_factory::{CreatedElementName, create_html_element};
use crate::dom::entry_node::EntryNode;
use crate::dom::event::EventRef;
use crate::dom::fullscreen::{fullscreen_flag, toggle_fullscreen};
use crate::dom::hooks::{self, MediaStep};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeMember;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::dom::pre_insert::append;
use crate::dom::queries::is_shadow_including_inclusive_descendant_of;
use crate::dom::remove::{remove, remove_all_children};
use crate::dom::shadow_root::{create_user_agent_shadow_root, remove_shadow_root};
use crate::dom::trace::fields_without_cells;
use crate::editing::algorithms::has_class;
use crate::editing::document_editing::WeakNode;
use crate::html::focus::focused_area;
use crate::html::html_video_element::{self, VideoRepresentation, visual_clones, visual_source};
use crate::html::input_shadow_tree::replace_all_text;
use crate::html::key_input::is_key;
use crate::html::media::{
    self, MEDIA_ENDED, MEDIA_MUTED, MEDIA_SEEKING, MEDIA_SHOWS_STATISTICS, buffered_ranges, current_time,
    has_content_attribute, media_core, seekable_range, set_muted, set_volume, step, weak_element, with_live_element,
};
use crate::html::media_data::ops;
use crate::html::media_statistics;
use crate::html::parser::{ParserScriptingMode, parse_html_fragment};
use crate::html::window_hooks::request_animation_frame;
use crate::selection::core::get_selection;
use crate::stage::MainThread;

unsafe extern "C" {
    /// Copies `text`, the statistics of `element`, to the clipboard. They are not the page's to read back, so the copy
    /// is not attributed to it.
    fn web_html_media_element_copy_statistics(element: RawNodeRef, text: ak::Span<'_, u8>);
}

const MARKUP: &str = include_str!("media_controls.html");
const STYLE_SHEET: &str = include_str!("media_controls.css");

/// The elements of the controls that they keep track of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Container,
    PictureInPicturePlaceholder,
    ExitPictureInPictureButton,
    VideoOverlay,
    PlaceholderCircle,
    StatisticsPanel,
    StatisticsCopyButton,
    StatisticsCloseButton,
    StatisticsContent,
    ControlBar,
    Timeline,
    TimelineTrack,
    TimelineFill,
    PlayButton,
    PlayPauseIcon,
    Timestamp,
    Duration,
    MuteButton,
    VolumeArea,
    Volume,
    VolumeFill,
    FullscreenButton,
    FullscreenIcon,
}

/// The class of each [`Part`] in the markup.
const PART_CLASSES: [&str; Part::FullscreenIcon as usize + 1] = [
    "container",
    "picture-in-picture-placeholder",
    "exit-picture-in-picture-button",
    "video-overlay",
    "placeholder-circle",
    "statistics",
    "statistics-copy-button",
    "statistics-close-button",
    "statistics-content",
    "controls",
    "timeline",
    "timeline-track",
    "timeline-fill",
    "play-pause-button",
    "play-pause-icon",
    "timestamp",
    "duration",
    "mute-button",
    "volume-area",
    "volume",
    "volume-fill",
    "fullscreen-button",
    "fullscreen-icon",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scrubbing {
    No,
    WhilePaused,
    WhilePlaying,
}

fields_without_cells!(Part, Scrubbing);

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

/// A timer that runs its steps with a media element, unless that was collected.
struct ElementTimer {
    timer: Timer,
    _element: Rc<WeakImpl>,
}

impl ElementTimer {
    fn new(element: NodeRef, interval_in_milliseconds: i64, steps: fn(&mut MainThread<'_>, NodeRef)) -> Self {
        let element = Rc::new(weak_element(element));
        let event_loop = CoreEventLoop::current();
        let weak = LoopBoundWeak::new(event_loop.clone(), Rc::downgrade(&element));
        let interval = Duration::from_milliseconds(interval_in_milliseconds);
        let timer = Timer::create_single_shot(event_loop, interval, move || {
            if let Some(element) = weak.upgrade() {
                with_live_element(&element, steps);
            }
        });
        Self {
            timer,
            _element: element,
        }
    }
}

/// What the controls of a media element keep while they are there.
#[derive(Trace)]
pub(super) struct MediaControls {
    /// The element of each [`Part`], or null for one that these controls do not have. All are null once the controls
    /// are gone.
    parts: [NodeMember; PART_CLASSES.len()],
    scrubbing_timeline: Cell<Scrubbing>,
    pending_scrub_seek_time: Cell<Option<f64>>,
    #[gc(untraced)]
    scrub_seek_preemption_timer: OnceCell<ElementTimer>,
    #[gc(untraced)]
    hover_timer: OnceCell<ElementTimer>,
    /// The slider that a pointer drags, wherever it moves, until it is released.
    dragged_slider: Cell<Option<Part>>,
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
            parts: [const { NodeMember::null() }; _],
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

fn is_picture_in_picture_element(element: NodeRef) -> bool {
    element.document().document_core().picture_in_picture_element() == Some(element)
}

fn shows_statistics(host: NodeRef) -> bool {
    media_core(&host).has(MEDIA_SHOWS_STATISTICS)
}

/// Creates, updates or removes the controls of `host`, as it now needs.
pub(super) fn update(main_thread: &mut MainThread<'_>, host: NodeRef) {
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
pub(super) fn media_element_changed(main_thread: &mut MainThread<'_>, host: NodeRef) {
    if remove_controls(main_thread, host) {
        update(main_thread, host);
    }
}

fn remove_controls(main_thread: &mut MainThread<'_>, host: NodeRef) -> bool {
    let Some(controls) = controls_of(host) else {
        return false;
    };
    if let Some(state) = media_core(&host).state.get() {
        state.controls.take();
    }
    // NB: The host no longer keeps the elements alive.
    for part in &controls.state.parts {
        part.set(None);
    }
    remove_shadow_root(main_thread, host);
    update_debug_info_reports(main_thread, controls.media_element);
    true
}

fn create_controls(main_thread: &mut MainThread<'_>, host: NodeRef) {
    let is_video = host.class_id() == NodeClassId::HTMLVideoElement;
    let shadow_root = create_user_agent_shadow_root(main_thread, host, false);

    // NB: The markup has a line for each tag, so nothing but indentation is between two lines.
    let markup: String = MARKUP.lines().map(str::trim_start).collect();
    let markup = Utf16String::from_utf8(&format!("<style>{STYLE_SHEET}</style>{markup}"));
    let fragment = parse_html_fragment(
        main_thread,
        shadow_root,
        markup.as_units().into(),
        false,
        ParserScriptingMode::Inert,
        false,
        None,
    );

    let state = Rc::new(MediaControls::new());
    media_core(&host).state.ensure().controls.replace(Some(state.clone()));
    let controls = Controls {
        host,
        media_element: media_element_for_controls_of(host),
        state,
    };

    let is_player = controls.is_picture_in_picture_player();
    let unused_parts: &[Part] = match (is_video, is_player) {
        (false, _) => &[
            Part::PictureInPicturePlaceholder,
            Part::VideoOverlay,
            Part::StatisticsPanel,
            Part::FullscreenButton,
        ],
        // Only an element that shows its own media can show it fullscreen.
        (true, true) => &[Part::FullscreenButton],
        (true, false) => &[],
    };
    let element_of = |part: Part| {
        fragment
            .descendants()
            .find(|&node| has_class(node, PART_CLASSES[part as usize]))
    };
    for &part in unused_parts {
        remove(main_thread, element_of(part).expect("the markup has the part"), false);
    }
    for node in fragment.descendants() {
        if let Some(part) = PART_CLASSES.iter().position(|class| has_class(node, class)) {
            controls.state.parts[part].set(Some(node.pointer()));
        }
    }
    append(main_thread, shadow_root, fragment);

    controls.set_part_class(
        main_thread,
        Part::Container,
        if is_video { "video" } else { "audio" },
        true,
    );
    controls.set_part_class(main_thread, Part::Container, "picture-in-picture-player", is_player);

    controls.update_play_pause_icon(main_thread);
    controls.update_volume_and_mute_indicator(main_thread);
    controls.update_fullscreen_icon(main_thread);
    controls.update_visibility(main_thread);
    controls.show(main_thread);
    controls.listen_for_input(main_thread);
}

/// Has the controls that play the media of `media_element` follow an event of the type `event_type`, the raw word of an
/// interned string, that is fired at it.
pub(super) fn follow_media_event(main_thread: &mut MainThread<'_>, media_element: NodeRef, event_type: usize) {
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
pub(super) fn seekable_ranges_changed(main_thread: &mut MainThread<'_>, media_element: NodeRef) {
    for_each_controls_of_media(media_element, |controls| controls.update_timeline(main_thread));
}

/// Follows a change of what the volume controls of `media_element` show that no event of the element announces: its
/// audio tracks, or its muted content attribute while the muted state is "default".
pub(crate) fn volume_state_changed(main_thread: &mut MainThread<'_>, media_element: NodeRef) {
    for_each_controls_of_media(media_element, |controls| {
        controls.update_volume_and_mute_indicator(main_thread);
    });
}

pub(crate) fn fullscreen_flag_changed(main_thread: &mut MainThread<'_>, host: NodeRef) {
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

pub(super) fn debug_info_reported(main_thread: &mut MainThread<'_>, media_element: NodeRef) {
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
fn progress_along_element(main_thread: &mut MainThread<'_>, element: NodeRef, viewport_x: f64) -> Option<f64> {
    let rect = bounding_client_rect_of(main_thread, element);
    let (left, width) = (rect.x.to_double(), rect.width.to_double());
    (width > 0.0).then(|| ((viewport_x - left) / width).clamp(0.0, 1.0))
}

fn set_length_percentage(main_thread: &mut MainThread<'_>, element: NodeRef, property: u16, fraction: f64) {
    let value = Utf16String::from_utf8(&format!("{}%", format_f64(fraction * 100.0)));
    hooks::set_inline_style_property(main_thread, element, property, Some(&value));
}

/// A new div element with the class `class`, as the last child of `parent`.
fn append_div(main_thread: &mut MainThread<'_>, parent: NodeRef, class: &str) -> NodeRef {
    let element = create_html_element(main_thread, parent.document(), CreatedElementName::Div);
    set_class(main_thread, element, &Utf16FlyString::from_utf8(class), true);
    append(main_thread, parent, element);
    element
}

impl Controls {
    fn part(&self, part: Part) -> Option<NodeRef> {
        // SAFETY: The host keeps the parts alive, until it lets go of the controls, which sets them to null.
        unsafe { NodeRef::from_member(&self.state.parts[part as usize]) }
    }

    fn is_in(&self, node: NodeRef, part: Part) -> bool {
        self.part(part)
            .is_some_and(|part| is_shadow_including_inclusive_descendant_of(node, part))
    }

    fn set_part_class(&self, main_thread: &mut MainThread<'_>, part: Part, class: &str, present: bool) {
        if let Some(element) = self.part(part) {
            set_class(main_thread, element, &Utf16FlyString::from_utf8(class), present);
        }
    }

    fn is_picture_in_picture_player(&self) -> bool {
        self.host != self.media_element
    }

    fn update_visibility(&self, main_thread: &mut MainThread<'_>) {
        let hidden = !should_expose_user_interface(main_thread, self.host);
        self.set_part_class(main_thread, Part::Container, "controls-hidden", hidden);
        let is_in_picture_in_picture = is_picture_in_picture_element(self.host);
        self.set_part_class(
            main_thread,
            Part::Container,
            "picture-in-picture",
            is_in_picture_in_picture,
        );
        self.update_placeholder_visibility(main_thread);
        self.update_statistics_visibility(main_thread);

        self.update_timeline(main_thread);
        self.update_timestamp(main_thread);
        self.request_timeline_update(main_thread);
    }

    fn listen_for_input(&self, main_thread: &mut MainThread<'_>) {
        let mut listen = |target: Option<NodeRef>, event_types: &[Utf16FlyString]| {
            for event_type in event_types {
                if let Some(target) = target {
                    let steps = ListenerSteps(handle_event);
                    listen_for_events(main_thread, target, event_type.clone(), self.host, steps);
                }
            }
        };

        // NB: The controls keep the keys that are pressed on them from reaching the host, see keep_event().
        listen(self.part(Part::Container), &[ak::fly_string!("keydown")]);
        for button in [
            Part::PlayButton,
            Part::MuteButton,
            Part::ExitPictureInPictureButton,
            Part::FullscreenButton,
            Part::StatisticsCopyButton,
            Part::StatisticsCloseButton,
        ] {
            listen(self.part(button), &[ak::fly_string!("click")]);
        }
        listen(
            self.part(Part::VideoOverlay),
            &[ak::fly_string!("click"), ak::fly_string!("dblclick")],
        );
        let is_video = self.part(Part::VideoOverlay).is_some();
        if is_video {
            listen(
                self.part(Part::ControlBar),
                &[ak::fly_string!("mouseenter"), ak::fly_string!("mouseleave")],
            );
        }

        // NB: The host outlives its controls, so the listeners on it are there from its first controls on.
        if let Some(state) = media_core(&self.host).state.get()
            && !state.controls_listen_to_host.replace(true)
        {
            listen(Some(self.host), &[ak::fly_string!("keydown")]);
            if is_video {
                listen(
                    Some(self.host),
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
    fn handle_keydown(&self, main_thread: &mut MainThread<'_>, key: u32) -> bool {
        const ARROW_TIME_STEP: f64 = 5.0;
        const ARROW_VOLUME_STEP: f64 = 0.1;

        if !should_expose_user_interface(main_thread, self.host) {
            return false;
        }
        if focused_area(self.host.document()).is_some_and(|focused| self.is_in(focused, Part::StatisticsPanel)) {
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
        match events {
            // NB: A click on the picture of a video is not kept, although it toggles the playback, as in other
            //     browsers.
            KeptEvents::UserInteraction => [
                Part::ControlBar,
                Part::StatisticsPanel,
                Part::ExitPictureInPictureButton,
            ]
            .into_iter()
            .any(|part| self.is_in(target, part)),
            KeptEvents::PointerMove => self
                .state
                .dragged_slider
                .get()
                .is_some_and(|slider| self.is_in(target, slider)),
        }
    }

    fn start_slider_drag(
        &self,
        main_thread: &mut MainThread<'_>,
        pressed_node: NodeRef,
        viewport_x: f64,
    ) -> Option<NodeRef> {
        self.end_slider_drag(main_thread);

        let slider = [Part::Timeline, Part::VolumeArea]
            .into_iter()
            .find(|&slider| self.is_in(pressed_node, slider))?;

        // NB: A slider that has nothing to set, such as the timeline of media that is not seekable, is dragged as well,
        //     so that it keeps the events of the pointer until the release.
        self.state.dragged_slider.set(Some(slider));
        if slider == Part::Timeline && self.timeline_range(main_thread).is_some() {
            let mut scrubbing = Scrubbing::WhilePaused;
            if !media_core(&self.media_element).paused() {
                media::pause(main_thread, self.media_element);
                scrubbing = Scrubbing::WhilePlaying;
            }
            self.state.scrubbing_timeline.set(scrubbing);
        }
        self.continue_slider_drag(main_thread, viewport_x);
        self.submit_pending_scrub_seek(main_thread);
        self.part(slider)
    }

    fn continue_slider_drag(&self, main_thread: &mut MainThread<'_>, viewport_x: f64) {
        match self.state.dragged_slider.get() {
            Some(Part::Timeline) if self.state.scrubbing_timeline.get() != Scrubbing::No => {
                self.scrub_timeline_to(main_thread, viewport_x);
            }
            Some(Part::VolumeArea) => {
                if let Some(slider) = self.part(Part::Volume)
                    && let Some(volume) = progress_along_element(main_thread, slider, viewport_x)
                {
                    self.set_volume(main_thread, volume);
                }
            }
            _ => {}
        }
    }

    fn end_slider_drag(&self, main_thread: &mut MainThread<'_>) {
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

    fn toggle_playback(&self, main_thread: &mut MainThread<'_>) {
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

    fn set_current_time(&self, main_thread: &mut MainThread<'_>, time: f64) {
        media::seek_from_media_controls(main_thread, self.media_element, time);
        self.update_timeline(main_thread);
        self.update_timestamp(main_thread);
        self.show(main_thread);
    }

    fn scrub_timeline_to(&self, main_thread: &mut MainThread<'_>, viewport_x: f64) {
        let Some(range) = self.timeline_range(main_thread) else {
            return;
        };
        let Some(timeline) = self.part(Part::Timeline) else {
            return;
        };
        let Some(progress) = progress_along_element(main_thread, timeline, viewport_x) else {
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

    fn submit_pending_scrub_seek(&self, main_thread: &mut MainThread<'_>) {
        const PREEMPTION_TIMEOUT_MS: i64 = 500;

        let Some(time) = self.state.pending_scrub_seek_time.take() else {
            return;
        };
        self.state
            .scrub_seek_preemption_timer
            .get_or_init(|| {
                ElementTimer::new(self.host, PREEMPTION_TIMEOUT_MS, |main_thread, host| {
                    if let Some(controls) = controls_of(host) {
                        controls.submit_pending_scrub_seek(main_thread);
                    }
                })
            })
            .timer
            .restart();
        self.set_current_time(main_thread, time);
    }

    fn set_volume(&self, main_thread: &mut MainThread<'_>, volume: f64) {
        set_volume(main_thread, self.media_element, volume.clamp(0.0, 1.0));
        set_muted(main_thread, self.media_element, false);
        self.show(main_thread);
    }

    fn toggle_mute(&self, main_thread: &mut MainThread<'_>) {
        let muted = media_core(&self.media_element).has(MEDIA_MUTED);
        set_muted(main_thread, self.media_element, !muted);
    }

    fn update_play_pause_icon(&self, main_thread: &mut MainThread<'_>) {
        let playing = match self.state.scrubbing_timeline.get() {
            Scrubbing::No => !media_core(&self.media_element).paused(),
            scrubbing => scrubbing == Scrubbing::WhilePlaying,
        };
        self.set_part_class(main_thread, Part::PlayPauseIcon, "playing", playing);
    }

    fn timeline_range(&self, main_thread: &mut MainThread<'_>) -> Option<TimelineRange> {
        let (start, end) = seekable_range(main_thread, self.media_element)?;
        let range = TimelineRange { start, end };
        (start.is_finite() && end.is_finite() && range.span() > 0.0).then_some(range)
    }

    fn update_timeline(&self, main_thread: &mut MainThread<'_>) {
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

        let Some(track) = self.part(Part::TimelineTrack) else {
            return;
        };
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
        // NB: The elements of the ranges follow the fill of the timeline, which is the first child of the track.
        let mut previous = track.first_child();
        for (index, &(left, width)) in buffered_ranges.iter().enumerate() {
            let element = previous.and_then(NodeRef::next_sibling).unwrap_or_else(|| {
                let element = append_div(main_thread, track, "timeline-buffered");
                let block = Utf16String::from_ascii(b"block");
                hooks::set_inline_style_property(main_thread, element, property_id::DISPLAY, Some(&block));
                element
            });
            if shown_ranges.get(index) != Some(&(left, width)) {
                set_length_percentage(main_thread, element, property_id::LEFT, left);
                set_length_percentage(main_thread, element, property_id::WIDTH, width);
            }
            previous = Some(element);
        }
        self.state.buffered_ranges.replace(buffered_ranges);
    }

    fn set_timeline_progress(&self, main_thread: &mut MainThread<'_>, progress: f64) {
        if self.state.last_timeline_progress.replace(progress) != progress
            && let Some(fill) = self.part(Part::TimelineFill)
        {
            set_length_percentage(main_thread, fill, property_id::WIDTH, progress);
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

    fn update_timestamp(&self, main_thread: &mut MainThread<'_>) {
        if !self.timeline_is_shown(main_thread) {
            return;
        }
        let time = match (self.state.scrubbing_timeline.get(), self.state.last_timestamp.get()) {
            (Scrubbing::WhilePaused | Scrubbing::WhilePlaying, Some((time, _))) => time,
            _ => current_time(main_thread, self.media_element).round_ties_even() as i64,
        };
        self.set_timestamp(main_thread, time);
    }

    fn set_timestamp(&self, main_thread: &mut MainThread<'_>, time: i64) {
        // NB: A duration that is not a number shows as zero.
        let duration = media_core(&self.media_element).duration.get();
        let duration = (!duration.is_infinite()).then(|| duration.round_ties_even() as i64);
        if self.state.last_timestamp.replace(Some((time, duration))) == Some((time, duration)) {
            return;
        }
        let (Some(timestamp_element), Some(duration_element)) = (self.part(Part::Timestamp), self.part(Part::Duration))
        else {
            return;
        };

        // A Picture-in-Picture window's player shows the time and the duration on either side of its timeline.
        if self.is_picture_in_picture_player() {
            let duration = duration.map_or_else(String::new, |duration| digital_time(duration, 1));
            replace_all_text(
                main_thread,
                timestamp_element,
                &Utf16String::from_utf8(&digital_time(time, 1)),
            );
            replace_all_text(main_thread, duration_element, &Utf16String::from_utf8(&duration));
            return;
        }

        let mut timestamp = digital_time(time, 2);
        if let Some(duration) = duration {
            timestamp = format!("{timestamp} / {}", digital_time(duration, 2));
        }
        replace_all_text(main_thread, timestamp_element, &Utf16String::from_utf8(&timestamp));
    }

    fn update_volume_and_mute_indicator(&self, main_thread: &mut MainThread<'_>) {
        let core = media_core(&self.media_element);
        let volume = core.volume.get();
        let has_audio = (ops().has_audio_track)(self.media_element.cell());
        let muted = !has_audio || core.has(MEDIA_MUTED);

        if let Some(fill) = self.part(Part::VolumeFill) {
            set_length_percentage(main_thread, fill, property_id::WIDTH, if muted { 0.0 } else { volume });
        }
        self.set_part_class(main_thread, Part::MuteButton, "high", volume > 0.5);
        self.set_part_class(main_thread, Part::MuteButton, "low", volume > 0.0 && volume <= 0.5);
        self.set_part_class(main_thread, Part::MuteButton, "muted", muted);
        self.set_part_class(main_thread, Part::VolumeArea, "hidden", !has_audio);
    }

    fn update_fullscreen_icon(&self, main_thread: &mut MainThread<'_>) {
        self.set_part_class(
            main_thread,
            Part::FullscreenIcon,
            "fullscreen",
            fullscreen_flag(self.host),
        );
    }

    fn update_placeholder_visibility(&self, main_thread: &mut MainThread<'_>) {
        if let Some(placeholder) = self.part(Part::PlaceholderCircle) {
            let display: &[u8] = if self.should_show_placeholder(main_thread) {
                b"flex"
            } else {
                b"none"
            };
            let display = Utf16String::from_ascii(display);
            hooks::set_inline_style_property(main_thread, placeholder, property_id::DISPLAY, Some(&display));
        }
    }

    fn should_show_placeholder(&self, main_thread: &mut MainThread<'_>) -> bool {
        self.part(Part::PlaceholderCircle).is_some()
            && !is_picture_in_picture_element(self.host)
            && html_video_element::current_representation(main_thread, self.media_element)
                != VideoRepresentation::VideoFrame
    }

    fn show(&self, main_thread: &mut MainThread<'_>) {
        const HOVER_TIMEOUT_MS: i64 = 1000;

        self.set_part_class(main_thread, Part::ControlBar, "visible", true);

        if !self.state.control_bar_is_shown.replace(true) {
            self.update_timeline(main_thread);
            self.update_timestamp(main_thread);
            self.request_timeline_update(main_thread);
            self.control_bar_visibility_changed(main_thread);
        }

        self.state
            .hover_timer
            .get_or_init(|| {
                ElementTimer::new(self.host, HOVER_TIMEOUT_MS, |main_thread, host| {
                    if let Some(controls) = controls_of(host) {
                        controls.hide(main_thread);
                    }
                })
            })
            .timer
            .restart();
    }

    fn hide(&self, main_thread: &mut MainThread<'_>) {
        if self.state.dragged_slider.get().is_some()
            || self.state.hovering_controls.get()
            || self.state.picture_in_picture_window_controls_in_use.get()
            || self.should_show_placeholder(main_thread)
        {
            return;
        }

        self.set_part_class(main_thread, Part::ControlBar, "visible", false);
        if let Some(hover) = self.state.hover_timer.get() {
            hover.timer.stop();
        }
        self.state.control_bar_is_shown.set(false);
        self.control_bar_visibility_changed(main_thread);
    }

    // The browser's controls over a Picture-in-Picture window show while its player's do, and the player's stay shown
    // while the browser's are hovered, so that the two fade together.
    fn control_bar_visibility_changed(&self, main_thread: &mut MainThread<'_>) {
        if self.is_picture_in_picture_player() {
            let is_shown = f64::from(u8::from(self.state.control_bar_is_shown.get()));
            hooks::media_step(
                main_thread,
                self.host,
                MediaStep::PictureInPicturePlayerControlsVisibilityChanged,
                is_shown,
            );
        }
    }

    fn update_statistics_visibility(&self, main_thread: &mut MainThread<'_>) {
        let shown = shows_statistics(self.host);
        self.set_part_class(main_thread, Part::Container, "statistics-shown", shown);
        if !shown {
            self.state.statistics.take();
            if let Some(content) = self.part(Part::StatisticsContent) {
                remove_all_children(main_thread, content, false);
            }
        } else if self.state.statistics.borrow().is_empty() {
            self.refresh_statistics(main_thread);
        }
        update_debug_info_reports(main_thread, self.media_element);
    }

    fn statistics_text_is_selected(&self, main_thread: &MainThread<'_>) -> bool {
        let Some(selection) = get_selection(self.host.document()) else {
            return false;
        };
        !selection.is_collapsed_steps(main_thread)
            && [selection.anchor_point(main_thread), selection.focus_point(main_thread)]
                .into_iter()
                .flatten()
                .any(|(node, _)| self.is_in(node, Part::StatisticsPanel))
    }

    fn refresh_statistics(&self, main_thread: &mut MainThread<'_>) {
        let Some(content) = self.part(Part::StatisticsContent) else {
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

        fn append_text(main_thread: &mut MainThread<'_>, parent: NodeRef, class: &str, text: &str) {
            let element = append_div(main_thread, parent, class);
            replace_all_text(main_thread, element, &Utf16String::from_utf8(text));
        }
        fn append_rows(main_thread: &mut MainThread<'_>, parent: NodeRef, rows: &[MediaStatisticsRow]) {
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
fn handle_event(main_thread: &mut MainThread<'_>, host: NodeRef, event: EventRef) {
    let Some(controls) = controls_of(host) else {
        return;
    };
    let target = event.current_target_node();
    let is_at = |part| target.is_some() && target == controls.part(part);

    match event.type_raw() {
        ak::fly_string_raw!("keydown") => {
            let key = (event_hooks(main_thread).key_code)(event.cell());
            if !key.is_some_and(|key| controls.handle_keydown(main_thread, key)) {
                return;
            }
        }
        ak::fly_string_raw!("click") => {
            if is_at(Part::PlayButton) || is_at(Part::VideoOverlay) {
                controls.toggle_playback(main_thread);
            } else if is_at(Part::MuteButton) {
                controls.toggle_mute(main_thread);
            } else if is_at(Part::FullscreenButton) {
                toggle_fullscreen(main_thread, host);
            } else if is_at(Part::ExitPictureInPictureButton) {
                // The placeholder of a video playing in Picture-in-Picture brings it back to the page.
                if is_picture_in_picture_element(host) {
                    step(main_thread, host, MediaStep::ExitPictureInPicture);
                }
            } else if is_at(Part::StatisticsCopyButton) {
                let text = media_statistics::as_text(&controls.state.statistics.borrow());
                // SAFETY: The host is live, and the text is lent for the call.
                unsafe { web_html_media_element_copy_statistics(host, ak::Span::new(text.as_bytes())) };
            } else if is_at(Part::StatisticsCloseButton) {
                set_showing_statistics(main_thread, host, false);
            }
        }
        ak::fly_string_raw!("dblclick") => {
            if controls.part(Part::FullscreenButton).is_some() {
                toggle_fullscreen(main_thread, host);
            }
        }
        // The controls of a video show while a pointer moves over it, and stay while it is over them.
        ak::fly_string_raw!("mouseleave") if target == Some(host) => controls.hide(main_thread),
        event_type => {
            if target != Some(host) {
                let is_entered = event_type == ak::fly_string_raw!("mouseenter");
                controls.state.hovering_controls.set(is_entered);
            }
            controls.show(main_thread);
        }
    }
    event.set_the_canceled_flag();
}

fn set_showing_statistics(main_thread: &mut MainThread<'_>, host: NodeRef, shows: bool) {
    if shows_statistics(host) != shows {
        media_core(&host).set(MEDIA_SHOWS_STATISTICS, shows);
        update(main_thread, host);
    }
}

/// See [`set_showing_statistics`], for C++.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_media_set_showing_statistics(element: EntryNode<'_>, shows: bool) {
    let (mut main_thread, element) = element.enter();
    set_showing_statistics(&mut main_thread, element, shows);
}

/// See [`update`], for C++.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_media_update_controls(element: EntryNode<'_>) {
    let (mut main_thread, element) = element.enter();
    update(&mut main_thread, element);
}

/// Notes whether the user uses the browser's controls over the Picture-in-Picture window whose player `player` is.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_media_set_picture_in_picture_window_controls_in_use(player: EntryNode<'_>, in_use: bool) {
    let (mut main_thread, player) = player.enter();
    if let Some(controls) = controls_of(player).filter(Controls::is_picture_in_picture_player) {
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
    let (mut main_thread, node) = main_thread_and_node(cx, pressed_node);
    let host = media_element_with_controls_around(node)?;
    let slider = controls_of(host)?.start_slider_drag(&mut main_thread, node, viewport_x)?;
    Some(DraggedSlider {
        host: NonNull::from(host.cell()),
        slider: NonNull::from(slider.cell()),
    })
}

/// Goes on with the drag of a slider of the media controls of `host`, if one is dragged, to `viewport_x`.
pub fn continue_slider_drag(cx: impl OnMainThread, host: &NodeCell, viewport_x: f64) {
    let (mut main_thread, host) = main_thread_and_node(cx, host);
    if let Some(controls) = controls_of(host) {
        controls.continue_slider_drag(&mut main_thread, viewport_x);
    }
}

/// Ends the drag of a slider of the media controls of `host`, if one is dragged, which leaves the slider where it is.
pub fn end_slider_drag(cx: impl OnMainThread, host: &NodeCell) {
    let (mut main_thread, host) = main_thread_and_node(cx, host);
    if let Some(controls) = controls_of(host) {
        controls.end_slider_drag(&mut main_thread);
    }
}
