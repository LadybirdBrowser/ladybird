/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2023-2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2025-2026, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps of media elements that run over the media data of their media resource: the decisions of the resource
//! fetch algorithm about when to fetch, the media data processing steps list, the dedicated media source failure steps,
//! the ready state that the buffered media data gives, and whether an element keeps itself alive.
//! https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
//!
//! C++ keeps the fetch, which the steps here reach through hooks::media_step() and hooks::set_media_error(), and the
//! playback manager that decodes the media data, which it lends through hooks::media_playback_manager().

use core::ptr::NonNull;
use std::rc::Rc;

use ak::Utf16StringUnits;
use ak::time::Duration;
use libgc_api::WeakImpl;
use libmedia_rust::playback_states::available_data::AvailableData;
use libmedia_rust::playback_states::playback_state::PlaybackState;

use crate::dom::hooks;
use crate::dom::hooks::MediaStep;
use crate::dom::hooks::MediaTask;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::equals_ignoring_ascii_case;
use crate::html::media::HAVE_CURRENT_DATA;
use crate::html::media::HAVE_ENOUGH_DATA;
use crate::html::media::HAVE_FUTURE_DATA;
use crate::html::media::HAVE_METADATA;
use crate::html::media::HAVE_NOTHING;
use crate::html::media::MEDIA_CURRENT_RESOURCE_SELECTION_IS_EXPLICIT;
use crate::html::media::MEDIA_ENDED;
use crate::html::media::MEDIA_ERROR_NONE;
use crate::html::media::MEDIA_HAS_SOURCE_SELECTION;
use crate::html::media::MEDIA_PLAYS_MEDIA_STREAM;
use crate::html::media::MEDIA_SEEKING;
use crate::html::media::MEDIA_WAITING_FOR_AN_IMPLEMENTATION_DEFINED_EVENT;
use crate::html::media::NETWORK_EMPTY;
use crate::html::media::NETWORK_IDLE;
use crate::html::media::NETWORK_LOADING;
use crate::html::media::NETWORK_NO_SOURCE;
use crate::html::media::is_eligible_for_autoplay;
use crate::html::media::media_core;
use crate::html::media::media_duration_in_seconds;
use crate::html::media::media_element;
use crate::html::media::playback_manager;
use crate::html::media::queue_task;
use crate::html::media::seek_element_accurately;
use crate::html::media::set_delaying_the_load_event;
use crate::html::media::set_duration;
use crate::html::media::set_network_state;
use crate::html::media::set_official_playback_position;
use crate::html::media::set_ready_state;
use crate::html::media::set_show_poster;
use crate::html::media::step;
use crate::html::media::with_live_element;
use crate::html::presentational_hints::attribute;
use crate::stage::MainThread;

/// https://html.spec.whatwg.org/multipage/media.html#dom-mediaerror-media_err_network
const MEDIA_ERR_NETWORK: u8 = 2;
/// https://html.spec.whatwg.org/multipage/media.html#dom-mediaerror-media_err_decode
const MEDIA_ERR_DECODE: u8 = 3;
/// https://html.spec.whatwg.org/multipage/media.html#dom-mediaerror-media_err_src_not_supported
const MEDIA_ERR_SRC_NOT_SUPPORTED: u8 = 4;

/// How far the fetch of a media resource got, for the media data processing steps list.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(dead_code, reason = "C++ constructs the variants")]
pub enum MediaFetchingStatus {
    /// Media data arrived, and more may follow.
    Ongoing,
    /// The entire media resource has been fetched.
    Complete,
    /// The connection was interrupted.
    Interrupted,
}

fn fire_event(main_thread: &mut MainThread<'_>, element: NodeRef, event: MediaTask) {
    hooks::media_step(main_thread, element, MediaStep::FireEvent, f64::from(event as u8));
}

fn set_error(main_thread: &mut MainThread<'_>, element: NodeRef, code: u8, message: usize) {
    hooks::set_media_error(main_thread, element, code, message);
}

/// https://html.spec.whatwg.org/multipage/media.html#attr-media-preload
fn preload_attribute_is_in_none_state(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    let element = element
        .read(main_thread)
        .as_element()
        .expect("a media element is an element");
    attribute(element, ak::fly_string_raw!("preload"))
        .is_some_and(|preload| equals_ignoring_ascii_case(preload.units(), Utf16StringUnits::Ascii(b"none")))
}

