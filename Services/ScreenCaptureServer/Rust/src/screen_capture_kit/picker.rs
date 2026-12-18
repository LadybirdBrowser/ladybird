/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The system's picker, in which the user selects a display or a window. This process presents the picker itself, as
//! only the process that presented it may capture what was selected in it.
//!
//! The picker is one object per process, which is only reached on the main thread. It is active, and its observer
//! registered, only while a selection is pending, so that the system's own controls cannot hand the process a selection
//! that nobody asked for. The picker answers its observer on a thread of its choosing, and the answer is taken to the
//! main thread, where it completes the selection that was pending as the picker answered. Nothing takes a presented
//! picker down, and its answers do not say which presentation they are for, so a selection that is cancelled stays
//! pending until the picker answers: what it selects then is let go of, and it is presented for no other selection
//! before.

use super::ScreenCaptureKitSource;
use super::frameworks::{CGRect, Frameworks};
use super::stream::StreamOutputClass;
use super::stream_driver::{MISSING_ENTITLEMENTS, NOT_SUPPORTED, USER_DECLINED, size_in_pixels};
use crate::backend::{
    CancelledSelection, CompletedSelection, PendingSelection, Selection, SelectionCompletion, SelectionError,
    SelectionOptions, SelectionResult, SurfaceKind,
};
use ladybird_objc::{
    AutoreleasePool, Class, ClassDefinition, DefinedClass, DispatchQueue, Id, ObjcBool, RawId, ThreadSafeId, sel, send,
};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

/// What a window that has no title, and whose application has no name, is called for Hub.
pub const WINDOW_LABEL: &str = "Window";
/// What a display is called for Hub, as ScreenCaptureKit gives displays no names.
pub const DISPLAY_LABEL: &str = "Entire screen";

// SCContentSharingPickerMode of <ScreenCaptureKit/SCContentSharingPicker.h>.
pub const PICKER_MODE_SINGLE_WINDOW: usize = 1 << 0;
pub const PICKER_MODE_SINGLE_DISPLAY: usize = 1 << 4;

// SCShareableContentStyle of <ScreenCaptureKit/SCShareableContent.h>.
const CONTENT_STYLE_WINDOW: isize = 1;
const CONTENT_STYLE_DISPLAY: isize = 2;

/// The modes of the picker that offer what the options do.
pub fn picker_modes(options: &SelectionOptions) -> usize {
    let mut modes = 0;
    if options.offer_windows {
        modes |= PICKER_MODE_SINGLE_WINDOW;
    }
    if options.offer_monitors {
        modes |= PICKER_MODE_SINGLE_DISPLAY;
    }
    modes
}

/// The kind of source that a content filter of the style captures, where it is one that a selection can offer.
pub fn surface_kind_of_style(style: isize) -> Option<SurfaceKind> {
    match style {
        CONTENT_STYLE_WINDOW => Some(SurfaceKind::Window),
        CONTENT_STYLE_DISPLAY => Some(SurfaceKind::Monitor),
        _ => None,
    }
}

pub fn offers(options: &SelectionOptions, kind: SurfaceKind) -> bool {
    match kind {
        SurfaceKind::Monitor => options.offer_monitors,
        SurfaceKind::Window => options.offer_windows,
    }
}

/// How a selection fails whose picker could not be presented.
pub fn selection_error_for_failure_to_start(is_screen_capture_kit_error: bool, code: isize) -> SelectionError {
    match (is_screen_capture_kit_error, code) {
        (true, USER_DECLINED) => SelectionError::CancelledByUser,
        (true, MISSING_ENTITLEMENTS | NOT_SUPPORTED) => SelectionError::NotAvailable,
        _ => SelectionError::Failed,
    }
}

/// What a source is called for Hub: a window by its title, or by the name of its application where it has no title.
pub fn label_for(kind: SurfaceKind, window_title: Option<String>, application_name: Option<String>) -> String {
    match kind {
        SurfaceKind::Monitor => DISPLAY_LABEL.to_string(),
        SurfaceKind::Window => window_title
            .filter(|title| !title.trim().is_empty())
            .or_else(|| application_name.filter(|name| !name.trim().is_empty()))
            .unwrap_or_else(|| WINDOW_LABEL.to_string()),
    }
}

