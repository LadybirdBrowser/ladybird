/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The active media session of a page, https://w3c.github.io/mediasession/#active-media-session: the one of the
//! document whose media element became audible last. The page reports its state to the platform, which sends media
//! session actions back.

use core::cell::{Cell, OnceCell, RefCell};
use core::ffi::c_void;
use std::collections::HashMap;

use ak::Utf16String;
use ak::time::MonotonicTime;
use libfetch_rust::infrastructure::http::request::{CredentialsMode, Destination, Mode};
use libgfx_rust::image_frame::ImageFrameHandle;
use libjs_rust::api::{CellRoot, GcRefCell, GcWeak, MarkedVec, Trace, Vm};
use liburl_rust::Url;
use libweb_rust::dom::bindings::{self as dom_bindings, MediaFlag, MediaNumber, MediaProviderKind, MediaSteps};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_directory::{live_node_from_unique_id, unique_id_of};
use libweb_rust::domurl;

use super::media_metadata::{MediaImage, MediaMetadata};
use super::media_session::{
    MediaSession, MediaSessionAction, MediaSessionActionDetails, MediaSessionPlaybackState, PositionState,
};
use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, realm_of_node_document, with_temporary_execution_context};
use crate::bindings::promise::{TaskSource, deferred_invoke, queue_a_global_task};
use crate::bindings::world::{StoredPromise, on_main_thread};
use crate::dom::document::{CppDocument, document_from, document_of};
use crate::fetch::fetching::{
    BodyIntent, FetchAlgorithms, ProcessResponseConsumeBody, ProcessResponseConsumeBodySteps, UseParallelQueue, fetch,
};
use crate::fetch::infrastructure::fetch_controller::CppFetchController;
use crate::fetch::infrastructure::http::requests::{InfrastructureRequest, materialize};
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::fetch::infrastructure::http::responses::BodyBytes;
use crate::html::fetch_client::FetchClient;
use crate::html::html_media_element::play_with_promise;
use crate::html::navigator::Navigator;
use crate::html::window::{NotifyPageClient, Window};
use crate::page::platform_image::{decode_first_frame, scale_down_to_fit};
use crate::page::state::{PageState, PageStateRef};

/// The longest side of the artwork that the platform is given, artwork_maximum_side in MediaSessionState.h.
const ARTWORK_MAXIMUM_SIDE: i32 = 512;

unsafe extern "C" {
    /// Reports the state of the active media session of the page, or null if it has none.
    fn web_page_did_change_media_session_state(page: *mut c_void, state: Option<&FfiMediaSessionState>);
}

/// A media element that the media session actions control. The IDs are the unique IDs of the nodes.
struct ControlledElement {
    element: i64,
    document: i64,
    activation_order: u64,
    audible_and_controllable: bool,
}

/// Where the media of a document is, as the page last set it with setPositionState(), and as it is reported.
struct ReportedPosition {
    explicit: Option<PositionState>,
    reported: Option<PositionState>,
    playback_state: MediaSessionPlaybackState,
}

#[derive(Default, Trace)]
struct Artwork {
    #[gc(untraced)]
    document: Cell<Option<i64>>,
    metadata: GcRefCell<Option<Ref<MediaMetadata>>>,
    #[gc(untraced)]
    version: Cell<u64>,
    #[gc(untraced)]
    urls: RefCell<Vec<Url>>,
    #[gc(untraced)]
    next_index: Cell<usize>,
    #[gc(untraced)]
    generation: Cell<u64>,
    fetch_controller: GcRefCell<Option<CppFetchController>>,
    #[gc(untraced)]
    is_fetching: Cell<bool>,
    #[gc(untraced)]
    image: RefCell<Option<ImageFrameHandle>>,
    waiters: GcRefCell<Vec<StoredPromise>>,
}

#[derive(Default, Trace)]
pub(crate) struct ActiveMediaSession {
    /// The page, for the end of a collection that found an element unused.
    #[gc(untraced = "the reference is weak")]
    weak_page: OnceCell<GcWeak<libjs_rust::api::EmbedderCell<PageState>>>,
    #[gc(untraced)]
    document: Cell<Option<i64>>,
    #[gc(untraced)]
    controlled_elements: RefCell<Vec<ControlledElement>>,
    #[gc(untraced)]
    activation_counter: Cell<u64>,
    #[gc(untraced)]
    positions: RefCell<HashMap<i64, ReportedPosition>>,
    #[gc(untraced)]
    paused_by_user_agent: RefCell<Vec<i64>>,
    #[gc(untraced)]
    last_reported_state: RefCell<Option<MediaSessionState>>,
    #[gc(untraced)]
    report_is_scheduled: Cell<bool>,
    artwork: Artwork,
}