/// https://html.spec.whatwg.org/multipage/media.html#attr-media-preload
fn preload_attribute_is_in_automatic_state(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    // The attribute's empty value default is the Automatic state.
    // NB: The missing value default and invalid value default are the Metadata state, as the spec suggests.
    let element = element
        .read(main_thread)
        .as_element()
        .expect("a media element is an element");
    attribute(element, ak::fly_string_raw!("preload")).is_some_and(|preload| {
        preload.is_empty() || equals_ignoring_ascii_case(preload.units(), Utf16StringUnits::Ascii(b"auto"))
    })
}

/// Whether the download of the media resource of `element` should be suspended.
/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
fn should_suspend_the_download(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    if media_core(&element).error_code.get() != MEDIA_ERROR_NONE {
        return false;
    }

    // NB: Once the media has been played, seeked or had its tracks changed, it is likely to be played again, so we
    //     keep fetching for the rest of the load. Gecko and Blink do the same.
    if !step(main_thread, element, MediaStep::RemoteFetchMaySuspend) {
        return false;
    }

    // NB: The Metadata state hints that fetching the resource metadata, and maybe even the first few frames, is
    //     reasonable. Once something made us fetch in the None state anyway, the same amount is enough there too.
    if preload_attribute_is_in_automatic_state(main_thread, element) {
        return false;
    }

    // NB: A media element that is playing, seeking or about to autoplay needs data regardless of the hint. As with the
    //     None state, autoplay that isn't allowed to play doesn't keep the download going.
    let core = media_core(&element);
    if !core.paused() || core.has(MEDIA_SEEKING) {
        return false;
    }
    if is_eligible_for_autoplay(main_thread, element) && step(main_thread, element, MediaStep::IsAllowedToPlay) {
        return false;
    }

    media_core(&element).ready_state.get() >= HAVE_CURRENT_DATA
}

/// Whether the resource fetch algorithm of `element` runs its optional substeps that wait for an
/// implementation-defined event before it fetches the resource, as the preload attribute in its None state suggests.
/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
fn should_wait_for_an_implementation_defined_event_before_fetching_the_resource(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
) -> bool {
    // INTEROP: This is not specified, but matches Chromium and Firefox. An explicit load() call requests that loading
    //          start, so do not run the optional preload=none deferral steps.
    if media_core(&element).has(MEDIA_CURRENT_RESOURCE_SELECTION_IS_EXPLICIT) {
        return false;
    }

    if !preload_attribute_is_in_none_state(main_thread, element) {
        return false;
    }

    if !media_core(&element).paused() {
        return false;
    }

    if is_eligible_for_autoplay(main_thread, element) && step(main_thread, element, MediaStep::IsAllowedToPlay) {
        return false;
    }

    true
}

/// The optional substeps of the resource fetch algorithm of `element` in its remote mode, for the fetch that
/// `fetch_generation` names.
/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
fn wait_for_an_implementation_defined_event_before_fetching_the_resource(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    fetch_generation: u32,
) {
    media_core(&element).set(MEDIA_WAITING_FOR_AN_IMPLEMENTATION_DEFINED_EVENT, true);

    // 1. Set the networkState to NETWORK_IDLE.
    set_network_state(main_thread, element, NETWORK_IDLE);

    // 2. Queue a media element task given the media element to fire an event named suspend at the element.
    hooks::queue_media_element_task(
        main_thread,
        element,
        MediaTask::FireSuspendWhileWaitingForAnImplementationDefinedEvent,
        u64::from(fetch_generation),
    );

    // 3. Queue a media element task given the media element to set the element's delaying-the-load-event flag to
    //    false. This stops delaying the load event.
    hooks::queue_media_element_task(
        main_thread,
        element,
        MediaTask::StopDelayingTheLoadEventWhileWaitingForAnImplementationDefinedEvent,
        u64::from(fetch_generation),
    );

    // 4. Wait for the task to be run.
    // 5. Wait for an implementation-defined event (e.g., the user requesting that the media element begin playback).
    // NB: Step 4 is implemented by letting the media element task queued above clear the load event delayer. Step 5 is
    //     represented by the MEDIA_WAITING_FOR_AN_IMPLEMENTATION_DEFINED_EVENT flag; the callers of
    //     continue_fetching_the_resource_after_an_implementation_defined_event() provide our implementation-defined
    //     events.
}

/// Whether the resource fetch algorithm of `element` still waits for an implementation-defined event in the fetch
/// that `fetch_generation` names.
fn still_waits_for_an_implementation_defined_event(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    fetch_generation: u64,
) -> bool {
    #[allow(clippy::cast_precision_loss)]
    let fetch_generation = fetch_generation as f64;
    hooks::media_step(
        main_thread,
        element,
        MediaStep::IsCurrentFetchGeneration,
        fetch_generation,
    ) && media_core(&element).has(MEDIA_WAITING_FOR_AN_IMPLEMENTATION_DEFINED_EVENT)
}