enum PickerAnswer {
    // An SCContentFilter, which is only messaged on the main thread.
    Selected(ThreadSafeId),
    Cancelled,
    FailedToStart(StartFailure),
}

struct StartFailure {
    is_screen_capture_kit_error: bool,
    code: isize,
    description: String,
}

struct PendingPick {
    selection_id: u64,
    options: SelectionOptions,
    completion: SelectionCompletion,
    is_cancelled: bool,
}

pub struct PickerObserver(Weak<PickerShared>);

pub type PickerObserverClass = DefinedClass<PickerObserver>;

pub fn register_picker_observer_class() -> Option<PickerObserverClass> {
    ClassDefinition::<PickerObserver>::new(c"LadybirdScreenCapturePickerObserver")
        .conforming_to(c"SCContentSharingPickerObserver")
        .with_method(
            sel!("contentSharingPicker:didCancelForStream:"),
            |observer: &PickerObserver, _picker: RawId, stream: RawId| {
                observer.answered(!stream.is_nil(), || Some(PickerAnswer::Cancelled));
            },
        )
        .with_method(
            sel!("contentSharingPicker:didUpdateWithFilter:forStream:"),
            |observer: &PickerObserver, _picker: RawId, filter: RawId, stream: RawId| {
                observer.answered(!stream.is_nil(), || {
                    // SAFETY: The picker passes a live content filter, which may be retained and released on any thread,
                    // and which is only messaged on the main thread.
                    let filter = unsafe { Id::retain(filter.as_ptr()).map(|filter| ThreadSafeId::new(filter)) }?;
                    Some(PickerAnswer::Selected(filter))
                });
            },
        )
        .with_method(
            sel!("contentSharingPickerStartDidFailWithError:"),
            |observer: &PickerObserver, error: RawId| {
                let Some(shared) = observer.0.upgrade() else {
                    return;
                };
                let (is_screen_capture_kit_error, code, description) = shared.frameworks.describe_error(error.as_ptr());
                observer.answered(false, move || {
                    Some(PickerAnswer::FailedToStart(StartFailure {
                        is_screen_capture_kit_error,
                        code,
                        description,
                    }))
                });
            },
        )
        .register()
}

impl PickerObserver {
    // The picker also answers for a stream that it was presented for, which this process never does.
    fn answered(&self, is_for_a_stream: bool, answer: impl FnOnce() -> Option<PickerAnswer>) {
        if is_for_a_stream {
            return;
        }
        let Some(shared) = self.0.upgrade() else {
            return;
        };
        let Some(selection_id) = shared.lock_pending().as_ref().map(|pick| pick.selection_id) else {
            return;
        };
        let Some(answer) = answer() else {
            return;
        };
        DispatchQueue::main().run_async(move || shared.finish(selection_id, answer));
    }
}

pub struct PickerShared {
    frameworks: Arc<Frameworks>,
    stream_output_class: StreamOutputClass,
    // Only messaged on the main thread.
    observer: ThreadSafeId,
    pending: Mutex<Option<PendingPick>>,
    next_selection_id: AtomicU64,
}

fn shared_picker() -> Option<RawId> {
    let class = Class::named(c"SCContentSharingPicker")?;
    // SAFETY: `+sharedPicker` takes nothing and answers the picker of the process.
    let picker: RawId = unsafe { send(class.as_ptr(), sel!("sharedPicker"), ()) };
    (!picker.is_nil()).then_some(picker)
}

// Only macOS 27 and later say whether capture is available at all.
fn picker_says_capture_is_unavailable(picker: RawId) -> bool {
    // SAFETY: Every object answers `respondsToSelector:`, and `isAvailable` answers a BOOL.
    unsafe {
        send::<_, ObjcBool>(picker.as_ptr(), sel!("respondsToSelector:"), (sel!("isAvailable"),)) != 0
            && send::<_, ObjcBool>(picker.as_ptr(), sel!("isAvailable"), ()) == 0
    }
}