impl ActiveMediaSession {
    pub(crate) fn set_page(&self, vm: &Vm, page: PageStateRef) {
        self.weak_page.get_or_init(|| GcWeak::new(vm.heap(), page));
    }
}

struct MediaSessionState {
    activation_counter: u64,
    title: Utf16String,
    artist: Utf16String,
    album: Utf16String,
    artwork: Option<ImageFrameHandle>,
    playback_state: MediaSessionPlaybackState,
    position: Option<PositionState>,
    supported_actions: u32,
}

/// NB: Laid out as MediaSession::StateAbi. The strings are the raw words of UTF-16 strings, and the artwork is a
///     Gfx::DecodedImageFrame or null, all lent. The supported actions are a mask of the bits that they are the indices
///     of.
#[repr(C)]
pub struct FfiMediaSessionState {
    activation_counter: u64,
    title: usize,
    artist: usize,
    album: usize,
    artwork: *const c_void,
    supported_actions: u32,
    playback_state: MediaSessionPlaybackState,
    has_position: bool,
    duration: f64,
    playback_rate: f64,
    position: f64,
    last_position_updated_time_ns: i64,
}

impl MediaSessionState {
    fn to_ffi(&self) -> FfiMediaSessionState {
        FfiMediaSessionState {
            activation_counter: self.activation_counter,
            title: self.title.raw_identity(),
            artist: self.artist.raw_identity(),
            album: self.album.raw_identity(),
            artwork: self
                .artwork
                .as_ref()
                .map_or(core::ptr::null(), ImageFrameHandle::as_raw),
            supported_actions: self.supported_actions,
            playback_state: self.playback_state,
            has_position: self.position.is_some(),
            duration: self.position.map_or(0.0, |position| position.duration),
            playback_rate: self.position.map_or(0.0, |position| position.playback_rate),
            position: self.position.map_or(0.0, |position| position.position),
            last_position_updated_time_ns: self
                .position
                .map_or(0, |position| position.last_position_updated_time.nanoseconds()),
        }
    }

    /// Whether the platform, which advances the position itself, shows this already since it was told `previous`.
    fn matches(&self, previous: &Self) -> bool {
        if previous.activation_counter != self.activation_counter
            || previous.title != self.title
            || previous.artist != self.artist
            || previous.album != self.album
            || previous.artwork.as_ref().map(ImageFrameHandle::id) != self.artwork.as_ref().map(ImageFrameHandle::id)
            || previous.playback_state != self.playback_state
            || previous.supported_actions != self.supported_actions
        {
            return false;
        }
        let (old, new) = match (previous.position, self.position) {
            (None, None) => return true,
            (Some(old), Some(new)) => (old, new),
            _ => return false,
        };
        if old.duration != new.duration || old.playback_rate != new.playback_rate {
            return false;
        }
        let expected = match previous.playback_state {
            MediaSessionPlaybackState::Playing => old.advanced_to(new.last_position_updated_time),
            _ => old,
        };
        (new.position - expected.position).abs() <= 0.1
    }
}

fn media_element(vm: &Vm, id: i64) -> Option<DomNode> {
    live_node_from_unique_id(on_main_thread(vm), id).map(DomNode::from)
}

fn has_media_stream_provider(vm: &Vm, element: &NodeCell) -> bool {
    matches!(
        dom_bindings::media_src_object(on_main_thread(vm), element),
        Some((MediaProviderKind::MediaStream, _))
    )
}

fn duration_of(vm: &Vm, element: &NodeCell) -> f64 {
    dom_bindings::media_number(on_main_thread(vm), element, MediaNumber::Duration)
}

fn is_audible_and_controllable(vm: &Vm, element: &NodeCell) -> bool {
    dom_bindings::media_flag(on_main_thread(vm), element, MediaFlag::IsPlayingAudio)
        && duration_of(vm, element) >= 5.0
        && !has_media_stream_provider(vm, element)
}

fn can_have_the_active_session(document: &CppDocument) -> bool {
    document.is_fully_active() && !document.has_been_destroyed()
}

fn session_of(vm: &Vm, document: &CppDocument) -> Ref<MediaSession> {
    let window = document.window().expect("a fully active document has a window");
    Navigator::of_window(vm, &window).associated_media_session(vm)
}