/// The steps of the resource fetch algorithm of `element` after it waited for an implementation-defined event.
/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
pub(crate) fn continue_fetching_the_resource_after_an_implementation_defined_event(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
) {
    let core = media_core(&element);
    if !core.has(MEDIA_WAITING_FOR_AN_IMPLEMENTATION_DEFINED_EVENT) {
        return;
    }

    core.set(MEDIA_WAITING_FOR_AN_IMPLEMENTATION_DEFINED_EVENT, false);

    // 6. Set the element's delaying-the-load-event flag back to true (this delays the load event again, in case it
    //    hasn't been fired yet).
    if !step(main_thread, element, MediaStep::NodeDocumentIsCompletelyLoaded) {
        set_delaying_the_load_event(main_thread, element, true);
    }

    // 7. Set the networkState to NETWORK_LOADING.
    set_network_state(main_thread, element, NETWORK_LOADING);

    step(main_thread, element, MediaStep::FetchTheEntireRemoteResource);
}

/// The steps that run where the fatal errors of the media data processing steps list occur after the user agent has
/// established whether the current media resource is usable (i.e. once the media element's readyState attribute is no
/// longer HAVE_NOTHING), with `code` and `message` for the MediaError.
/// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
fn fatal_error_after_metadata(main_thread: &mut MainThread<'_>, element: NodeRef, code: u8, message: usize) {
    // 1. The user agent should cancel the fetching process.
    step(main_thread, element, MediaStep::CancelTheFetchingProcess);

    // 2. Set the error attribute to the result of creating a MediaError with MEDIA_ERR_NETWORK (or MEDIA_ERR_DECODE).
    set_error(main_thread, element, code, message);

    // 3. Set the element's networkState attribute to the NETWORK_IDLE value.
    set_network_state(main_thread, element, NETWORK_IDLE);

    // 4. Set the element's delaying-the-load-event flag to false. This stops delaying the load event.
    set_delaying_the_load_event(main_thread, element, false);

    // 5. Fire an event named error at the media element.
    fire_event(main_thread, element, MediaTask::FireError);

    // 6. Abort the overall resource selection algorithm.
    // NB: Cancelling the fetching process stops the resource selection algorithm when the error is set.
}

/// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
fn process_media_data(main_thread: &mut MainThread<'_>, element: NodeRef, fetching_status: MediaFetchingStatus) {
    match fetching_status {
        // -> Once the entire media resource has been fetched (but potentially before any of it has been decoded)
        MediaFetchingStatus::Complete => {
            // Fire an event named progress at the media element.
            fire_event(main_thread, element, MediaTask::FireProgress);

            // AD-HOC: Don't reset network state to idle if a new load started. The remote fetch data is installed in
            //         a task after the load starts, so a check that there is one suffices.
            if !step(main_thread, element, MediaStep::HasRemoteFetch) {
                return;
            }

            // Set the networkState to NETWORK_IDLE and fire an event named suspend at the media element.
            set_network_state(main_thread, element, NETWORK_IDLE);
            fire_event(main_thread, element, MediaTask::FireSuspend);

            update_ready_state(main_thread, element);
        }
        MediaFetchingStatus::Ongoing => {
            // If the user agent ever discards any media data and then needs to resume the network activity to obtain
            // it again, then it must queue a media element task given the media element to set the networkState to
            // NETWORK_LOADING.
            queue_task(main_thread, element, MediaTask::SetNetworkStateToLoadingForMediaData);

            // While the load is not suspended (see below), every 350ms (±200ms) or for every byte received, whichever
            // is least frequent, queue a media element task given the media element to:
            if step(main_thread, element, MediaStep::ProgressEventIsDue) {
                if !step(main_thread, element, MediaStep::DownloadIsSuspended) {
                    step(main_thread, element, MediaStep::RecordProgressEventTime);
                    // FIXME: 1. Set the element's is currently stalled to false.
                    // 2. Fire an event named progress at the element.
                    queue_task(main_thread, element, MediaTask::FireProgress);
                }

                update_ready_state(main_thread, element);
            }
        }
        // -> If the connection is interrupted after some media data has been received, causing the user agent to give
        //    up trying to fetch the resource
        MediaFetchingStatus::Interrupted => {
            // Fatal network errors that occur after the user agent has established whether the current media resource
            // is usable (i.e. once the media element's readyState attribute is no longer HAVE_NOTHING) must cause the
            // user agent to execute the following steps:
            if media_core(&element).ready_state.get() > HAVE_NOTHING {
                assert_eq!(media_core(&element).error_code.get(), MEDIA_ERROR_NONE);
                let message = ak::Utf16String::from_ascii(b"Connection interrupted");
                fatal_error_after_metadata(main_thread, element, MEDIA_ERR_NETWORK, message.raw_identity());
            } else {
                // NB: Before the metadata is known, only the end of the stream lets the demuxer finish or fail.
                step(main_thread, element, MediaStep::CloseRemoteStream);
            }
        }
    }

    // FIXME: -> If the media data fetching process is aborted by the user
    // FIXME: -> If the media data can be fetched but has non-fatal errors or uses, in part, codecs that are
    //           unsupported, preventing the user agent from rendering the content completely correctly but not
    //           preventing playback altogether
    // FIXME: -> If the media resource is found to declare a media-resource-specific text track that the user agent
    //           supports
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-have_enough_data
fn waiting_longer_will_not_result_in_further_data_being_obtained(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
) -> bool {
    media_core(&element).network_state.get() == NETWORK_IDLE
        && step(main_thread, element, MediaStep::DownloadIsSuspended)
}

/// https://w3c.github.io/media-source/#buffer-monitoring
pub(crate) fn update_ready_state(main_thread: &mut MainThread<'_>, element: NodeRef) {
    // AD-HOC: This method is invoked by our versions of the following Media Source Extensions algorithms to fulfill
    //         the necessary changes to the ready state.
    //          - https://w3c.github.io/media-source/#sourcebuffer-coded-frame-processing (steps 2-4)
    //          - https://w3c.github.io/media-source/#sourcebuffer-coded-frame-removal (step 3.5)
    //          - https://w3c.github.io/media-source/#sourcebuffer-init-segment-received (steps 8-9)
    //         We intentionally share this logic between local and remote playback, since it's the most specified
    //         algorithm regarding ready states during playback.

    let Some(playback_manager) = playback_manager(main_thread, element) else {
        return;
    };

    // https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
    // The User Agent MUST always play the current data from the MediaStream and MUST NOT buffer.
    // NB: The current data is there for any position, as silence or black where the tracks have none, so a stream has
    //     enough data once it has its metadata. Its buffered ranges are empty, and say nothing of that.
    if media_core(&element).has(MEDIA_PLAYS_MEDIA_STREAM) {
        return;
    }

    // AD-HOC: The playback manager reports a seek's target as the current position before the seek has been decided,
    //         but the seek only sets the current playback position, which informs the ready state after queuing the
    //         seeking event.
    if playback_manager.state() == PlaybackState::BeginningSeek {
        return;
    }

    // -> If the HTMLMediaElement's readyState attribute is HAVE_NOTHING:
    if media_core(&element).ready_state.get() == HAVE_NOTHING {
        // 1. Abort these steps.
        return;
    }

    // -> If HTMLMediaElement's buffered does not contain a TimeRanges for the current playback position:
    let current_time = playback_manager.current_time();
    let current_range = playback_manager
        .buffered_time_ranges()
        .time_ranges
        .range_at_or_after(current_time);
    let current_range_end = current_range.map_or(Duration::zero(), |range| range.end);
    let available_data = playback_manager.available_data();
    drop(playback_manager);
    if available_data == AvailableData::None || (available_data == AvailableData::Current && current_range.is_none()) {
        // 1. Set the HTMLMediaElement's readyState attribute to HAVE_METADATA.
        set_ready_state(main_thread, element, HAVE_METADATA);
        // 2. Abort these steps.
        return;
    }

    // FIXME: It may be worth turning this into a heuristic based on the rate of change of the playback position and
    //        the buffered head.
    const HAVE_ENOUGH_DATA_DURATION_IN_NANOSECONDS: i64 = 5_000_000_000;

    let playable_duration = Duration::zero().max(current_range_end - current_time).to_nanoseconds();
    let is_buffered_to_end_of_media = current_range_end.to_seconds_f64() >= media_core(&element).duration.get();

    // AD-HOC: HAVE_ENOUGH_DATA also applies once "waiting longer will not result in further data being obtained".
    let has_enough_data_while_suspended =
        waiting_longer_will_not_result_in_further_data_being_obtained(main_thread, element);

    // -> If HTMLMediaElement's buffered contains a TimeRanges that includes the current playback position and
    //    enough data to ensure uninterrupted playback:
    if available_data == AvailableData::Future
        && (playable_duration >= HAVE_ENOUGH_DATA_DURATION_IN_NANOSECONDS
            || is_buffered_to_end_of_media
            || has_enough_data_while_suspended)
    {
        // 1. Set the HTMLMediaElement's readyState attribute to HAVE_ENOUGH_DATA.
        set_ready_state(main_thread, element, HAVE_ENOUGH_DATA);

        // 2. Playback may resume at this point if it was previously suspended by a transition to HAVE_CURRENT_DATA.
        // NB: Playback will have resumed due to PlaybackManager exiting buffering/seeking.

        // 3. Abort these steps.
        return;
    }

    // -> If HTMLMediaElement's buffered contains a TimeRanges that includes the current playback position and
    //    some time beyond the current playback position:
    if available_data == AvailableData::Future && playable_duration > 0 {
        // 1. Set the HTMLMediaElement's readyState attribute to HAVE_FUTURE_DATA.
        set_ready_state(main_thread, element, HAVE_FUTURE_DATA);

        // 2. Playback may resume at this point if it was previously suspended by a transition to HAVE_CURRENT_DATA.
        // NB: Playback will have resumed due to PlaybackManager exiting buffering/seeking.

        // 3. Abort these steps.
        return;
    }

    // -> If HTMLMediaElement's buffered contains a TimeRanges that ends at the current playback position and
    //    does not have a range covering the time immediately after:
    // 1. Set the HTMLMediaElement's readyState attribute to HAVE_CURRENT_DATA.
    set_ready_state(main_thread, element, HAVE_CURRENT_DATA);

    // 2. Playback is suspended at this point since the media element doesn't have enough data to advance the media
    //    timeline.
    // NB: Playback is suspended by PlaybackManager being in buffering/seeking states.

    // 3. Abort these steps.
}

/// The steps of the media data processing steps list once enough of the media data has been fetched to determine the
/// duration of the media resource, its dimensions, and other metadata, where `source_is_remote` says whether the
/// resource fetch algorithm runs in its remote mode.
/// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
fn metadata_parsed(main_thread: &mut MainThread<'_>, element: NodeRef, source_is_remote: bool) {
    // AD-HOC: After selecting a track, the resource selection algorithm in its children mode needs to go on no more.
    let core = media_core(&element);
    core.set(MEDIA_HAS_SOURCE_SELECTION, false);
    core.source_candidate.set(None);
    core.node_before_pointer.set(None);

    // FIXME: 1. Establish the media timeline for the purposes of the current playback position and the earliest
    //           possible position, based on the media data.
    // 2. Update the timeline offset to the date and time that corresponds to the zero time in the media timeline
    //    established in the previous step, if any. If no explicit time and date is given by the media resource, the
    //    timeline offset must be set to Not-a-Number (NaN).
    let timeline_offset = playback_manager(main_thread, element)
        .expect("the element has a playback manager")
        .start_time_realtime();
    #[allow(clippy::cast_precision_loss)]
    let timeline_offset = timeline_offset.map_or(f64::NAN, |time| time.milliseconds_since_epoch() as f64);
    media_core(&element).timeline_offset.set(timeline_offset);

    // 3. Set the current playback position and the official playback position to the earliest possible position.
    // NB: The current playback position is read live from the freshly-created playback manager, which starts at the
    //     earliest possible position.
    let earliest_possible_position = playback_manager(main_thread, element)
        .expect("the element has a playback manager")
        .earliest_possible_position()
        .to_seconds_f64();
    set_official_playback_position(main_thread, element, earliest_possible_position);

    // 4. Update the duration attribute with the time of the last frame of the resource, if known, on the media
    //    timeline established above. If it is not known (e.g. a stream that is in principle infinite), update the
    //    duration attribute to the value positive Infinity.
    // NB: In local mode, the MediaSource spec itself dictates how the duration changes.
    if source_is_remote {
        let duration = media_duration_in_seconds(
            playback_manager(main_thread, element)
                .expect("the element has a playback manager")
                .duration(),
        );
        set_duration(main_thread, element, duration, None);

        // NB: Register the duration change handler here so that we don't set the duration when the playback manager
        //     updates the duration after parsing.
        follow_duration_changes_of_playback_manager(main_thread, element);
    }

    // 5. For video elements, set the videoWidth and videoHeight attributes, and queue a media element task given the
    //    media element to fire an event named resize at the media element.
    step(
        main_thread,
        element,
        MediaStep::SetVideoDimensionsFromSelectedVideoTrack,
    );

    // 6. Set the readyState attribute to HAVE_METADATA.
    set_ready_state(main_thread, element, HAVE_METADATA);

    // 7. Let jumped be false.
    // 8. If the media element's default playback start position is greater than zero, then seek to that time, and let
    //    jumped be true.
    let default_playback_start_position = media_core(&element).default_playback_start_position.get();
    let _jumped = if default_playback_start_position > 0.0 {
        seek_element_accurately(main_thread, element, default_playback_start_position);
        true
    } else {
        false
    };

    // 9. Set the media element's default playback start position to zero.
    media_core(&element).default_playback_start_position.set(0.0);

    // FIXME: 10. Let the initial playback position be 0.
    // FIXME: 11. If either the media resource or the URL of the current media resource indicate a particular start
    //            time, then set the initial playback position to that time and, if jumped is still false, seek to that
    //            time.

    // 12. If there is no enabled audio track, then enable an audio track. This will cause a change event to be fired.
    step(main_thread, element, MediaStep::EnableAnAudioTrackIfNoneIsEnabled);

    // 13. If there is no selected video track, then select a video track. This will cause a change event to be fired.
    step(main_thread, element, MediaStep::SelectAVideoTrackIfNoneIsSelected);

    // AD-HOC: Now that we've enabled one of each available track type, the playback manager can be started. If this
    //         causes the playback manager to exit the initial state, the ready state should change.
    playback_manager(main_thread, element)
        .expect("the element has a playback manager")
        .start();
    update_ready_state(main_thread, element);
}

fn follow_duration_changes_of_playback_manager(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let playback_manager = playback_manager(main_thread, element).expect("the element has a playback manager");
    // SAFETY: The element is a live cell, and this runs on the main thread, which owns its heap.
    let weak_element = unsafe { WeakImpl::for_cell(NonNull::from(element.cell()).cast()) };
    playback_manager.set_on_duration_change(Some(Rc::new(move |duration| {
        with_live_element(&weak_element, |main_thread, element| {
            set_duration(main_thread, element, media_duration_in_seconds(duration), None);
        });
    })));
}

/// https://html.spec.whatwg.org/multipage/media.html#dedicated-media-source-failure-steps
///
/// Runs the steps up to rejecting the pending play promises, which the caller took, and answers whether the steps go
/// on.
fn dedicated_media_source_failure_steps(main_thread: &mut MainThread<'_>, element: NodeRef, message: usize) -> bool {
    // 1. Set the error attribute to the result of creating a MediaError with MEDIA_ERR_SRC_NOT_SUPPORTED.
    set_error(main_thread, element, MEDIA_ERR_SRC_NOT_SUPPORTED, message);

    // NB: Detach the attached MediaSource before the next step forgets the tracks, which drops the playback manager
    //     the MediaSource talks to. Otherwise the MediaSource stays attached and "open" with nothing behind it, and the
    //     next duration change or addSourceBuffer() call reaches a playback manager the element no longer has.
    //     The MSE spec writes its detach algorithm for the transition to NETWORK_EMPTY, and these steps end at the
    //     NETWORK_NO_SOURCE state. But the note under that algorithm says it MAY also run on resource fetch algorithm
    //     failures, which is what brings us here, excepting only the fetch algorithm's "Final step". WebKit/Blink
    //     detach in these steps too: Blink NoneSupported()/CloseMediaSource(), WebKit
    //     noneSupported()/detachMediaSource(). The HTML spec still has no such call; the two issues below track that.
    //     https://w3c.github.io/media-source/#mediasource-detach
    //     https://github.com/w3c/media-source/issues/18
    //     https://github.com/whatwg/html/issues/1098
    step(main_thread, element, MediaStep::DetachAttachedMediaSource);

    // 2. Forget the media element's media-resource-specific tracks.
    step(main_thread, element, MediaStep::ForgetMediaResourceSpecificTracks);

    // 3. Set the element's networkState attribute to the NETWORK_NO_SOURCE value.
    set_network_state(main_thread, element, NETWORK_NO_SOURCE);

    // 4. Set the element's show poster flag to true.
    set_show_poster(main_thread, element, true);

    // 5. Fire an event named error at the media element.
    fire_event(main_thread, element, MediaTask::FireError);

    // NB: If the error has been reset, that means we've entered the media element load algorithm within the error
    //     event handler. If that's the case, as part of the resource selection algorithm, these steps must abort.
    media_core(&element).error_code.get() != MEDIA_ERROR_NONE
}

/// Whether `element` keeps itself alive.
/// https://html.spec.whatwg.org/multipage/media.html#playing-the-media-resource
fn should_be_kept_alive(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    // Media elements must not stop playing just because all references to them have been removed; only once a media
    // element is in a state where no further audio could ever be played by that element may the element be garbage
    // collected.
    // NB: Playback stops while the node document is not fully active, and resumes only if something reaches the
    //     element. Document observers learn that the document stopped being fully active while it unloads, when it is
    //     still its navigable's active document, and pause the element then. Nothing reconsiders the element after the
    //     unload, so it must stop keeping itself alive as soon as the observers are told.
    if !step(
        main_thread,
        element,
        MediaStep::NodeDocumentIsFullyActiveForItsObservers,
    ) {
        return false;
    }

    // NB: The load may still fire events, and reach the readyState at which the element starts playing.
    if step(main_thread, element, MediaStep::IsDelayingTheLoadEvent) {
        return true;
    }

    // NB: The fetch may still fire events, e.g. a suspend event whose listener begins playback. An attached
    //     MediaSource keeps the networkState at NETWORK_LOADING for as long as it is open, so it does not count.
    if media_core(&element).network_state.get() == NETWORK_LOADING
        && !step(main_thread, element, MediaStep::HasAttachedMediaSource)
    {
        return true;
    }

    // NB: After an error, only a new load can fire further events or play, and that needs a reference to the element.
    if media_core(&element).error_code.get() != MEDIA_ERROR_NONE {
        return false;
    }

    // NB: Data that has not yet made its way through the pipeline may still raise the readyState.
    if playback_manager(main_thread, element)
        .is_some_and(|playback_manager| !playback_manager.playback_state_is_settled())
    {
        return true;
    }

    // NB: A track that is still being added may still fire events, and raise the readyState.
    if step(main_thread, element, MediaStep::IsAddingMediaStreamTracks) {
        return true;
    }

    let core = media_core(&element);
    if core.has(MEDIA_SEEKING) {
        return true;
    }

    if !core.paused() && !core.has(MEDIA_ENDED) {
        return true;
    }

    // NB: Autoplay starts playback once the readyState reaches HAVE_ENOUGH_DATA.
    is_eligible_for_autoplay(main_thread, element)
        && media_core(&element).ready_state.get() != HAVE_ENOUGH_DATA
        && media_core(&element).network_state.get() != NETWORK_EMPTY
}

/// Runs the steps of `task`, a media element task that this module queued for `element`, and answers whether it was
/// one.
pub(crate) fn media_data_task_ran(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    task: MediaTask,
    argument: u64,
) -> bool {
    match task {
        MediaTask::SetNetworkStateToLoadingForMediaData => {
            // NB: Once an error has been set in the meantime, the network state stays where that error left it.
            if media_core(&element).error_code.get() != MEDIA_ERROR_NONE {
                return true;
            }
            // NB: Data that arrives after we suspended the download only satisfies reads that were already waiting for
            //     it, so the download stays suspended.
            if step(main_thread, element, MediaStep::DownloadIsSuspended) {
                return true;
            }
            set_network_state(main_thread, element, NETWORK_LOADING);
        }
        MediaTask::FireSuspendWhileWaitingForAnImplementationDefinedEvent => {
            if still_waits_for_an_implementation_defined_event(main_thread, element, argument) {
                fire_event(main_thread, element, MediaTask::FireSuspend);
            }
        }
        MediaTask::MediaSourceBufferedRangesChanged => {
            process_media_data(main_thread, element, MediaFetchingStatus::Ongoing);
            update_ready_state(main_thread, element);
        }
        MediaTask::StopDelayingTheLoadEventWhileWaitingForAnImplementationDefinedEvent => {
            if still_waits_for_an_implementation_defined_event(main_thread, element, argument) {
                set_delaying_the_load_event(main_thread, element, false);
            }
        }
        _ => return false,
    }
    true
}

/// # Safety
///
/// The node must be a live media element, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_media_should_suspend_the_download(element: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { media_element(element) };
    should_suspend_the_download(&mut main_thread, element)
}