impl PickerShared {
    pub fn new(
        frameworks: Arc<Frameworks>,
        observer_class: PickerObserverClass,
        stream_output_class: StreamOutputClass,
    ) -> Arc<Self> {
        Arc::new_cyclic(|shared| Self {
            frameworks,
            stream_output_class,
            observer: observer_class.new_object(PickerObserver(shared.clone())),
            pending: Mutex::new(None),
            next_selection_id: AtomicU64::new(1),
        })
    }

    fn lock_pending(&self) -> MutexGuard<'_, Option<PendingPick>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Presents the picker. Called on the main thread.
    pub fn select(
        self: &Arc<Self>,
        options: &SelectionOptions,
        completion: SelectionCompletion,
    ) -> Box<dyn PendingSelection> {
        let _pool = AutoreleasePool::push();
        let mut pending = self.lock_pending();
        if pending.is_some() {
            drop(pending);
            ak::warnln!("ScreenCaptureServer: The picker is presented for another selection already");
            completion(Err(SelectionError::Failed));
            return Box::new(CompletedSelection);
        }
        let Some(picker) = shared_picker() else {
            drop(pending);
            completion(Err(SelectionError::NotAvailable));
            return Box::new(CompletedSelection);
        };
        if picker_says_capture_is_unavailable(picker) {
            drop(pending);
            completion(Err(SelectionError::NotAvailable));
            return Box::new(CompletedSelection);
        }
        let Some(configuration) = picker_configuration(options) else {
            drop(pending);
            completion(Err(SelectionError::Failed));
            return Box::new(CompletedSelection);
        };

        let selection_id = self.next_selection_id.fetch_add(1, Ordering::Relaxed);
        *pending = Some(PendingPick {
            selection_id,
            options: options.clone(),
            completion,
            is_cancelled: false,
        });
        // NB: The picker may answer before present returns, which takes the lock.
        drop(pending);

        // SAFETY: The picker takes a configuration, which it copies, and an observer, which it keeps until it is removed.
        // `active` is a BOOL property, and `present` takes nothing.
        unsafe {
            send::<_, ()>(
                picker.as_ptr(),
                sel!("setDefaultConfiguration:"),
                (configuration.as_ptr(),),
            );
            send::<_, ()>(picker.as_ptr(), sel!("addObserver:"), (self.observer.as_ptr(),));
            send::<_, ()>(picker.as_ptr(), sel!("setActive:"), (ObjcBool::from(true),));
            send::<_, ()>(picker.as_ptr(), sel!("present"), ());
        }
        Box::new(PickerSelection {
            shared: Arc::downgrade(self),
            selection_id,
        })
    }

    // Completes the selection with what the picker answered, unless it is no longer pending. Called on the main thread.
    fn finish(&self, selection_id: u64, answer: PickerAnswer) {
        let _pool = AutoreleasePool::push();
        let pick = {
            let mut pending = self.lock_pending();
            if !pending.as_ref().is_some_and(|pick| pick.selection_id == selection_id) {
                return;
            }
            pending.take()
        };
        let Some(pick) = pick else {
            return;
        };
        if let Some(picker) = shared_picker() {
            // SAFETY: `active` is a BOOL property, and the picker takes the observer that it was given.
            unsafe {
                send::<_, ()>(picker.as_ptr(), sel!("setActive:"), (ObjcBool::from(false),));
                send::<_, ()>(picker.as_ptr(), sel!("removeObserver:"), (self.observer.as_ptr(),));
            }
        }
        let result = match answer {
            PickerAnswer::Selected(_) if pick.is_cancelled => Err(SelectionError::Failed),
            PickerAnswer::Selected(filter) => self.source_of(filter, &pick.options),
            PickerAnswer::Cancelled => Err(SelectionError::CancelledByUser),
            PickerAnswer::FailedToStart(error) => {
                ak::warnln!("ScreenCaptureServer: The picker failed to start: {}", error.description);
                Err(selection_error_for_failure_to_start(
                    error.is_screen_capture_kit_error,
                    error.code,
                ))
            }
        };
        (pick.completion)(result);
    }