/// Activates the media session of the document of the element if the element became audible, and has the state
/// reported again either way.
/// https://w3c.github.io/mediasession/#active-media-session
pub(crate) fn media_element_may_have_become_audible(vm: &Vm, element: &NodeCell) {
    let document = document_of(vm, element);
    let page = PageState::of_document(&document);
    if can_have_the_active_session(&document) && is_audible_and_controllable(vm, element) {
        let element = unique_id_of(on_main_thread(vm), element);
        activate(vm, &page.active_media_session, element, &document);
    }
    session_state_changed(page, vm);
}

fn activate(vm: &Vm, active_session: &ActiveMediaSession, element: i64, document: &CppDocument) {
    let document_id = unique_id_of(on_main_thread(vm), document.cell());
    {
        let mut controlled_elements = active_session.controlled_elements.borrow_mut();
        let entry = controlled_elements.iter_mut().find(|entry| entry.element == element);
        if entry.as_ref().is_some_and(|entry| entry.audible_and_controllable) {
            return;
        }
        let activation_order = active_session.activation_counter.get() + 1;
        active_session.activation_counter.set(activation_order);
        match entry {
            Some(entry) => {
                entry.activation_order = activation_order;
                entry.audible_and_controllable = true;
            }
            None => controlled_elements.push(ControlledElement {
                element,
                document: document_id,
                activation_order,
                audible_and_controllable: true,
            }),
        }
    }

    // A session counts as paused until its media first plays, so a position the page set before that starts advancing
    // only once playback does.
    let position = session_of(vm, document).position_state();
    active_session
        .positions
        .borrow_mut()
        .entry(document_id)
        .or_insert(ReportedPosition {
            explicit: position,
            reported: position,
            playback_state: MediaSessionPlaybackState::Paused,
        });
}

impl ActiveMediaSession {
    /// Whether the element was controlled until now.
    fn stop_controlling(&self, element: i64) -> bool {
        let mut controlled_elements = self.controlled_elements.borrow_mut();
        let count = controlled_elements.len();
        controlled_elements.retain(|entry| entry.element != element);
        controlled_elements.len() != count
    }
}

pub(crate) fn media_element_left_page(page: PageStateRef, vm: &Vm, element: &NodeCell) {
    page.active_media_session
        .stop_controlling(unique_id_of(on_main_thread(vm), element));
    session_state_changed(page, vm);
}