/// Runs the first steps of the resource fetch algorithm of `element` in its remote mode, for the fetch that
/// `fetch_generation` names, and answers whether the caller goes on to fetch the resource.
/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
///
/// # Safety
///
/// As for [`rust_html_media_should_suspend_the_download`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_media_fetch_remote_resource(element: &NodeCell, fetch_generation: u32) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { media_element(element) };

    // 1. Let mode be remote.
    // 2. If the algorithm was invoked with media provider object, then set mode to local.
    // 3. If mode is remote, then let the current media resource be the resource given by the URL record passed to this
    //    algorithm; otherwise, let the current media resource be the resource given by the media provider object.
    //    Either way, the current media resource is now the element's media resource.
    // NB: Mode is already determined to be remote, so only the "mode is remote" steps apply.

    // FIXME: 4. Remove all media-resource-specific text tracks from the media element's list of pending text tracks,
    //           if any.

    // 5. Run the appropriate steps from the following list:
    // -> If mode is remote
    // 1. Optionally, run the following substeps. This is the expected behavior if the user agent intends to not
    //    attempt to fetch the resource until the user requests it explicitly (e.g. as a way to implement the preload
    //    attribute's none keyword).
    if should_wait_for_an_implementation_defined_event_before_fetching_the_resource(&mut main_thread, element) {
        wait_for_an_implementation_defined_event_before_fetching_the_resource(
            &mut main_thread,
            element,
            fetch_generation,
        );
        return false;
    }
    true
}