    // Called on the main thread.
    fn cancel(&self, selection_id: u64) -> CancelledSelection {
        match self.lock_pending().as_mut() {
            Some(pick) if pick.selection_id == selection_id => {
                pick.is_cancelled = true;
                CancelledSelection::StillAsksTheUser
            }
            _ => CancelledSelection::Over,
        }
    }

    fn source_of(&self, filter: ThreadSafeId, options: &SelectionOptions) -> SelectionResult {
        let responds = |selector| filter.responds_to(selector);
        if !(responds(sel!("style")) && responds(sel!("contentRect")) && responds(sel!("pointPixelScale"))) {
            return Err(SelectionError::Failed);
        }
        // SAFETY: A content filter answers its style, the rectangle of its content in points, and the pixels of a point.
        let (style, content_rect, pixels_per_point) = unsafe {
            (
                send::<_, isize>(filter.as_ptr(), sel!("style"), ()),
                send::<_, CGRect>(filter.as_ptr(), sel!("contentRect"), ()),
                send::<_, f32>(filter.as_ptr(), sel!("pointPixelScale"), ()),
            )
        };
        let Some(kind) = surface_kind_of_style(style).filter(|kind| offers(options, *kind)) else {
            ak::warnln!("ScreenCaptureServer: The picker selected something of style {style}, which was not offered");
            return Err(SelectionError::Failed);
        };
        let Some(source_size) = size_in_pixels(content_rect.width, content_rect.height, f64::from(pixels_per_point))
        else {
            return Err(SelectionError::Failed);
        };
        let label = self.label_of(&filter, kind);
        Ok(Selection {
            kind,
            label,
            source: Box::new(ScreenCaptureKitSource {
                filter,
                source_size,
                frameworks: self.frameworks.clone(),
                stream_output_class: self.stream_output_class,
            }),
        })
    }

    // Only macOS 15.2 and later say which windows a filter includes.
    fn label_of(&self, filter: &Id, kind: SurfaceKind) -> String {
        let mut window_title = None;
        let mut application_name = None;
        if kind == SurfaceKind::Window && filter.responds_to(sel!("includedWindows")) {
            // SAFETY: A filter answers the array of its windows, an array answers its first object or nil, a window
            // answers its title and its application, each of which may be nil, and an application answers its name.
            unsafe {
                let windows: RawId = send(filter.as_ptr(), sel!("includedWindows"), ());
                let window: Option<RawId> = (!windows.is_nil())
                    .then(|| send(windows.as_ptr(), sel!("firstObject"), ()))
                    .filter(|window: &RawId| !window.is_nil());
                if let Some(window) = window {
                    window_title = self.frameworks.text_of(send(window.as_ptr(), sel!("title"), ()));
                    let application: RawId = send(window.as_ptr(), sel!("owningApplication"), ());
                    if !application.is_nil() {
                        application_name =
                            self.frameworks
                                .text_of(send(application.as_ptr(), sel!("applicationName"), ()));
                    }
                }
            }
        }
        label_for(kind, window_title, application_name)
    }
}

fn picker_configuration(options: &SelectionOptions) -> Option<Id> {
    let configuration = Class::named(c"SCContentSharingPickerConfiguration")?.new_object();
    // SAFETY: `allowedPickerModes` is an NSUInteger property and `allowsChangingSelectedContent` a BOOL one.
    unsafe {
        send::<_, ()>(
            configuration.as_ptr(),
            sel!("setAllowedPickerModes:"),
            (picker_modes(options),),
        );
        // NB: The selected source is the session's, which Hub named once, so the user stops a session rather than
        //     changing what it captures.
        send::<_, ()>(
            configuration.as_ptr(),
            sel!("setAllowsChangingSelectedContent:"),
            (ObjcBool::from(false),),
        );
    }
    Some(configuration)
}

struct PickerSelection {
    shared: Weak<PickerShared>,
    selection_id: u64,
}

impl PendingSelection for PickerSelection {
    fn cancel(&mut self) -> CancelledSelection {
        match self.shared.upgrade() {
            Some(shared) => shared.cancel(self.selection_id),
            None => CancelledSelection::Over,
        }
    }
}