pub(crate) fn media_element_finalized(page: PageStateRef, vm: &Vm, element: i64) {
    unsafe extern "C" fn after_collection(weak_page: *mut c_void) {
        // SAFETY: The pointer is that of the weak reference below, and the task runs once.
        let weak_page = unsafe { GcWeak::from_raw(weak_page.cast()) };
        if let Some(page) = weak_page.get() {
            session_state_changed(page, Vm::of_this_thread());
        }
    }

    if !page.active_media_session.stop_controlling(element) {
        return;
    }
    let weak_page = page.active_media_session.weak_page.get();
    let weak_page = weak_page.expect("a page sets it as it is created").clone();
    // SAFETY: The task takes the weak reference over.
    unsafe {
        vm.heap()
            .enqueue_post_gc_task(after_collection, weak_page.into_raw().cast());
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_media_session_document_became_inactive(document: &LentCppCell<cpp_class::Document>) {
    let vm = document.vm();
    let document = CppDocument::from_lent(document);
    let page = PageState::of_document(&document);
    let document_id = unique_id_of(on_main_thread(vm), document.cell());
    page.active_media_session
        .controlled_elements
        .borrow_mut()
        .retain(|entry| entry.document != document_id);
    session_state_changed(page, vm);
}

fn update_active_document(vm: &Vm, active_session: &ActiveMediaSession) {
    let mut controlled_elements = active_session.controlled_elements.borrow_mut();
    controlled_elements.retain_mut(|entry| {
        let Some(element) = media_element(vm, entry.element) else {
            return false;
        };
        let document = document_of(vm, element.cell());
        entry.audible_and_controllable &= is_audible_and_controllable(vm, element.cell());
        unique_id_of(on_main_thread(vm), document.cell()) == entry.document
            && can_have_the_active_session(&document)
            && !has_media_stream_provider(vm, element.cell())
    });

    let document = controlled_elements
        .iter()
        .max_by_key(|entry| entry.activation_order)
        .map(|entry| entry.document);
    let mut paused_by_user_agent = active_session.paused_by_user_agent.borrow_mut();
    if active_session.document.replace(document) == document {
        paused_by_user_agent.retain(|&id| controlled_elements.iter().any(|entry| entry.element == id));
    } else {
        paused_by_user_agent.clear();
    }

    active_session.positions.borrow_mut().retain(|&id, _| {
        live_node_from_unique_id(on_main_thread(vm), id)
            .is_some_and(|document| can_have_the_active_session(&document_from(document)))
    });
}

fn actual_playback_state(vm: &Vm, document: &CppDocument) -> MediaSessionPlaybackState {
    // https://w3c.github.io/mediasession/#actual-playback-state
    // If the declared playback state is playing, return playing.
    // Otherwise, return the guessed playback state.
    if session_of(vm, document).declared_playback_state() == MediaSessionPlaybackState::Playing {
        return MediaSessionPlaybackState::Playing;
    }

    // https://w3c.github.io/mediasession/#guessed-playback-state
    // The browsing context's guessed playback state is "playing" if any of them is potentially playing and not muted,
    // and is "paused" otherwise.
    let main_thread = on_main_thread(vm);
    let is_playing = PageState::media_elements_of(vm, document)
        .values()
        .iter()
        .any(|element| {
            dom_bindings::media_is_potentially_playing(main_thread, element.cell())
                && !dom_bindings::media_flag(main_thread, element.cell(), MediaFlag::Muted)
        });
    if is_playing {
        MediaSessionPlaybackState::Playing
    } else {
        MediaSessionPlaybackState::Paused
    }
}

fn update_positions(vm: &Vm, active_session: &ActiveMediaSession) {
    for (&id, position) in &mut *active_session.positions.borrow_mut() {
        let document = live_node_from_unique_id(on_main_thread(vm), id).expect("only live documents have a position");
        let document = document_from(document);
        let explicit = session_of(vm, &document).position_state();
        let playback_state = actual_playback_state(vm, &document);
        if position.explicit != explicit {
            position.explicit = explicit;
            position.reported = explicit;
        } else if let Some(reported) = &mut position.reported
            && position.playback_state != playback_state
        {
            let now = MonotonicTime::now();
            if position.playback_state == MediaSessionPlaybackState::Playing {
                *reported = reported.advanced_to(now);
            }
            reported.last_position_updated_time = now;
        }
        position.playback_state = playback_state;
    }
}

fn active_document(vm: &Vm, active_session: &ActiveMediaSession) -> Option<CppDocument> {
    // A document stops being fully active without telling the page when its iframe leaves the tree.
    update_active_document(vm, active_session);
    live_node_from_unique_id(on_main_thread(vm), active_session.document.get()?).map(document_from)
}

/// Has the state reported on a later turn.
pub(crate) fn session_state_changed(page: PageStateRef, vm: &Vm) {
    let active_session = &page.active_media_session;
    update_active_document(vm, active_session);
    // Re-anchor before coalescing reports so a pause and resume in one task can't advance through the paused interval.
    update_positions(vm, active_session);
    if !active_session.report_is_scheduled.replace(true) {
        deferred_invoke(vm, page, |vm, page| report_state(page, vm));
    }
}

#[derive(Clone, Trace)]
struct PendingAction {
    page: PageStateRef,
    #[gc(untraced)]
    details: MediaSessionActionDetails,
}

/// Queues a task to handle the media session action. Actions from the platform don't have an explicit target.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_handle_media_session_action(page: PageStateRef, details: &MediaSessionActionDetails) {
    let vm = Vm::of_this_thread();
    let Some(document) = active_document(vm, &page.active_media_session) else {
        return;
    };
    let global = document.relevant_settings_object().realm().global_object();
    let action = PendingAction {
        page,
        details: *details,
    };
    queue_a_global_task(vm, global, TaskSource::UserInteraction, action, |vm, action| {
        handle_action(action.page, vm, &action.details);
    });
}

/// https://w3c.github.io/mediasession/#handle-media-session-action
fn handle_action(page: PageStateRef, vm: &Vm, details: &MediaSessionActionDetails) {
    // 1. Let session be source's target.
    // 2. If session is null, set session to the active media session.
    // NB: Actions from the platform don't have an explicit target.
    // 3. If session is null, abort these steps.
    let Some(document) = active_document(vm, &page.active_media_session) else {
        return;
    };
    let session = session_of(vm, &document);

    // 4. Let actions be session's supported media session actions.
    // 5. If actions does not contain the key action, abort these steps.
    let Some(handler) = session.action_handler(details.action) else {
        // AD-HOC: The spec aborts without a handler. OS media keys and Now Playing controls must also work on pages
        //         that never call setActionHandler, so apply the default action to the controlled elements.
        let realm = document.relevant_settings_object().realm();
        with_temporary_execution_context(realm, || run_default_action(page, vm, &document, details));
        return;
    };

    // 8. Run the activation notification steps in the browsing context associated with session.
    // AD-HOC: The spec grants activation after the callback. Grant it before the callback so the handler can use
    //         APIs that require user activation while responding to the user's media control.
    Window::run_activation_notification_steps(vm, &document, NotifyPageClient::Yes);

    // 6. Let handler be the MediaSessionActionHandler associated with the key action in actions.
    // 7. Run handler with the details parameter set to: MediaSessionActionDetails.
    details.run_handler(vm, &handler);
}

fn run_default_action(page: PageStateRef, vm: &Vm, document: &CppDocument, details: &MediaSessionActionDetails) {
    match details.action {
        MediaSessionAction::Play
        | MediaSessionAction::Pause
        | MediaSessionAction::Stop
        | MediaSessionAction::Seekbackward
        | MediaSessionAction::Seekforward => {}
        MediaSessionAction::Seekto if details.has_seek_time => {}
        _ => return,
    }
    Window::run_activation_notification_steps(vm, document, NotifyPageClient::Yes);

    let main_thread = on_main_thread(vm);
    let active_session = &page.active_media_session;
    let document_id = unique_id_of(main_thread, document.cell());
    let elements = MarkedVec::new(vm);
    let mut most_recent: Option<(u64, DomNode)> = None;
    for entry in &*active_session.controlled_elements.borrow() {
        let Some(element) = media_element(vm, entry.element).filter(|_| entry.document == document_id) else {
            continue;
        };
        elements.push(element);
        if most_recent.is_none_or(|(activation_order, _)| entry.activation_order > activation_order) {
            most_recent = Some((entry.activation_order, element));
        }
    }
    let id_of = |element: &DomNode| unique_id_of(main_thread, element.cell());

    match details.action {
        MediaSessionAction::Play => {
            let paused = active_session.paused_by_user_agent.take();
            let to_play = MarkedVec::new(vm);
            for element in elements.values().iter() {
                if paused.contains(&id_of(element)) {
                    to_play.push(*element);
                }
            }
            if to_play.is_empty()
                && let Some((_, element)) = most_recent
            {
                to_play.push(element);
            }
            for element in to_play.values().iter() {
                let promise = StoredPromise::create(vm, realm_of_node_document(element.cell()));
                promise.mark_as_handled(vm);
                play_with_promise(vm, element.cell(), promise);
            }
        }
        MediaSessionAction::Pause | MediaSessionAction::Stop => {
            let mut paused = Vec::new();
            for element in elements.values().iter() {
                if !dom_bindings::media_flag(main_thread, element.cell(), MediaFlag::Paused) {
                    paused.push(id_of(element));
                    dom_bindings::media_steps(main_thread, element.cell(), MediaSteps::Pause, 0.0);
                }
            }
            if details.action == MediaSessionAction::Stop {
                active_session.paused_by_user_agent.borrow_mut().clear();
                active_session
                    .controlled_elements
                    .borrow_mut()
                    .retain(|entry| entry.document != document_id);
                session_state_changed(page, vm);
            } else if !paused.is_empty() {
                active_session.paused_by_user_agent.replace(paused);
            }
        }
        action => {
            for element in elements.values().iter() {
                let duration = duration_of(vm, element.cell());
                if !duration.is_finite() {
                    continue;
                }
                let current_time = || dom_bindings::media_number(main_thread, element.cell(), MediaNumber::CurrentTime);
                let offset = if details.has_seek_offset {
                    details.seek_offset
                } else {
                    15.0
                };
                let position = match action {
                    MediaSessionAction::Seekto => details.seek_time.min(duration),
                    MediaSessionAction::Seekbackward => (current_time() - offset).clamp(0.0, duration),
                    _ => (current_time() + offset).clamp(0.0, duration),
                };
                let seeks_fast = action == MediaSessionAction::Seekto && details.has_fast_seek && details.fast_seek;
                let steps = if seeks_fast {
                    MediaSteps::FastSeek
                } else {
                    MediaSteps::SetCurrentTime
                };
                dom_bindings::media_steps(main_thread, element.cell(), steps, position);
            }
        }
    }
}

/// How well an artwork image suits the platform, the best first: images of any size precede those with declared sizes,
/// which precede images without usable sizes. Declared sizes rank by the larger of the width and height deviations from
/// the maximum, preferring squares on ties.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ArtworkRank {
    AnySize,
    Size { deviation: u32, is_oblong: bool },
    NoUsableSize,
}

