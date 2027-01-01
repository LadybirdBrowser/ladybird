/*
 * Copyright (c) 2023-2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2025-2026, Gregory Bertilson <gregory@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLMediaElement that are implemented in Rust.

use core::ffi::c_void;
use core::ptr::NonNull;
use libweb_rust::dom::bindings::ScriptHook;
use std::rc::Rc;

use ak::{Generation, Utf16String};
use libfetch_rust::infrastructure::http::request::{Referrer, ResponseTainting, ServiceWorkersMode};
use libhttp_rust::header_list::{ExtractedHeaderListValues, ExtractedLength, HeaderListView};
use libjs_rust::api::{Date, Object, Trace, Value, Vm};
use libmedia_rust::media_support::MediaSupport;
use libmedia_rust::track::Track;
use libmedia_rust::track_type::TrackType;
use libmediaclient_rust::remote_playback_manager::RemotePlaybackManager;
use liburl_rust::origin::{OpaqueOriginKind, Origin};
use libweb_rust::dom::bindings::{
    self as dom_bindings, HAVE_NOTHING, InterfaceObjectRef, MEDIA_ERR_SRC_NOT_SUPPORTED, MediaElementOps,
    MediaException, MediaFlag, MediaNumber, MediaObject, MediaProviderKind, MediaResourceOrigin, MediaSteps,
    MediaTrackLists, RemoteFetchData, TaskRetention,
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::media_element_playback_manager;

use crate::bindings::conversions::UsvString;
use crate::bindings::cpp_cell::{CppCell, WeakCppCell};
use crate::bindings::dom_node::DomNode;
use crate::bindings::environment_settings_object::{CppEnvironmentSettingsObject, settings_object_of_realm};
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::interface::{Ref, interface_cell, interface_object_ref, realm_of_node_document};
use crate::bindings::promise::{pending_steps, queue_a_global_task_on_unique_task_source, run_pending_steps};
use crate::bindings::world::{self, BrandedCallContext, StoredPromise, ToWorldValue};
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::document::document_of;
use crate::dom::event::Event;
use crate::fetch::body::{ProcessBodyIncrementally, incrementally_read};
use crate::fetch::fetching::{
    BodyIntent, FetchAlgorithms, ProcessResponse, ProcessResponseSteps, UseParallelQueue, fetch,
};
use crate::fetch::infrastructure::http::requests::{Destination, InitiatorType, materialize};
use crate::fetch::infrastructure::http::response_view::{CppResponseView, InfrastructureResponse};
use crate::file_api::blob::AnyBlob;
use crate::html::audio_track::AudioTrack;
use crate::html::audio_track_list::AudioTrackList;
use crate::html::autoplay::system_allows_media_playback;
use crate::html::cors_setting_attribute::cors_setting_attribute_from_keyword;
use crate::html::fetch_client::FetchClient;
use crate::html::fetching::create_a_potential_cors_request;
use crate::html::html_video_element::invoke_video_frame_request_callbacks;
use crate::html::media_error::{MediaError, create_media_error, media_error_message};
use crate::html::media_stream_playback::{ActivityOf, MediaStreamPlayback};
use crate::html::media_track::MediaTrackBase;
use crate::html::text_track::{TextTrack, TextTrackKind};
use crate::html::text_track_list::{self, TextTrackList};
use crate::html::time_ranges::{TimeRange, TimeRanges};
use crate::html::track_event::{VideoTrackOrAudioTrackOrTextTrack, create_track_event};
use crate::html::video_track::VideoTrack;
use crate::html::video_track_list::VideoTrackList;
use crate::media_capture::media_stream::MediaStream;
use crate::media_session::active_media_session;
use crate::media_source_extensions::media_source::{
    AnyMediaSource, TrackListKind, media_element_track_list, media_source_detach_from_media_element,
    media_source_ready_state_is_closed, media_source_set_assigned_to_media_element,
    media_source_set_has_ever_been_attached, media_source_set_ready_state_to_open_and_fire_sourceopen_event,
};
use crate::page::media_elements;
use crate::page::state::PageState;
use crate::permissions_policy::permissions_policy::PolicyControlledFeature;

/// https://html.spec.whatwg.org/multipage/media.html#mediaprovider
pub(crate) enum MediaProvider {
    MediaStream(Ref<MediaStream>),
    MediaSource(AnyMediaSource),
    Blob(AnyBlob),
}

/// https://html.spec.whatwg.org/multipage/media.html#canplaytyperesult
#[derive(Clone, Copy)]
pub(crate) enum CanPlayTypeResult {
    Empty,
    Maybe,
    Probably,
}

unsafe extern "C" {
    fn web_html_media_element_queue_task(
        element: *mut c_void,
        retention: TaskRetention,
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void),
    );
}

/// What libweb_rust has the bindings do for media elements.
pub(crate) const HOOKS: MediaElementOps = MediaElementOps {
    created: media_elements::media_element_created,
    finalized: media_elements::media_element_finalized,
    adopted: |element, old_document| {
        // NB: The element's relevant global follows its node document, so the old document's global stops keeping it
        //     alive.
        CppEventTarget::of_node(element).set_has_pending_activity(realm_of_node_document(old_document), false);
        media_elements::media_element_adopted(element, old_document);
    },
    set_has_pending_activity: |element, has_pending_activity| {
        CppEventTarget::of_node(element)
            .set_has_pending_activity(realm_of_node_document(element), has_pending_activity);
    },
    system_allows_media_playback: |document, is_audible| {
        let vm = Vm::of_this_thread();
        system_allows_media_playback(vm, &document_of(vm, document), is_audible)
    },
    document_is_allowed_to_use_autoplay: |document| {
        document_of(Vm::of_this_thread(), document).is_allowed_to_use_feature(PolicyControlledFeature::Autoplay)
    },
    media_session_changed: |element| {
        let vm = Vm::of_this_thread();
        let page = PageState::of_document(&document_of(vm, element));
        active_media_session::session_state_changed(page, vm);
    },
    may_have_become_audible: |element| {
        active_media_session::media_element_may_have_become_audible(Vm::of_this_thread(), element);
    },
    audio_play_state_changed: media_elements::media_element_audio_play_state_changed,
    create_track_lists,
    fetch_media_resource,
    media_source_ready_state_is_closed,
    media_source_set_has_ever_been_attached,
    media_source_set_assigned_to_media_element,
    media_source_set_ready_state_to_open_and_fire_sourceopen_event: ScriptHook::new(
        media_source_set_ready_state_to_open_and_fire_sourceopen_event,
    ),
    media_source_detach_from_media_element,
    create_media_stream_playback,
    audio_track_added: |element, track| on_audio_track_added(Vm::of_this_thread(), &DomNode::from(element), track),
    video_track_added: |element, track| on_video_track_added(Vm::of_this_thread(), &DomNode::from(element), track),
    set_video_dimensions_from_selected_video_track: ScriptHook::new(set_video_dimensions_from_selected_video_track),
    enable_an_audio_track_if_none_is_enabled: ScriptHook::new(enable_an_audio_track_if_none_is_enabled),
    select_a_video_track_if_none_is_selected: ScriptHook::new(select_a_video_track_if_none_is_selected),
    has_audio_track: |element| !audio_track_list(&DomNode::from(element)).is_empty(),
    has_video_track,
    has_enabled_audio_track: |element| audio_track_list(&DomNode::from(element)).has_enabled_track(),
    has_selected_video_track: |element| video_track_list(&DomNode::from(element)).selected_index_value() >= 0,
    remove_all_audio_and_video_tracks: ScriptHook::new(remove_all_audio_and_video_tracks),
    time_marches_on: ScriptHook::new(|element, reason| {
        text_track_list(element).time_marches_on(Vm::of_this_thread(), reason);
    }),
    set_blocked_on_parser: |element| text_track_list(element).set_blocked_on_parser(),
    popped_off_parser_stack: ScriptHook::new(|element| {
        text_track_list(element).popped_off_parser_stack(Vm::of_this_thread());
    }),
    fire_change_at_text_tracks: ScriptHook::new(|element| {
        let event = Event::create("change", false, false, false);
        text_track_list(element).event_target().dispatch_event(event);
    }),
    create_media_error,
    media_error_message,
    unset_active_flag_of_cues: |element| text_track_list(element).unset_active_flag_of_cues(),
    text_track_tasks_removed: |element| {
        TextTrackList::media_element_tasks_removed(Vm::of_this_thread(), text_track_list(element));
    },
    invoke_video_frame_request_callbacks: ScriptHook::new(invoke_video_frame_request_callbacks),
};

/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
fn fetch_media_resource(element: &NodeCell, first_byte: u64, fetch_generation: Generation) -> NonNull<c_void> {
    let element = DomNode::from(element);
    let fetch_data = dom_bindings::media_remote_fetch_data(element.on_main_thread(), element.cell())
        .expect("the element fetches its media resource");

    // 2. Let destination be "audio" if the media element is an audio element, or "video" otherwise.
    let is_audio_element =
        dom_bindings::node_is_a(element.on_main_thread(), element.cell(), NodeClassId::HTMLAudioElement);
    let destination = if is_audio_element {
        Destination::Audio
    } else {
        Destination::Video
    };

    // 3. Let request be the result of creating a potential-CORS request given current media resource's URL record,
    //    destination, and the current state of the media element's crossorigin content attribute.
    let crossorigin = dom_bindings::get_attribute_ns(
        element.on_main_thread(),
        element.cell(),
        None,
        &Utf16String::from_ascii(b"crossorigin"),
    );
    let mut request = create_a_potential_cors_request(
        &fetch_data.url_record,
        Some(destination),
        cors_setting_attribute_from_keyword(crossorigin.as_ref()),
    );

    // AD-HOC: A server may redirect each request to a different origin. Once it did, continue from where it redirected
    //         an earlier request. Neither script nor a service worker sees the URL that it led to. The redirect may
    //         have changed the referrer policy, so send no referrer.
    if fetch_data.continues_after_redirect.get() {
        request.url_list = fetch_data.redirected_url_list.borrow().clone();
        request.redirect_count = 1;
        request.service_workers_mode = ServiceWorkersMode::None;
        request.referrer = Referrer::NoReferrer;
        if fetch_data.data_is_cors_cross_origin.get() {
            request.response_tainting = ResponseTainting::Opaque;
        }
    }

    // 4. Set request's client to the media element's node document's relevant settings object.
    let vm = Vm::of_this_thread();
    let settings_object = settings_object_of_realm(vm, realm_of_node_document(element.cell()));
    request.client = Some(FetchClient::SettingsObject(settings_object.clone()));

    // 5. Set request's initiator type to destination.
    request.initiator_type = Some(if is_audio_element {
        InitiatorType::Audio
    } else {
        InitiatorType::Video
    });

    // 6. Let byteRange, which is "entire resource" or a (number, number or "until end") tuple, be the byte range
    //    required to satisfy missing data in media data. This value is implementation-defined and may rely on codec,
    //    network conditions or other heuristics. The user-agent may determine to fetch the resource in full, in which
    //    case byteRange would be "entire resource", to fetch from a byte offset until the end, in which case byteRange
    //    would be (number, "until end"), or to fetch a range between two byte offsets, in which case byteRange would be
    //    a (number, number) tuple representing the two offsets.

    // 7. If byteRange is not "entire resource", then:
    // NB: byteRange never "entire resource". We request a range even from the start of the resource, since some
    //     servers end the response early when it has no Range header.

    //    1. If byteRange[1] is "until end", then add a range header to request given byteRange[0].
    request.add_range_header(first_byte, None);
    fetch_data.offset.set(first_byte);

    //    2. Otherwise, add a range header to request given byteRange[0] and byteRange[1].
    //    NB: We don't currently have any need to request a range with a delimited end.

    // 8. Fetch request, with processResponse set to the following steps given response response:
    // NB: See process_media_response().
    let process_response = ProcessMediaResponse {
        element: WeakCppCell::new(vm, &CppCell::of_node(element.cell())),
        first_byte,
        fetch_generation,
    };
    let algorithms = FetchAlgorithms {
        process_response: Some(ProcessResponseSteps::new(vm, process_response)),
        ..FetchAlgorithms::new(BodyIntent::DeliverStreamToConsumerAgent)
    };
    let fetch_controller = fetch(
        &settings_object,
        &materialize(&request),
        &algorithms,
        UseParallelQueue::No,
    );
    NonNull::new(fetch_controller.as_ptr()).expect("a fetch controller is a cell")
}

/// What processes the response to a fetch of the media resource of an element, unless the element was collected.
#[derive(Trace)]
struct ProcessMediaResponse {
    element: WeakCppCell,
    #[gc(untraced)]
    first_byte: u64,
    #[gc(untraced)]
    fetch_generation: Generation,
}

impl ProcessResponse for ProcessMediaResponse {
    fn process_response(&self, vm: &Vm, response: &CppResponseView) {
        // SAFETY: The cell is that of a live media element.
        if let Some(element) = self
            .element
            .get()
            .and_then(|cell| unsafe { DomNode::from_ptr(cell.as_ptr()) })
        {
            process_media_response(vm, element, response, self.first_byte, self.fetch_generation);
        }
    }
}

/// The updateMedia, the processEndOfMedia and the error steps with which a media element reads the body of a response.
#[derive(Trace)]
struct ResponseBodySteps {
    element: WeakCppCell,
    #[gc(untraced)]
    first_byte: u64,
    #[gc(untraced)]
    fetch_generation: Generation,
    #[gc(untraced)]
    response_is_cors_cross_origin: bool,
    #[gc(untraced)]
    response_is_partial: bool,
}

impl ResponseBodySteps {
    /// The element, unless it was collected or a later fetch replaced this one.
    fn element_if_current(&self) -> Option<DomNode> {
        // SAFETY: The cell is that of a live media element.
        let element = unsafe { DomNode::from_ptr(self.element.get()?.as_ptr()) }?;
        dom_bindings::media_is_current_fetch_generation(element.on_main_thread(), element.cell(), self.fetch_generation)
            .then_some(element)
    }
}

impl ProcessBodyIncrementally for ResponseBodySteps {
    fn process_body_chunk(&self, _: &Vm, bytes: &[u8]) {
        let Some(element) = self.element_if_current() else {
            return;
        };
        dom_bindings::update_media(
            element.on_main_thread(),
            element.cell(),
            self.first_byte,
            self.response_is_cors_cross_origin,
            bytes,
        );
    }

    fn process_end_of_body(&self, _: &Vm) {
        let Some(element) = self.element_if_current() else {
            return;
        };
        dom_bindings::process_end_of_remote_media(
            element.on_main_thread(),
            element.cell(),
            self.first_byte,
            self.response_is_partial,
        );
    }

    fn process_body_error(&self, _: &Vm) {
        let Some(element) = self.element_if_current() else {
            return;
        };
        dom_bindings::queue_media_interrupted_fetch_steps(element.on_main_thread(), element.cell());
    }
}

/// https://html.spec.whatwg.org/multipage/media.html#concept-media-load-resource
fn process_media_response(
    vm: &Vm,
    element: DomNode,
    response: &CppResponseView,
    first_byte: u64,
    fetch_generation: Generation,
) {
    // NB: A response to a range fetch that a later one has replaced has nothing left to report.
    if !dom_bindings::media_is_current_fetch_generation(element.on_main_thread(), element.cell(), fetch_generation) {
        return;
    }

    let Some(fetch_data) = dom_bindings::media_remote_fetch_data(element.on_main_thread(), element.cell()) else {
        return;
    };

    let filtered_response = response.describe();
    let response_is_cors_cross_origin = filtered_response.is_cors_cross_origin();
    if response_is_cors_cross_origin {
        dom_bindings::set_media_flag(
            element.on_main_thread(),
            element.cell(),
            MediaFlag::HasCorsCrossOriginResponse,
            true,
        );
    }

    // FIXME: If the response is CORS cross-origin, we must use its internal response to query any of its data. See:
    //        https://github.com/whatwg/html/issues/9355
    let response = filtered_response.unsafe_response();

    // 1. Let global be the media element's node document's relevant global object.
    let global = realm_of_node_document(element.cell());

    if let ExtractedHeaderListValues::Values(accept_ranges) = response
        .header_list
        .borrow()
        .extract_header_list_values(b"Accept-Ranges")
    {
        fetch_data
            .accepts_byte_ranges
            .set(accept_ranges.iter().any(|unit| unit == b"bytes"));
    }

    // 4. If the result of verifying response given the current media resource and byteRange is false, then abort these
    //    steps.
    // NB: We do this step before creating the updateMedia task so that we can run the failure steps.
    if let Err(failure) = verify_a_media_response(&filtered_response, &fetch_data, first_byte) {
        if matches!(failure, MediaResponseFailure::DifferentOrigin)
            && !fetch_data.continues_after_redirect.get()
            && !fetch_data.redirected_url_list.borrow().is_empty()
        {
            dom_bindings::fetch_media_again_after_redirect(element.on_main_thread(), element.cell(), first_byte);
            return;
        }

        // AD-HOC: A server answers 416 when no bytes exist from the start of the range, so the resource ends there.
        if response.status == 416 && !matches!(failure, MediaResponseFailure::DifferentOrigin) {
            fetch_data.clear_fetch_controller();
            fetch_data.stream.set_expected_size(first_byte);
            fetch_data.stream.close();
            return;
        }

        // -> If the media data cannot be fetched at all, due to network errors, causing the user agent to give up
        //    trying to fetch the resource
        if dom_bindings::media_ready_state(element.on_main_thread(), element.cell()) == u16::from(HAVE_NOTHING) {
            fetch_data.stream.close();
            dom_bindings::media_resource_fetch_failed(element.on_main_thread(), element.cell(), failure.message());
            return;
        }

        // -> If the connection is interrupted after some media data has been received, causing the user agent to give
        //    up trying to fetch the resource
        // NB: Once readyState is past HAVE_NOTHING, a failed response answers a refetch the playback manager asked for.
        //     So it's a fatal network error, not a candidate to fail over from. Gecko/WebKit/Blink do so too.
        dom_bindings::queue_media_interrupted_fetch_steps(element.on_main_thread(), element.cell());
        return;
    }

    if response.url_list.len() > 1 && !fetch_data.continues_after_redirect.get() {
        fetch_data.redirected_url_list.replace(response.url_list.clone());
    }

    // 2. Let updateMedia be to queue a media element task given the media element to run the first appropriate steps
    //    from the media data processing steps list below. (A new task is used for this so that the work described below
    //    occurs relative to the appropriate media element event task source rather than using the networking task
    //    source.)
    // 3. Let processEndOfMedia be the following step: If the fetching process has completes without errors, including
    //    decoding the media data, and if all of the data is available to the user agent without network access, then,
    //    the user agent must move on to the final step below. This might never happen, e.g. when streaming an infinite
    //    resource such as web radio, or if the resource is longer than the user agent's ability to cache data.
    let steps = ResponseBodySteps {
        element: WeakCppCell::new(vm, &CppCell::of_node(element.cell())),
        first_byte,
        fetch_generation,
        response_is_cors_cross_origin,
        response_is_partial: response.status == 206,
    };

    // 5. Otherwise, incrementally read response's body given updateMedia, processEndOfMedia, an empty algorithm, and
    //    global.
    // AD-HOC: We need to pass a non-empty error algorithm in order to invoke the requisite steps.
    // AD-HOC: A response with a null body status (204, 205, 304) has nothing to read, so treat the resource as complete
    //         with no content, so that it fails to parse metadata.
    let Some(body) = &response.body else {
        steps.process_end_of_body(vm);
        return;
    };
    incrementally_read(vm, body, steps, global);
}

enum MediaResponseFailure {
    DifferentOrigin,
    Unusable(String),
}

impl MediaResponseFailure {
    fn message(&self) -> Utf16String {
        match self {
            Self::DifferentOrigin => Utf16String::from_ascii(b"Response is not of the same origin as the media data"),
            Self::Unusable(reason) => Utf16String::from_utf8(reason),
        }
    }
}

/// Returns why the response is not a media response where the result is false.
/// https://html.spec.whatwg.org/multipage/media.html#verify-a-media-response
fn verify_a_media_response(
    response: &InfrastructureResponse,
    fetch_data: &RemoteFetchData,
    first_byte: u64,
) -> Result<(), MediaResponseFailure> {
    use MediaResponseFailure::{DifferentOrigin, Unusable};

    // 1. If response is a network error, then return false.
    if response.is_network_error() {
        let message = response.network_error_message.clone();
        return Err(Unusable(message.expect("a network error has a message")));
    }

    // 2. If byteRange is "entire resource", then return true.
    // NB: We always fetch a range.

    // 3. Let internalResponse be response's unsafe response.
    let internal_response = response.unsafe_response();
    let header_list = internal_response.header_list.borrow();

    // AD-HOC: Run steps 7 to 9 before the steps that look at the status. A response with status 200 or 416 affects the
    //         media data of the other responses too.

    // 7. Let origin be "rewritten" if internalResponse's URL is null; otherwise internalResponse's URL's origin.
    // NB: Main fetch sets the URL list of a response that has none to the URL list of the request.
    let origin = match internal_response.url() {
        Some(url) if !internal_response.url_list_is_from_request => MediaResourceOrigin::Origin(url.origin()),
        _ => MediaResourceOrigin::Rewritten,
    };

    // 8. Let previousOrigin be resource's origin.
    let previous_origin = fetch_data.origin.borrow();

    // 9. If any of the following are true:
    let is_first_response = matches!(*previous_origin, MediaResourceOrigin::None);
    let is_same_origin = match (&origin, &*previous_origin) {
        // - previousOrigin is "none";
        (_, MediaResourceOrigin::None)
        // - origin and previousOrigin are "rewritten"; or
        | (MediaResourceOrigin::Rewritten, MediaResourceOrigin::Rewritten) => true,
        // AD-HOC: Every file: URL has an opaque origin of its own. Only documents from file: URLs can load them.
        (
            MediaResourceOrigin::Origin(Origin::Opaque { kind: OpaqueOriginKind::File, .. }),
            MediaResourceOrigin::Origin(Origin::Opaque { kind: OpaqueOriginKind::File, .. }),
        ) => true,
        // - origin and previousOrigin are origins, and origin is same origin with previousOrigin,
        (MediaResourceOrigin::Origin(origin), MediaResourceOrigin::Origin(previous_origin)) => {
            origin.is_same_origin(previous_origin)
        }
        _ => false,
    };
    drop(previous_origin);

    // AD-HOC: Return false if only one of the response and the media data is CORS-cross-origin.
    let response_is_cors_cross_origin = response.is_cors_cross_origin();
    if is_first_response {
        fetch_data.data_is_cors_cross_origin.set(response_is_cors_cross_origin);
    } else if response_is_cors_cross_origin != fetch_data.data_is_cors_cross_origin.get() {
        return Err(DifferentOrigin);
    }

    // then set resource's origin to origin.
    if is_same_origin {
        fetch_data.origin.replace(origin);
    }
    // Otherwise, if response is CORS-cross-origin, then return false.
    else if response_is_cors_cross_origin {
        return Err(DifferentOrigin);
    }
    // Otherwise, set resource's origin to "multiple".
    // NOTE: This ensures that opaque responses with range headers do not leak information by being patched together with
    //       other responses from different origins.
    else {
        fetch_data.origin.replace(MediaResourceOrigin::Multiple);
    }

    // 4. If internalResponse's status is 200, then return true.
    if internal_response.status == 200 {
        fetch_data.offset.set(0);
        fetch_data.range_end.set(None);
        if let ExtractedLength::Length(content_length) = header_list.extract_length() {
            fetch_data.stream.set_expected_size(content_length);
        }
        // NB: The server sent the entire resource for a range request, whatever its Accept-Ranges header says. So later
        //     requests for data wait for this fetch to reach it, rather than starting it over from the beginning.
        fetch_data.accepts_byte_ranges.set(false);
        return Ok(());
    }

    // 5. If internalResponse's status is not 206, then return false.
    if internal_response.status != 206 {
        return Err(Unusable(format!(
            "Unexpected status code: {}",
            internal_response.status
        )));
    }

    // 6. If the result of extracting content-range values from internalResponse is failure, then return false.
    let content_range_header = || {
        header_list.get(b"Content-Range").map_or_else(
            || "None".to_owned(),
            |content_range| String::from_utf8_lossy(&content_range).into_owned(),
        )
    };
    let Some(content_range) = header_list.extract_content_range_values() else {
        return Err(Unusable(format!(
            "Failed to extract values from Content-Range: {}",
            content_range_header()
        )));
    };

    // AD-HOC: The server chooses where its bytes land in the resource, so hold it to the range that was asked for.
    //         Otherwise a response could place bytes anywhere, including past the end of the representable resource.
    if content_range.last_byte_pos < content_range.first_byte_pos {
        return Err(Unusable(format!(
            "Content-Range ends before it begins: {}",
            content_range_header()
        )));
    }
    if content_range
        .complete_length
        .is_some_and(|complete_length| content_range.last_byte_pos >= complete_length)
    {
        return Err(Unusable(format!(
            "Content-Range extends past the complete length: {}",
            content_range_header()
        )));
    }
    if content_range.first_byte_pos != first_byte {
        return Err(Unusable(format!(
            "Content-Range does not begin at the requested byte {first_byte}: {}",
            content_range_header()
        )));
    }

    fetch_data.offset.set(content_range.first_byte_pos);
    fetch_data
        .range_end
        .set(Some(content_range.last_byte_pos.saturating_add(1)));
    if let Some(complete_length) = content_range.complete_length {
        fetch_data.resource_length.set(Some(complete_length));
        fetch_data.stream.set_expected_size(complete_length);
    }

    // 10. Return true.
    Ok(())
}

pub(crate) fn update_representation(media_element: &CppCell) {
    // SAFETY: The cell is that of a live media element.
    let this = unsafe { DomNode::from_ptr(media_element.as_ptr()) }.expect("a CppCell holds a cell");
    dom_bindings::update_video_representation(this.on_main_thread(), this.cell());
}

fn playback_manager(this: &DomNode) -> Option<Rc<RemotePlaybackManager>> {
    media_element_playback_manager(this.on_main_thread(), this.cell())
}

pub(crate) fn audio_track_list(this: &DomNode) -> Ref<AudioTrackList> {
    interface_cell(&media_element_track_list(this.as_ptr(), TrackListKind::Audio)).object()
}

pub(crate) fn video_track_list(this: &DomNode) -> Ref<VideoTrackList> {
    interface_cell(&media_element_track_list(this.as_ptr(), TrackListKind::Video)).object()
}

fn create_track_lists(element: &NodeCell) -> MediaTrackLists {
    let vm = Vm::of_this_thread();
    let element = || Some(CppCell::of_node(element));
    MediaTrackLists {
        audio_tracks: interface_object_ref(AudioTrackList::create(vm, element())),
        video_tracks: interface_object_ref(VideoTrackList::create(vm, element())),
        text_tracks: interface_object_ref(TextTrackList::create(vm, element())),
    }
}

pub(super) fn has_video_track(element: &NodeCell) -> bool {
    !video_track_list(&DomNode::from(element)).is_empty()
}

fn add_to_audio_track_list(vm: &Vm, this: &DomNode, audio_track: Ref<AudioTrack>) {
    audio_track_list(this).add_track(vm, audio_track);
    dom_bindings::media_audio_tracks_changed(this.on_main_thread(), this.cell());
}

pub(crate) fn add_audio_track(vm: &Vm, this: &DomNode, audio_track: Ref<AudioTrack>) {
    add_to_audio_track_list(vm, this, audio_track);
    if audio_track.enabled_value() {
        update_playback_of_audio_track(this, &audio_track, true);
    }
}

pub(crate) fn remove_audio_track(vm: &Vm, this: &DomNode, audio_track: Ref<AudioTrack>) {
    if !audio_track_list(this).remove_track(vm, audio_track) {
        return;
    }
    dom_bindings::media_audio_tracks_changed(this.on_main_thread(), this.cell());
    if audio_track.enabled_value() {
        update_playback_of_audio_track(this, &audio_track, false);
    }
}

pub(crate) fn update_playback_of_audio_track(this: &DomNode, audio_track: &AudioTrack, enabled: bool) {
    let Some(playback_manager) = playback_manager(this) else {
        return;
    };

    let track = audio_track.base().track_in_playback_manager();
    if playback_manager.audio_tracks().contains(track) {
        if enabled {
            playback_manager.enable_an_audio_track(track.identifier() as u64);
        } else {
            playback_manager.disable_an_audio_track(track.identifier() as u64);
        }
        dom_bindings::stop_suspending_media_download_after_a_track_change(this.on_main_thread(), this.cell());
    }

    dom_bindings::update_media_audio_play_state(this.on_main_thread(), this.cell());
    dom_bindings::update_media_screen_wake_lock(this.on_main_thread(), this.cell());
}

pub(crate) fn add_video_track(vm: &Vm, this: &DomNode, video_track: Ref<VideoTrack>) {
    let video_tracks = video_track_list(this);
    video_tracks.add_track(vm, video_track);
    if !video_track.selected_value() {
        return;
    }
    // A SourceBuffer selects its first video track before the track is in this list, so another SourceBuffer's track
    // may be selected here already.
    video_track.unselect_the_other_tracks_in_the_media_element(vm, &video_tracks);
    select_video_track(this, Some(video_track));
}

pub(crate) fn remove_video_track(vm: &Vm, this: &DomNode, video_track: Ref<VideoTrack>) {
    if video_track_list(this).remove_track(vm, video_track)
        && selected_video_track(this).is_some_and(|selected| selected.as_ptr() == video_track.as_ptr())
    {
        select_video_track(this, None);
    }
}

fn selected_video_track(this: &DomNode) -> Option<Ref<VideoTrack>> {
    let video_track = dom_bindings::media_selected_video_track(this.on_main_thread(), this.cell())?;
    Some(interface_cell(&video_track).object())
}

pub(crate) fn select_video_track(this: &DomNode, video_track: Option<Ref<VideoTrack>>) {
    let Some(playback_manager) = playback_manager(this) else {
        return;
    };

    if let Some(video_track) = &video_track
        && !playback_manager
            .video_tracks()
            .contains(video_track.base().track_in_playback_manager())
    {
        return;
    }

    dom_bindings::set_media_selected_video_track(
        this.on_main_thread(),
        this.cell(),
        video_track.map(interface_object_ref),
    );
    dom_bindings::stop_suspending_media_download_after_a_track_change(this.on_main_thread(), this.cell());
    if let Some(video_track) = video_track {
        let track = video_track.base().track_in_playback_manager();
        dom_bindings::attach_selected_video_track_sink(this.on_main_thread(), this.cell(), track.identifier() as u64);
        if track.video_data().pixel_width != 0 && track.video_data().pixel_height != 0 {
            set_intrinsic_video_dimensions(this, track);
        }
    } else {
        let had_video_sink = dom_bindings::release_active_video_sink(this.on_main_thread(), this.cell());
        if had_video_sink {
            dom_bindings::set_intrinsic_video_dimensions(this.on_main_thread(), this.cell(), None);
        }
    }

    dom_bindings::update_media_screen_wake_lock(this.on_main_thread(), this.cell());
}

#[allow(clippy::cast_possible_truncation)]
fn set_intrinsic_video_dimensions(this: &DomNode, track: &Track) {
    let video_data = track.video_data();
    dom_bindings::set_intrinsic_video_dimensions(
        this.on_main_thread(),
        this.cell(),
        Some((video_data.pixel_width as u32, video_data.pixel_height as u32)),
    );
}

fn set_video_dimensions_from_selected_video_track(element: &NodeCell) {
    let this = DomNode::from(element);
    if let Some(video_track) = selected_video_track(&this) {
        set_intrinsic_video_dimensions(&this, video_track.base().track_in_playback_manager());
    }
}

fn enable_an_audio_track_if_none_is_enabled(element: &NodeCell) {
    let audio_tracks = audio_track_list(&DomNode::from(element));
    let first_track = audio_tracks.audio_tracks().first().copied();
    if !audio_tracks.has_enabled_track()
        && let Some(audio_track) = first_track
    {
        audio_track.set_enabled_value(Vm::of_this_thread(), true);
    }
}

fn select_a_video_track_if_none_is_selected(element: &NodeCell) {
    let video_tracks = video_track_list(&DomNode::from(element));
    let first_track = video_tracks.video_tracks().first().copied();
    if video_tracks.selected_index_value() == -1
        && let Some(video_track) = first_track
    {
        video_track.set_selected_value(Vm::of_this_thread(), true);
    }
}

fn remove_all_audio_and_video_tracks(element: &NodeCell) {
    let vm = Vm::of_this_thread();
    let this = DomNode::from(element);
    audio_track_list(&this).remove_all_tracks(vm);
    video_track_list(&this).remove_all_tracks(vm);
}

pub(crate) fn text_track_list(element: &NodeCell) -> Ref<TextTrackList> {
    interface_cell(&media_element_track_list(
        DomNode::from(element).as_ptr(),
        TrackListKind::Text,
    ))
    .object()
}

/// Queues a media element task given the element that performs the steps with the captures.
/// https://html.spec.whatwg.org/multipage/media.html#queue-a-media-element-task
pub(crate) fn queue_a_media_element_task<C: Trace + Clone + 'static>(
    vm: &Vm,
    element: &DomNode,
    retention: TaskRetention,
    captures: C,
    steps: fn(&Vm, C),
) {
    let cell = pending_steps(vm, captures, steps);
    // SAFETY: The media element and the cell are live.
    unsafe { web_html_media_element_queue_task(element.as_ptr(), retention, cell, run_pending_steps) };
}

/// Queues a global task on the media element event task source of the element, given the global object of the settings
/// object, that performs the steps with the captures.
pub(crate) fn queue_a_global_task_on_the_media_element_event_task_source<C: Trace + Clone + 'static>(
    vm: &Vm,
    element: &DomNode,
    settings: &CppEnvironmentSettingsObject,
    captures: C,
    steps: fn(&Vm, C),
) {
    let task_source = dom_bindings::media_element_event_task_source(world::on_main_thread(vm), element.cell());
    queue_a_global_task_on_unique_task_source(vm, settings, task_source, captures, steps);
}

/// Queues a media element task given the element to fire an event with the name at the target.
pub(crate) fn queue_a_media_element_task_to_fire_an_event(
    vm: &Vm,
    element: &DomNode,
    target: &CppEventTarget,
    name: &'static str,
) {
    let captures = (target.clone(), name);
    queue_a_media_element_task(
        vm,
        element,
        TaskRetention::DroppedWithDocument,
        captures,
        |_, (target, name)| {
            target.dispatch_event(Event::create(name, false, false, false));
        },
    );
}

/// Queues a media element task given the element to fire an event with the name at the list of the element for tracks
/// like the track, using TrackEvent, with the track attribute initialized to the track.
pub(crate) fn queue_a_media_element_task_to_fire_a_track_event(
    vm: &Vm,
    element: &DomNode,
    name: &'static str,
    track: VideoTrackOrAudioTrackOrTextTrack,
) {
    let list = match track {
        VideoTrackOrAudioTrackOrTextTrack::VideoTrack(_) => video_track_list(element).event_target().clone(),
        VideoTrackOrAudioTrackOrTextTrack::AudioTrack(_) => audio_track_list(element).event_target().clone(),
        VideoTrackOrAudioTrackOrTextTrack::TextTrack(_) => text_track_list(element.cell()).event_target().clone(),
    };
    let captures = (list, name, track);
    queue_a_media_element_task(
        vm,
        element,
        TaskRetention::DroppedWithDocument,
        captures,
        |vm, (list, name, track)| {
            dispatch_track_event(vm, &list, name, track);
        },
    );
}

fn dispatch_track_event(vm: &Vm, list: &CppEventTarget, name: &'static str, track: VideoTrackOrAudioTrackOrTextTrack) {
    list.dispatch_event(create_track_event(vm, name, track));
}

/// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
fn on_audio_track_added(vm: &Vm, this: &DomNode, track: &Track) {
    // 1. Create an AudioTrack object to represent the audio track.
    let audio_track = AudioTrack::create(vm, this, track);

    // 2. Update the media element's audioTracks attribute's AudioTrackList object with the new AudioTrack object.
    let audio_tracks = audio_track_list(this);
    add_to_audio_track_list(vm, this, audio_track);

    // 3. Let enable be unknown.
    let mut enable = None;

    // 4. If either the media resource or the URL of the current media resource indicate a particular set of audio
    //    tracks to enable, or if the user agent has information that would facilitate the selection of specific audio
    //    tracks to improve the user's experience, then: if this audio track is one of the ones to enable, then set
    //    enable to true, otherwise, set enable to false.
    let preferred_audio_track = playback_manager(this)
        .expect("the element has a playback manager")
        .preferred_audio_track();
    if let Some(preferred_audio_track) = preferred_audio_track {
        if *track == preferred_audio_track && !flag(this, MediaFlag::HasEnabledPreferredAudioTrack) {
            enable = Some(true);
            set_flag(this, MediaFlag::HasEnabledPreferredAudioTrack, true);
        } else {
            enable = Some(false);
        }
    }

    // 5. If enable is still unknown, then, if the media element does not yet have an enabled audio track, then set
    //    enable to true, otherwise, set enable to false.
    let enable = enable.unwrap_or_else(|| !audio_tracks.has_enabled_track());

    // 6. If enable is true, then enable this audio track, otherwise, do not enable this audio track.
    if enable {
        audio_track.set_enabled_value(vm, true);
    }

    // 7. Fire an event named addtrack at this AudioTrackList object, using TrackEvent, with the track attribute
    //    initialized to the new AudioTrack object.
    dispatch_track_event(
        vm,
        audio_tracks.event_target(),
        "addtrack",
        VideoTrackOrAudioTrackOrTextTrack::AudioTrack(audio_track),
    );
}

/// https://html.spec.whatwg.org/multipage/media.html#media-data-processing-steps-list
fn on_video_track_added(vm: &Vm, this: &DomNode, track: &Track) {
    // 1. Create a VideoTrack object to represent the video track.
    let video_track = VideoTrack::create(vm, this, track);

    // 2. Update the media element's videoTracks attribute's VideoTrackList object with the new VideoTrack object.
    let video_tracks = video_track_list(this);
    video_tracks.add_track(vm, video_track);

    // 3. Let enable be unknown.
    let mut enable = None;

    // 4. If either the media resource or the URL of the current media resource indicate a particular set of video
    //    tracks to enable, or if the user agent has information that would facilitate the selection of specific video
    //    tracks to improve the user's experience, then: if this video track is the first such video track, then set
    //    enable to true, otherwise, set enable to false.
    let preferred_video_track = playback_manager(this)
        .expect("the element has a playback manager")
        .preferred_video_track();
    if let Some(preferred_video_track) = preferred_video_track {
        if *track == preferred_video_track && !flag(this, MediaFlag::HasSelectedPreferredVideoTrack) {
            enable = Some(true);
            set_flag(this, MediaFlag::HasSelectedPreferredVideoTrack, true);
        } else {
            enable = Some(false);
        }
    }

    // 5. If enable is still unknown, then, if the media element does not yet have a selected video track, then set
    //    enable to true, otherwise, set enable to false.
    let enable = enable.unwrap_or_else(|| video_tracks.selected_index_value() == -1);

    // 6. If enable is true, then select this track and unselect any previously selected video tracks, otherwise, do
    //    not select this video track. If other tracks are unselected, then a change event will be fired.
    if enable {
        video_track.set_selected_value(vm, true);
    }

    // 7. Fire an event named addtrack at this VideoTrackList object, using TrackEvent, with the track attribute
    //    initialized to the new VideoTrack object.
    dispatch_track_event(
        vm,
        video_tracks.event_target(),
        "addtrack",
        VideoTrackOrAudioTrackOrTextTrack::VideoTrack(video_track),
    );
}

/// https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
fn create_media_stream_playback(
    element: &NodeCell,
    stream: InterfaceObjectRef,
) -> Rc<dyn dom_bindings::MediaStreamPlayback> {
    let this = DomNode::from(element);
    // NB: An audio element has ended playback once the stream is inaudible, and a video element once it is inactive.
    let is_audio_element = dom_bindings::node_is_a(this.on_main_thread(), element, NodeClassId::HTMLAudioElement);
    let activity_of = if is_audio_element {
        ActivityOf::AudioTracks
    } else {
        ActivityOf::AnyTrack
    };
    MediaStreamPlayback::create(
        Vm::of_this_thread(),
        &this,
        playback_manager(&this).expect("the element has a playback manager"),
        interface_cell(&stream).object(),
        activity_of,
    )
}

/// https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
pub(crate) fn on_media_stream_track_added(vm: &Vm, this: &DomNode, track: &Track, media_stream_track_id: Utf16String) {
    if playback_manager(this).is_none() || !flag(this, MediaFlag::PlaysMediaStream) {
        return;
    }

    // Whenever an AudioTrack or a VideoTrack is created, the id and label attributes must be initialized to the
    // corresponding attributes of the MediaStreamTrack, the kind attribute must be initialized to "main" and the
    // language attribute to the empty string.
    // NB: The label and kind are the playback's track's already.
    if track.r#type() == TrackType::Video {
        let video_track = VideoTrack::create(vm, this, track);
        video_track.base().set_id(media_stream_track_id);
        let video_tracks = video_track_list(this);
        video_tracks.add_track(vm, video_track);
        // NB: The first video track of the stream is selected, which is whichever is added while none is. The playback
        //     manager's preferred track is not asked about, as a stream's tracks can leave before they are added.
        if video_tracks.selected_index_value() == -1 {
            video_track.set_selected_value(vm, true);
        }
        dispatch_track_event(
            vm,
            video_tracks.event_target(),
            "addtrack",
            VideoTrackOrAudioTrackOrTextTrack::VideoTrack(video_track),
        );
        dom_bindings::update_media_stream_ready_state(this.on_main_thread(), this.cell());
        return;
    }

    // All of the stream's audio tracks are enabled, and play mixed together.
    let audio_track = AudioTrack::create(vm, this, track);
    audio_track.base().set_id(media_stream_track_id);
    let audio_tracks = audio_track_list(this);
    add_to_audio_track_list(vm, this, audio_track);
    audio_track.set_enabled_value(vm, true);

    dispatch_track_event(
        vm,
        audio_tracks.event_target(),
        "addtrack",
        VideoTrackOrAudioTrackOrTextTrack::AudioTrack(audio_track),
    );
    dom_bindings::update_media_stream_ready_state(this.on_main_thread(), this.cell());
}

/// https://html.spec.whatwg.org/multipage/media.html#playing-the-media-resource
pub(crate) fn on_media_stream_track_removed(this: &DomNode, track_identifier: u64) {
    // NB: A MediaStreamTrack that leaves the stream, or ends while the stream goes on, ends the track that played it,
    //     all of whose media data is then before the earliest possible position, as a stream has only the present to
    //     play.
    // If at any time the user agent learns that an audio or video track has ended and all media data relating to that
    // track corresponds to parts of the media timeline that are before the earliest possible position, the user agent
    // may queue a media element task given the media element to run these steps:
    dom_bindings::queue_a_media_element_task_kept_until_runnable(this.on_main_thread(), this.cell(), move |element| {
        let vm = Vm::of_this_thread();
        let this = &DomNode::from(element);
        if !flag(this, MediaFlag::PlaysMediaStream) {
            return;
        }

        // 1. Remove the track from the audioTracks attribute's AudioTrackList object or the videoTracks attribute's
        //    VideoTrackList object as appropriate.
        let is_the_track =
            |track: &MediaTrackBase| track.track_in_playback_manager().identifier() as u64 == track_identifier;
        let video_tracks = video_track_list(this);
        let video_track = video_tracks
            .video_tracks()
            .iter()
            .find(|video_track| is_the_track(video_track.base()))
            .copied();
        if let Some(video_track) = video_track {
            let was_selected = video_track.selected_value();
            remove_video_track(vm, this, video_track);

            // 2. Fire an event named removetrack at the media element's aforementioned AudioTrackList or
            //    VideoTrackList object, using TrackEvent, with the track attribute initialized to the AudioTrack or
            //    VideoTrack object representing the track.
            dispatch_track_event(
                vm,
                video_tracks.event_target(),
                "removetrack",
                VideoTrackOrAudioTrackOrTextTrack::VideoTrack(video_track),
            );

            // NB: Like other browsers, the element goes on to show another of the stream's video tracks, rather than
            //     none.
            if was_selected {
                select_a_video_track_if_none_is_selected(element);
            }
            return;
        }

        let audio_tracks = audio_track_list(this);
        let audio_track = audio_tracks
            .audio_tracks()
            .iter()
            .find(|audio_track| is_the_track(audio_track.base()))
            .copied();
        let Some(audio_track) = audio_track else {
            // NB: The track may have left before it was added, while the element was waiting for it.
            dom_bindings::update_media_stream_ready_state(this.on_main_thread(), this.cell());
            return;
        };
        remove_audio_track(vm, this, audio_track);
        dispatch_track_event(
            vm,
            audio_tracks.event_target(),
            "removetrack",
            VideoTrackOrAudioTrackOrTextTrack::AudioTrack(audio_track),
        );
    });
}

fn flag(this: &DomNode, flag: MediaFlag) -> bool {
    dom_bindings::media_flag(this.on_main_thread(), this.cell(), flag)
}

fn set_flag(this: &DomNode, flag: MediaFlag, value: bool) {
    dom_bindings::set_media_flag(this.on_main_thread(), this.cell(), flag, value);
}

fn number(this: &DomNode, number: MediaNumber) -> f64 {
    dom_bindings::media_number(this.on_main_thread(), this.cell(), number)
}

fn steps(this: &DomNode, steps: MediaSteps, value: f64) -> WebIdlResult<()> {
    media_result(dom_bindings::media_steps(
        this.on_main_thread(),
        this.cell(),
        steps,
        value,
    ))
}

fn media_result(exception: MediaException) -> WebIdlResult<()> {
    match exception {
        MediaException::None => Ok(()),
        MediaException::IndexSizeError => Err(Exception::dom(
            "IndexSizeError",
            "Volume must be in the range 0.0 to 1.0, inclusive",
        )),
        MediaException::NotSupportedError => Err(Exception::dom(
            "NotSupportedError",
            "Playback rate is outside of the supported range.",
        )),
    }
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-error
pub(crate) fn error(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<MediaError>>> {
    let error = dom_bindings::media_object(this.on_main_thread(), this.cell(), MediaObject::Error);
    Ok(error.map(|error| interface_cell(&error).object()))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-srcobject
pub(crate) fn src_object(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<MediaProvider>> {
    // The srcObject IDL attribute, on getting, must return the element's assigned media provider object, if any, or
    // null otherwise.
    let Some((kind, provider)) = dom_bindings::media_src_object(this.on_main_thread(), this.cell()) else {
        return Ok(None);
    };
    let cell = provider.cell().as_ptr();
    // SAFETY: The provider is a live object of its kind.
    Ok(unsafe {
        match kind {
            MediaProviderKind::None => None,
            MediaProviderKind::MediaStream => Some(MediaProvider::MediaStream(interface_cell(&provider).object())),
            MediaProviderKind::MediaSource => Some(MediaProvider::MediaSource(AnyMediaSource::from_abi(cell))),
            MediaProviderKind::Blob => Some(MediaProvider::Blob(AnyBlob::from_abi(cell))),
        }
    })
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-srcobject
pub(crate) fn set_src_object(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    value: Option<MediaProvider>,
) -> WebIdlResult<()> {
    let (kind, provider) = match value {
        None => (MediaProviderKind::None, None),
        Some(MediaProvider::MediaStream(stream)) => {
            (MediaProviderKind::MediaStream, Some(interface_object_ref(stream)))
        }
        Some(MediaProvider::MediaSource(AnyMediaSource::MediaSource(source))) => {
            (MediaProviderKind::MediaSource, Some(interface_object_ref(source)))
        }
        Some(MediaProvider::MediaSource(AnyMediaSource::ManagedMediaSource(source))) => {
            (MediaProviderKind::MediaSource, Some(interface_object_ref(source)))
        }
        Some(MediaProvider::Blob(AnyBlob::Blob(blob))) => (MediaProviderKind::Blob, Some(interface_object_ref(blob))),
        Some(MediaProvider::Blob(AnyBlob::File(file))) => (MediaProviderKind::Blob, Some(interface_object_ref(file))),
    };
    media_result(dom_bindings::set_media_src_object(
        this.on_main_thread(),
        this.cell(),
        kind,
        provider,
    ))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-currentsrc
pub(crate) fn current_src(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
    let current_src = dom_bindings::media_current_src(this.on_main_thread(), this.cell());
    Ok(UsvString::from_utf16_string(&current_src))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-networkstate
pub(crate) fn network_state(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
    Ok(dom_bindings::media_network_state(this.on_main_thread(), this.cell()))
}

fn create_time_ranges(vm: &Vm, ranges: impl IntoIterator<Item = (f64, f64)>) -> Ref<TimeRanges> {
    let ranges = ranges
        .into_iter()
        .map(|(start, end)| TimeRange { start, end })
        .collect();
    TimeRanges::create(vm, ranges)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-buffered
pub(crate) fn buffered(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<TimeRanges>> {
    let ranges = dom_bindings::media_buffered_ranges(this.on_main_thread(), this.cell());
    Ok(create_time_ranges(cx.vm(), ranges))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-load
pub(crate) fn load(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    steps(this, MediaSteps::Load, 0.0)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-navigator-canplaytype
pub(crate) fn can_play_type(
    _: &DomNode,
    _: &BrandedCallContext<'_>,
    r#type: Utf16String,
) -> WebIdlResult<CanPlayTypeResult> {
    Ok(match dom_bindings::media_can_play_type(r#type.as_units()) {
        MediaSupport::NotSupported => CanPlayTypeResult::Empty,
        MediaSupport::Maybe => CanPlayTypeResult::Maybe,
        MediaSupport::Probably => CanPlayTypeResult::Probably,
    })
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-readystate
pub(crate) fn ready_state(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
    Ok(dom_bindings::media_ready_state(this.on_main_thread(), this.cell()))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-seeking
pub(crate) fn seeking(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(flag(this, MediaFlag::Seeking))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-currenttime
pub(crate) fn current_time(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(number(this, MediaNumber::CurrentTime))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-currenttime
pub(crate) fn set_current_time(this: &DomNode, _: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    steps(this, MediaSteps::SetCurrentTime, value)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-fastseek
pub(crate) fn fast_seek(this: &DomNode, _: &BrandedCallContext<'_>, time: f64) -> WebIdlResult<()> {
    steps(this, MediaSteps::FastSeek, time)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-duration
pub(crate) fn duration(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(number(this, MediaNumber::Duration))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-getstartdate
pub(crate) fn get_start_date<'w>(this: &DomNode, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
    // The getStartDate() method must return a new Date object representing the current timeline offset.
    let timeline_offset = number(this, MediaNumber::TimelineOffset);
    Ok(Value::from_object(Date::create(cx.vm(), cx.realm(), timeline_offset).upcast::<Object>()).to_world_value(cx))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-paused
pub(crate) fn paused(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(flag(this, MediaFlag::Paused))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-defaultplaybackrate
pub(crate) fn default_playback_rate(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(number(this, MediaNumber::DefaultPlaybackRate))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-defaultplaybackrate
pub(crate) fn set_default_playback_rate(this: &DomNode, _: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    steps(this, MediaSteps::SetDefaultPlaybackRate, value)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-playbackrate
pub(crate) fn playback_rate(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(number(this, MediaNumber::PlaybackRate))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-playbackrate
pub(crate) fn set_playback_rate(this: &DomNode, _: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    steps(this, MediaSteps::SetPlaybackRate, value)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-played
pub(crate) fn played(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<TimeRanges>> {
    // The played attribute must return a new static normalized TimeRanges object that represents the ranges of points
    // on the media timeline of the media resource reached through the usual monotonic increase of the current playback
    // position during normal playback, if any, at the time the attribute is evaluated.
    let ranges = dom_bindings::media_played_ranges(this.on_main_thread(), this.cell());
    Ok(create_time_ranges(cx.vm(), ranges))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-seekable
pub(crate) fn seekable(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<TimeRanges>> {
    let range = dom_bindings::media_seekable_range(this.on_main_thread(), this.cell());
    Ok(create_time_ranges(cx.vm(), range))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-ended
pub(crate) fn ended(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(flag(this, MediaFlag::Ended))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-play
pub(crate) fn play(this: &DomNode, cx: &BrandedCallContext<'_>, promise: StoredPromise) -> WebIdlResult<()> {
    play_with_promise(cx.vm(), this.cell(), promise);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-play
pub(crate) fn play_with_promise(vm: &Vm, this: &NodeCell, promise: StoredPromise) {
    let on_main_thread = world::on_main_thread(vm);

    // 1. If the media element is not allowed to play, then return a promise rejected with a "NotAllowedError"
    //    DOMException.
    if !dom_bindings::media_is_allowed_to_play(on_main_thread, this) {
        promise.reject_with_exception(
            vm,
            Exception::dom(
                "NotAllowedError",
                "Media playback is not allowed without user interaction",
            ),
        );
        return;
    }

    // 2. If the media element's error attribute is not null and its code is MEDIA_ERR_SRC_NOT_SUPPORTED, then return a
    //    promise rejected with a "NotSupportedError" DOMException.
    if let Some(error) = dom_bindings::media_object(on_main_thread, this, MediaObject::Error) {
        let error = interface_cell(&error).object::<MediaError>();
        if error.code == u16::from(MEDIA_ERR_SRC_NOT_SUPPORTED) {
            promise.reject_with_exception(vm, Exception::Dom("NotSupportedError", error.message.clone()));
            return;
        }
    }

    // 3. Let promise be a new promise and append promise to the list of pending play promises.
    dom_bindings::append_media_pending_play_promise(on_main_thread, this, promise.into());

    // 4. Run the internal play steps for the media element.
    dom_bindings::media_steps(on_main_thread, this, MediaSteps::InternalPlaySteps, 0.0);
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-pause
pub(crate) fn pause(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    steps(this, MediaSteps::Pause, 0.0)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-volume
pub(crate) fn volume(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(number(this, MediaNumber::Volume))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-volume
pub(crate) fn set_volume(this: &DomNode, _: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    steps(this, MediaSteps::SetVolume, value)
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-muted
pub(crate) fn muted(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(flag(this, MediaFlag::Muted))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-muted
pub(crate) fn set_muted(this: &DomNode, _: &BrandedCallContext<'_>, value: bool) -> WebIdlResult<()> {
    steps(this, MediaSteps::SetMuted, f64::from(u8::from(value)))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-audiotracks
pub(crate) fn audio_tracks(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<AudioTrackList>> {
    Ok(audio_track_list(this))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-videotracks
pub(crate) fn video_tracks(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<VideoTrackList>> {
    Ok(video_track_list(this))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-texttracks
pub(crate) fn text_tracks(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<TextTrackList>> {
    Ok(text_track_list(this.cell()))
}

/// https://html.spec.whatwg.org/multipage/media.html#dom-media-addtexttrack
pub(crate) fn add_text_track(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    kind: TextTrackKind,
    label: Utf16String,
    language: Utf16String,
) -> WebIdlResult<Ref<TextTrack>> {
    let list = text_tracks(this, cx)?;
    Ok(text_track_list::add_text_track(cx.vm(), list, kind, label, language))
}