/// Reacts to a change of the preload or autoplay attribute of `element`.
///
/// # Safety
///
/// As for [`rust_html_media_should_suspend_the_download`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_media_preload_or_autoplay_attribute_changed(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { media_element(element) };
    if media_core(&element).has(MEDIA_WAITING_FOR_AN_IMPLEMENTATION_DEFINED_EVENT)
        && !should_wait_for_an_implementation_defined_event_before_fetching_the_resource(&mut main_thread, element)
    {
        // NB: This is an implementation-defined event. See the NB in
        //     wait_for_an_implementation_defined_event_before_fetching_the_resource().
        continue_fetching_the_resource_after_an_implementation_defined_event(&mut main_thread, element);
    }
    step(&mut main_thread, element, MediaStep::UpdateDownloadSuspension);
    step(&mut main_thread, element, MediaStep::UpdatePendingActivity);
}

/// Runs the media data processing steps list for `element` where its fetch reached `fetching_status`.
///
/// # Safety
///
/// As for [`rust_html_media_should_suspend_the_download`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_media_process_media_data(element: &NodeCell, fetching_status: MediaFetchingStatus) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { media_element(element) };
    process_media_data(&mut main_thread, element, fetching_status);
}

/// Runs the steps of the media data processing steps list for where the media data is corrupted, with `message`, a
/// borrowed string, for the MediaError.
/// https://html.spec.whatwg.org/multipage/media.html#fatal-decode-error
///
/// # Safety
///
/// As for [`rust_html_media_should_suspend_the_download`], and `message` must be a live string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_media_set_decoder_error(element: &NodeCell, message: usize) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { media_element(element) };
    if media_core(&element).error_code.get() != MEDIA_ERROR_NONE {
        return;
    }

    // -> If the media data is corrupted
    // Fatal errors in decoding the media data that occur after the user agent has established whether the current
    // media resource is usable (i.e. once the media element's readyState attribute is no longer HAVE_NOTHING) must
    // cause the user agent to execute the following steps:

    // NB: The playback manager's error handler only takes this branch once the ready state says we have the metadata.
    assert_ne!(media_core(&element).ready_state.get(), HAVE_NOTHING);

    fatal_error_after_metadata(&mut main_thread, element, MEDIA_ERR_DECODE, message);
}