impl ArtworkRank {
    fn of(image: &MediaImage) -> Self {
        ak::Utf16View::from(image.sizes.as_units())
            .to_utf8()
            .split_ascii_whitespace()
            .filter_map(Self::of_size)
            .min()
            .unwrap_or(Self::NoUsableSize)
    }

    fn of_size(size: &str) -> Option<Self> {
        if size.eq_ignore_ascii_case("any") {
            return Some(Self::AnySize);
        }
        let side = |digits: &str| -> Option<u32> {
            let is_a_number = digits.bytes().all(|byte| byte.is_ascii_digit());
            digits.parse().ok().filter(|&side| is_a_number && side != 0)
        };
        let (width, height) = size.split_once(['x', 'X'])?;
        let (width, height) = (side(width)?, side(height)?);
        let deviation = |side: u32| side.abs_diff(ARTWORK_MAXIMUM_SIDE as u32);
        Some(Self::Size {
            deviation: deviation(width).max(deviation(height)),
            is_oblong: width != height,
        })
    }
}

fn ranked_artwork_urls(images: &[MediaImage]) -> Vec<Url> {
    let mut images: Vec<_> = images.iter().map(|image| (ArtworkRank::of(image), image)).collect();
    images.sort_by_key(|&(rank, _)| rank);
    images
        .iter()
        .map(|(_, image)| {
            // NB: This keeps the entry of a blob URL, so that a page can revoke the URL before its turn comes.
            domurl::parse(image.src.units(), None, None).expect("converting artwork parses its URLs")
        })
        .collect()
}

/// https://w3c.github.io/mediasession/#fetch-image-algorithm
fn update_artwork(page: PageStateRef, vm: &Vm) {
    let document = active_document(vm, &page.active_media_session);
    let artwork = &page.active_media_session.artwork;
    let metadata = document
        .as_ref()
        .and_then(|document| session_of(vm, document).current_metadata());
    let document = page.active_media_session.document.get();
    let version = metadata.map_or(0, |metadata| metadata.artwork_version());
    if document == artwork.document.get() && metadata == *artwork.metadata.borrow() && version == artwork.version.get()
    {
        return;
    }

    let urls = metadata.map_or_else(Vec::new, |metadata| ranked_artwork_urls(&metadata.artwork_images()));
    let is_same_document = artwork.document.replace(document) == document;
    *artwork.metadata.borrow_mut(vm) = metadata;
    artwork.version.set(version);

    // Text changes don't restart a fetch. A decoded image remains usable while the preferred URL is unchanged.
    let has_image = artwork.image.borrow().is_some();
    let is_same_preferred_url = !urls.is_empty() && urls.first() == artwork.urls.borrow().first();
    let can_reuse_image = has_image && artwork.next_index.get() == 1 && is_same_preferred_url;
    let previous_fetch_failed = !has_image && !artwork.is_fetching.get();
    if is_same_document && !previous_fetch_failed && (urls == *artwork.urls.borrow() || can_reuse_image) {
        artwork.urls.replace(urls);
        return;
    }

    // 1. If there are other fetch image algorithms running, cancel existing algorithm execution instances.
    artwork.generation.set(artwork.generation.get() + 1);
    let controller = artwork.fetch_controller.borrow_mut(vm).take();
    if let Some(controller) = controller {
        controller.stop();
    }
    artwork.image.take();
    artwork.next_index.set(0);

    // 2. If metadata's artwork of the active media session is empty, then terminate these steps.
    // 3. If the platform supports displaying media artwork, select a preferred artwork image from metadata's artwork
    //    of the active media session.
    let has_artwork = !urls.is_empty();
    artwork.urls.replace(urls);
    if has_artwork {
        artwork.is_fetching.set(true);
        fetch_next_artwork(page, vm);
    } else {
        finish_artwork(page, vm, None);
    }
}

/// The active document if the artwork is still that of its session. Otherwise, forgets the artwork, so that the next
/// update builds the list again for whichever document is active, and fetches again then.
fn document_of_artwork(page: PageStateRef, vm: &Vm) -> Option<CppDocument> {
    let active_session = &page.active_media_session;
    let document = active_document(vm, active_session);
    if document.is_some() && active_session.document == active_session.artwork.document {
        return document;
    }
    active_session.artwork.document.set(None);
    finish_artwork(page, vm, None);
    None
}

#[derive(Trace)]
struct ArtworkFetch {
    page: PageStateRef,
    #[gc(untraced)]
    generation: u64,
}