/// Runs the dedicated media source failure steps of `element` with `message`, a borrowed string, for the MediaError,
/// up to rejecting the pending play promises, and answers whether the caller goes on with that.
///
/// # Safety
///
/// As for [`rust_html_media_set_decoder_error`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_media_dedicated_media_source_failure_steps(
    element: &NodeCell,
    message: usize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { media_element(element) };
    dedicated_media_source_failure_steps(&mut main_thread, element, message)
}

/// # Safety
///
/// As for [`rust_html_media_should_suspend_the_download`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_media_update_ready_state(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { media_element(element) };
    update_ready_state(&mut main_thread, element);
}

/// Runs the media data processing steps of `element` for when its metadata is known, where `source_is_remote` says
/// whether its resource fetch algorithm runs in its remote mode.
///
/// # Safety
///
/// As for [`rust_html_media_should_suspend_the_download`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_media_metadata_parsed(element: &NodeCell, source_is_remote: bool) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { media_element(element) };
    metadata_parsed(&mut main_thread, element, source_is_remote);
}

/// # Safety
///
/// As for [`rust_html_media_should_suspend_the_download`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_media_should_be_kept_alive(element: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { media_element(element) };
    should_be_kept_alive(&mut main_thread, element)
}

/// The effective media volume of `element`.
/// https://html.spec.whatwg.org/multipage/media.html#effective-media-volume
///
/// # Safety
///
/// As for [`rust_html_media_should_suspend_the_download`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_media_effective_media_volume(element: &NodeCell) -> f64 {
    // SAFETY: Guaranteed by the caller.
    let (_main_thread, element) = unsafe { media_element(element) };
    media_core(&element).effective_media_volume()
}