impl ProcessResponseConsumeBody for ArtworkFetch {
    fn process_response(&self, vm: &Vm, _: &CppResponseView, body_bytes: BodyBytes<'_>) {
        let (page, generation) = (self.page, self.generation);
        let artwork = &page.active_media_session.artwork;
        if generation != artwork.generation.get() || document_of_artwork(page, vm).is_none() {
            return;
        }
        *artwork.fetch_controller.borrow_mut(vm) = None;

        // 1. Let response be the response given to the fetch's processResponse algorithm.
        // 2. If response's type is not "error", attempt to decode response's body as an image.
        // NB: A response of the type "error" has no body.
        let Some(bytes) = body_bytes.byte_sequence() else {
            fetch_next_artwork(page, vm);
            return;
        };
        let page = CellRoot::new(page);
        decode_first_frame(bytes, move |frame| {
            let (page, vm) = (page.cell(), Vm::of_this_thread());
            if generation != page.active_media_session.artwork.generation.get() {
                return;
            }
            let Some(document) = document_of_artwork(page, vm) else {
                return;
            };

            // 3. If the image format is supported, use the image as the artwork for display in platform UI. Otherwise
            //    the fetch image algorithm fails and terminates.
            // AD-HOC: If an entry fails, try the next ranked entry before giving up on the session's artwork.
            let settings = document.relevant_settings_object();
            match frame.and_then(|frame| scale_down_to_fit(&settings, &frame, ARTWORK_MAXIMUM_SIDE)) {
                Some(image) => finish_artwork(page, vm, Some(image)),
                None => fetch_next_artwork(page, vm),
            }
        });
    }
}

/// https://w3c.github.io/mediasession/#fetch-image-algorithm
fn fetch_next_artwork(page: PageStateRef, vm: &Vm) {
    let Some(document) = document_of_artwork(page, vm) else {
        return;
    };
    let artwork = &page.active_media_session.artwork;
    let Some(url) = artwork.urls.borrow().get(artwork.next_index.get()).cloned() else {
        finish_artwork(page, vm, None);
        return;
    };
    artwork.next_index.set(artwork.next_index.get() + 1);

    // 4. Let request be a new request whose URL is the preferred artwork image's src, destination is "image", mode is
    //    "no-cors", credentials mode is "include", and whose use-URL-credentials flag is set.
    let settings = document.relevant_settings_object();
    let mut request = InfrastructureRequest::new(url);
    request.client = Some(FetchClient::SettingsObject(settings.clone()));
    request.destination = Some(Destination::Image);
    request.mode = Mode::NoCors;
    request.credentials_mode = CredentialsMode::Include;
    request.use_url_credentials = true;

    // 5. Fetch request with the following steps executed as the fetch's processResponse algorithm.
    // NB: Consume the body before handing its bytes to the image decoder.
    let steps = ArtworkFetch {
        page,
        generation: artwork.generation.get(),
    };
    let controller = fetch(
        &settings,
        &materialize(&request),
        &FetchAlgorithms {
            process_response_consume_body: Some(ProcessResponseConsumeBodySteps::new(vm, steps)),
            ..FetchAlgorithms::new(BodyIntent::ConsumeForCallback)
        },
        UseParallelQueue::No,
    );
    *artwork.fetch_controller.borrow_mut(vm) = Some(controller);
}

fn finish_artwork(page: PageStateRef, vm: &Vm, image: Option<ImageFrameHandle>) {
    let artwork = &page.active_media_session.artwork;
    *artwork.fetch_controller.borrow_mut(vm) = None;
    artwork.is_fetching.set(false);
    artwork.image.replace(image);
    session_state_changed(page, vm);
}

/// Resolves the promise once no artwork is being fetched.
pub(crate) fn when_artwork_settled(page: PageStateRef, vm: &Vm, promise: StoredPromise) {
    update_artwork(page, vm);
    let artwork = &page.active_media_session.artwork;
    if artwork.is_fetching.get() {
        artwork.waiters.borrow_mut(vm).push(promise);
    } else {
        promise.resolve(vm, ());
    }
}

/// https://w3c.github.io/mediasession/#update-metadata-algorithm
fn compute_state(page: PageStateRef, vm: &Vm) -> Option<MediaSessionState> {
    // 4. If the user agent wants to display an artwork image, the user agent MUST run the fetch image algorithm.
    // NB: This starts the fetch without delaying the report of the text metadata.
    update_artwork(page, vm);

    // 1. If the active media session is null, unset the media metadata presented to the platform, and terminate these
    //    steps.
    let active_session = &page.active_media_session;
    let document = active_document(vm, active_session)?;
    update_positions(vm, active_session);

    // 2. If the metadata of the active media session is an empty metadata, unset the media metadata presented to the
    //    platform, and terminate these steps.
    // 3. Update the media metadata presented to the platform to match the metadata for the active media session.
    // NB: Empty strings and no artwork represent unset metadata.
    let session = session_of(vm, &document);
    let (title, artist, album) = session
        .current_metadata()
        .map_or_else(Default::default, |metadata| metadata.title_artist_and_album());
    let artwork = session
        .current_metadata()
        .and_then(|_| active_session.artwork.image.borrow().clone());

    let document_id = active_session.document.get();
    let controlled_elements = MarkedVec::new(vm);
    for entry in &*active_session.controlled_elements.borrow() {
        if Some(entry.document) == document_id
            && let Some(element) = media_element(vm, entry.element)
        {
            controlled_elements.push(element);
        }
    }
    let has_finite_duration = controlled_elements
        .values()
        .iter()
        .any(|element| duration_of(vm, element.cell()).is_finite());

    // https://w3c.github.io/mediasession/#position-state
    let (playback_state, mut position) = {
        let positions = active_session.positions.borrow();
        let position = document_id
            .and_then(|id| positions.get(&id))
            .expect("the active document has a position");
        (position.playback_state, position.reported)
    };
    if position.is_none()
        && has_finite_duration
        && controlled_elements.len() == 1
        && let Some(element) = controlled_elements.get(0)
    {
        let main_thread = on_main_thread(vm);
        let number = |number| dom_bindings::media_number(main_thread, element.cell(), number);
        let is_playing = dom_bindings::media_is_potentially_playing(main_thread, element.cell());
        position = Some(PositionState {
            duration: number(MediaNumber::Duration),
            playback_rate: if is_playing {
                number(MediaNumber::PlaybackRate)
            } else {
                0.0
            },
            position: number(MediaNumber::CurrentTime),
            last_position_updated_time: MonotonicTime::now(),
        });
    }

    // https://w3c.github.io/mediasession/#media-session-actions-update-algorithm
    // 1. Let available actions be an array of media session actions.
    // 3. Otherwise, set the available actions to the list of keys available in the active media session's supported
    //    media session actions.
    // AD-HOC: The spec lists only registered handlers here. Include actions the user agent can perform on controlled
    //         elements too, so removing a handler restores the corresponding default control.
    let mut supported_actions = session.supported_actions()
        | MediaSessionAction::Play.bit()
        | MediaSessionAction::Pause.bit()
        | MediaSessionAction::Stop.bit();
    if has_finite_duration {
        supported_actions |= MediaSessionAction::Seekto.bit()
            | MediaSessionAction::Seekbackward.bit()
            | MediaSessionAction::Seekforward.bit();
    }

    Some(MediaSessionState {
        activation_counter: active_session.activation_counter.get(),
        title,
        artist,
        album,
        artwork,
        playback_state,
        position,
        supported_actions,
    })
}

/// Lends the state of the active media session of the page, if it has one, to the steps.
pub(crate) fn with_state<R>(page: PageStateRef, vm: &Vm, steps: impl FnOnce(Option<&FfiMediaSessionState>) -> R) -> R {
    let state = compute_state(page, vm);
    steps(state.as_ref().map(MediaSessionState::to_ffi).as_ref())
}

fn report_state(page: PageStateRef, vm: &Vm) {
    let active_session = &page.active_media_session;
    active_session.report_is_scheduled.set(false);
    let state = compute_state(page, vm);
    let is_reported = match (&*active_session.last_reported_state.borrow(), &state) {
        (None, None) => true,
        (Some(previous), Some(state)) => state.matches(previous),
        _ => false,
    };
    if !is_reported {
        let ffi_state = state.as_ref().map(MediaSessionState::to_ffi);
        // SAFETY: The page is live, and the state is lent for the call.
        unsafe { web_page_did_change_media_session_state(page.page(), ffi_state.as_ref()) };
        active_session.last_reported_state.replace(state);
    }

    // Settle waiters after the coalesced update, since metadata can change while a decode is pending.
    if !active_session.artwork.is_fetching.get() {
        let waiters = MarkedVec::new(vm);
        waiters.extend_from_slice(&core::mem::take(&mut *active_session.artwork.waiters.borrow_mut(vm)));
        for promise in waiters.values().iter() {
            with_temporary_execution_context(promise.realm(), || promise.resolve(vm, ()));
        }
    }
}
