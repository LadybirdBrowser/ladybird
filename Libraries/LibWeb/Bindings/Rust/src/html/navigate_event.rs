/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! NavigateEvent, https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigateevent

use core::cell::Cell;

use ak::Utf16String;
use libjs_rust::api::{ConsoleLogLevel, Gc, GcRefCell, Realm, RecordedCell, Trace, Utf16View, Vm};
use libweb_rust::dom::bindings::{self as dom_bindings, OnMainThreadByContract};
use libweb_rust::html::fragment_scrolling::process_scroll_behavior_for_the_fragment;

use crate::bindings::callback::PromiseCallbackFunction;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::global_object::{CppWindow, window_from_global_object};
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::{self, BrandedCallContext, StoredValue};
use crate::bindings::{Exception, WebIdlResult};
use crate::css::css_rule::wrap_cpp_cell;
use crate::dom::abort_controller::AbortController;
use crate::dom::abort_signal::AbortSignal;
use crate::dom::event::inherits_event;
use crate::dom::event::{Event, EventInit};
use crate::html::navigable_scrolling::persisted_state::restore_scroll_position_data;
use crate::html::navigation::navigation_of_window;
use crate::html::navigation_destination::NavigationDestination;
use crate::html::navigation_type::NavigationType;
use crate::xhr::form_data::FormData;

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigationfocusreset
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum NavigationFocusReset {
    AfterTransition,
    Manual,
}

impl NavigationFocusReset {
    fn as_str(self) -> &'static str {
        match self {
            Self::AfterTransition => "after-transition",
            Self::Manual => "manual",
        }
    }
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigationscrollbehavior
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum NavigationScrollBehavior {
    AfterTransition,
    Manual,
}

impl NavigationScrollBehavior {
    fn as_str(self) -> &'static str {
        match self {
            Self::AfterTransition => "after-transition",
            Self::Manual => "manual",
        }
    }
}

/// The dictionary NavigateEventInit of HTML/NavigateEvent.idl.
pub(crate) struct NavigateEventInit {
    pub(crate) parent: EventInit,
    pub(crate) can_intercept: bool,
    pub(crate) destination: Ref<NavigationDestination>,
    pub(crate) download_request: Option<Utf16String>,
    pub(crate) form_data: Option<Ref<FormData>>,
    pub(crate) has_ua_visual_transition: bool,
    pub(crate) hash_change: bool,
    pub(crate) info: Option<StoredValue>,
    pub(crate) navigation_type: NavigationType,
    pub(crate) signal: Ref<AbortSignal>,
    pub(crate) source_element: Option<CppInterface>,
    pub(crate) user_initiated: bool,
}

/// The dictionary NavigationInterceptOptions of HTML/NavigateEvent.idl.
pub(crate) struct NavigationInterceptOptions {
    pub(crate) focus_reset: Option<NavigationFocusReset>,
    pub(crate) handler: Option<PromiseCallbackFunction>,
    pub(crate) precommit_handler: Option<PromiseCallbackFunction>,
    pub(crate) scroll: Option<NavigationScrollBehavior>,
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-navigateevent-interception-state
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum InterceptionState {
    None,
    Intercepted,
    Committed,
    Scrolled,
    Finished,
}

/// What the navigate event firing algorithm initializes a NavigateEvent with.
pub(crate) struct NavigateEventFields {
    pub(crate) cancelable: bool,
    pub(crate) navigation_type: NavigationType,
    pub(crate) destination: Ref<NavigationDestination>,
    pub(crate) can_intercept: bool,
    pub(crate) user_initiated: bool,
    pub(crate) hash_change: bool,
    pub(crate) abort_controller: Option<Ref<AbortController>>,
    pub(crate) signal: Ref<AbortSignal>,
    pub(crate) form_data: Option<Ref<FormData>>,
    pub(crate) download_request: Option<Utf16String>,
    pub(crate) info: StoredValue,
    pub(crate) has_ua_visual_transition: bool,
    pub(crate) source_element: Option<CppCell>,
    pub(crate) classic_history_api_state: Option<Vec<u8>>,
    pub(crate) paused_traversal_check_id: Option<(u64, u64)>,
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigateevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct NavigateEvent {
    event: Event,

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-relevant-global
    window: CppWindow,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-navigateevent-interception-state
    #[gc(untraced = "an enum holds no cells")]
    interception_state: Cell<InterceptionState>,

    #[gc(untraced)]
    has_started_navigate_event_intercept_commit_handler_steps: Cell<bool>,

    // The history operation resuming this intercepted traverse, which is revoked if the event is aborted first: the
    // namespace and the local ID of an HTML::CrossProcessId.
    #[gc(untraced)]
    resume_traversal_operation_id: Cell<Option<(u64, u64)>>,

    #[gc(untraced)]
    paused_traversal_check_id: Option<(u64, u64)>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-navigateevent-navigation-precommit-handler-list
    navigation_precommit_handler_list: GcRefCell<Vec<PromiseCallbackFunction>>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-navigateevent-navigation-handler-list
    navigation_handler_list: GcRefCell<Vec<PromiseCallbackFunction>>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-navigateevent-focusreset
    #[gc(untraced = "an enum holds no cells")]
    focus_reset_behavior: Cell<Option<NavigationFocusReset>>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-navigateevent-scroll
    #[gc(untraced = "an enum holds no cells")]
    scroll_behavior: Cell<Option<NavigationScrollBehavior>>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-navigateevent-abort-controller
    abort_controller: Option<Ref<AbortController>>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-navigateevent-classic-history-api-state
    #[gc(untraced = "serialized state holds no cells")]
    classic_history_api_state: Option<Vec<u8>>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-navigationtype
    #[gc(untraced = "an enum holds no cells")]
    navigation_type: Cell<NavigationType>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-destination
    destination: Ref<NavigationDestination>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-canintercept
    #[gc(untraced)]
    can_intercept: bool,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-userinitiated
    #[gc(untraced)]
    user_initiated: bool,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-hashchange
    #[gc(untraced)]
    hash_change: bool,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-signal
    signal: Ref<AbortSignal>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-formdata
    form_data: Option<Ref<FormData>>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-downloadrequest
    #[gc(untraced = "a string holds no cells")]
    download_request: Option<Utf16String>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-info
    info: RecordedCell<StoredValue>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-hasuavisualtransition
    #[gc(untraced)]
    has_ua_visual_transition: bool,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-sourceelement
    source_element: Option<CppCell>,
}

inherits_event!(NavigateEvent, Event, event);

impl Wrappable for NavigateEvent {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.window.realm())
    }
}

impl NavigateEvent {
    /// A new NavigateEvent named "navigate" whose relevant global object is the Window.
    pub(crate) fn create(vm: &Vm, window: &CppWindow, r#type: &Utf16String, fields: NavigateEventFields) -> Ref<Self> {
        let event = Event::new::<NavigateEvent>(
            r#type,
            &EventInit {
                bubbles: false,
                cancelable: fields.cancelable,
                composed: false,
            },
        );
        allocate(vm, |_| Self {
            event,
            window: window.clone(),
            interception_state: Cell::new(InterceptionState::None),
            has_started_navigate_event_intercept_commit_handler_steps: Cell::new(false),
            resume_traversal_operation_id: Cell::new(None),
            paused_traversal_check_id: fields.paused_traversal_check_id,
            navigation_precommit_handler_list: GcRefCell::new(Vec::new()),
            navigation_handler_list: GcRefCell::new(Vec::new()),
            focus_reset_behavior: Cell::new(None),
            scroll_behavior: Cell::new(None),
            abort_controller: fields.abort_controller,
            classic_history_api_state: fields.classic_history_api_state,
            navigation_type: Cell::new(fields.navigation_type),
            destination: fields.destination,
            can_intercept: fields.can_intercept,
            user_initiated: fields.user_initiated,
            hash_change: fields.hash_change,
            signal: fields.signal,
            form_data: fields.form_data,
            download_request: fields.download_request,
            info: RecordedCell::new(fields.info),
            has_ua_visual_transition: fields.has_ua_visual_transition,
            source_element: fields.source_element,
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: NavigateEventInit,
    ) -> WebIdlResult<Ref<Self>> {
        let window =
            window_from_global_object(cx.realm().global_object()).expect("NavigateEvent is exposed only to windows");
        let parent = &event_init_dict.parent;
        let event = Event::new::<NavigateEvent>(&r#type, parent);
        let object = allocate(cx.vm(), |_| Self {
            event,
            window,
            interception_state: Cell::new(InterceptionState::None),
            has_started_navigate_event_intercept_commit_handler_steps: Cell::new(false),
            resume_traversal_operation_id: Cell::new(None),
            paused_traversal_check_id: None,
            navigation_precommit_handler_list: GcRefCell::new(Vec::new()),
            navigation_handler_list: GcRefCell::new(Vec::new()),
            focus_reset_behavior: Cell::new(None),
            scroll_behavior: Cell::new(None),
            abort_controller: None,
            classic_history_api_state: None,
            navigation_type: Cell::new(event_init_dict.navigation_type),
            destination: event_init_dict.destination,
            can_intercept: event_init_dict.can_intercept,
            user_initiated: event_init_dict.user_initiated,
            hash_change: event_init_dict.hash_change,
            signal: event_init_dict.signal,
            form_data: event_init_dict.form_data,
            download_request: event_init_dict.download_request,
            info: RecordedCell::new(event_init_dict.info.unwrap_or(StoredValue::UNDEFINED)),
            has_ua_visual_transition: event_init_dict.has_ua_visual_transition,
            source_element: event_init_dict.source_element.map(CppInterface::cell),
        });
        Ok(object)
    }

    pub(crate) fn window(&self) -> &CppWindow {
        &self.window
    }

    pub(crate) fn abort_controller(&self) -> Ref<AbortController> {
        self.abort_controller
            .expect("the navigate event firing algorithm gives the event an abort controller")
    }

    pub(crate) fn abort_controller_signal_is_aborted(&self) -> bool {
        self.abort_controller().signal().aborted()
    }

    pub(crate) fn interception_state(&self) -> InterceptionState {
        self.interception_state.get()
    }

    pub(crate) fn set_interception_state(&self, state: InterceptionState) {
        self.interception_state.set(state);
    }

    /// The handler of the navigation precommit handler list at the index, if there is one.
    pub(crate) fn navigation_precommit_handler(&self, index: usize) -> Option<PromiseCallbackFunction> {
        self.navigation_precommit_handler_list.borrow().get(index).cloned()
    }

    /// The handler of the navigation handler list at the index, if there is one.
    pub(crate) fn navigation_handler(&self, index: usize) -> Option<PromiseCallbackFunction> {
        self.navigation_handler_list.borrow().get(index).cloned()
    }

    pub(crate) fn has_navigation_precommit_handlers(&self) -> bool {
        !self.navigation_precommit_handler_list.borrow().is_empty()
    }

    pub(crate) fn append_to_navigation_handler_list(&self, vm: &Vm, handler: PromiseCallbackFunction) {
        self.navigation_handler_list.borrow_mut(vm).push(handler);
    }

    pub(crate) fn classic_history_api_state(&self) -> Option<&[u8]> {
        self.classic_history_api_state.as_deref()
    }

    pub(crate) fn has_started_navigate_event_intercept_commit_handler_steps(&self) -> bool {
        self.has_started_navigate_event_intercept_commit_handler_steps.get()
    }

    pub(crate) fn set_has_started_navigate_event_intercept_commit_handler_steps(&self) {
        self.has_started_navigate_event_intercept_commit_handler_steps.set(true);
    }

    pub(crate) fn resume_traversal_operation_id(&self) -> Option<(u64, u64)> {
        self.resume_traversal_operation_id.get()
    }

    pub(crate) fn paused_traversal_check_id(&self) -> Option<(u64, u64)> {
        self.paused_traversal_check_id
    }

    pub(crate) fn set_resume_traversal_operation_id(&self, id: (u64, u64)) {
        self.resume_traversal_operation_id.set(Some(id));
    }

    pub(crate) fn raw_navigation_type(&self) -> NavigationType {
        self.navigation_type.get()
    }

    pub(crate) fn set_navigation_type(&self, navigation_type: NavigationType) {
        self.navigation_type.set(navigation_type);
    }

    pub(crate) fn destination_object(&self) -> Ref<NavigationDestination> {
        self.destination
    }

    pub(crate) fn set_info(&self, info: StoredValue) {
        self.info.set(info);
    }

    // The navigationType, destination, canIntercept, userInitiated, hashChange, signal, formData, downloadRequest,
    // info, hasUAVisualTransition, and sourceElement attributes must return the values they are initialized to.

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-navigationtype
    pub(crate) fn navigation_type(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<NavigationType> {
        Ok(self.navigation_type.get())
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-destination
    pub(crate) fn destination(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<NavigationDestination>> {
        Ok(self.destination)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-canintercept
    pub(crate) fn can_intercept(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.can_intercept)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-userinitiated
    pub(crate) fn user_initiated(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.user_initiated)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-hashchange
    pub(crate) fn hash_change(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.hash_change)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-signal
    pub(crate) fn signal(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<AbortSignal>> {
        Ok(self.signal)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-formdata
    pub(crate) fn form_data(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<FormData>>> {
        Ok(self.form_data)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-downloadrequest
    pub(crate) fn download_request(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        Ok(self.download_request.clone())
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-info
    pub(crate) fn info<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        Ok(self.info.get().load(cx))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-hasuavisualtransition
    pub(crate) fn has_ua_visual_transition(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.has_ua_visual_transition)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-sourceelement
    pub(crate) fn source_element(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        Ok(self.source_element.as_ref().map(|element| wrap_cpp_cell(cx, element)))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-intercept
    pub(crate) fn intercept(
        &self,
        cx: &BrandedCallContext<'_>,
        options: NavigationInterceptOptions,
    ) -> WebIdlResult<()> {
        // The intercept(options) method steps are:

        // 1. Perform shared checks given this.
        self.perform_shared_checks()?;

        // 2. If this's canIntercept attribute was initialized to false, then throw a "SecurityError" DOMException.
        if !self.can_intercept {
            return Err(Exception::dom("SecurityError", "NavigateEvent cannot be intercepted"));
        }

        // 3. If this's dispatch flag is unset, then throw an "InvalidStateError" DOMException.
        if !self.event.core().dispatch() {
            return Err(Exception::dom(
                "InvalidStateError",
                "NavigationEvent is not dispatched yet",
            ));
        }

        // AD-HOC: Throw an "InvalidStateError" DOMException if this's abort controller's signal is aborted.
        //         See https://github.com/whatwg/html/pull/13321
        if self.abort_controller_signal_is_aborted() {
            return Err(Exception::dom("InvalidStateError", "NavigateEvent has been aborted"));
        }

        // 4. If options["precommitHandler"] exists:
        if let Some(precommit_handler) = options.precommit_handler {
            // 1. If this's cancelable attribute is initialized to false, then throw an "InvalidStateError" DOMException.
            if !self.event.core().cancelable() {
                return Err(Exception::dom(
                    "InvalidStateError",
                    "Cannot use a precommit handler with a NavigateEvent that is not cancelable",
                ));
            }

            // 2. Append options["precommitHandler"] to this's navigation precommit handler list.
            self.navigation_precommit_handler_list
                .borrow_mut(cx.vm())
                .push(precommit_handler);
        }

        // 5. Assert: this's interception state is either "none" or "intercepted".
        assert!(matches!(
            self.interception_state.get(),
            InterceptionState::None | InterceptionState::Intercepted
        ));

        // 6. Set this's interception state to "intercepted".
        self.interception_state.set(InterceptionState::Intercepted);

        // 7. If options["handler"] exists, then append it to this's navigation handler list.
        if let Some(handler) = options.handler {
            self.navigation_handler_list.borrow_mut(cx.vm()).push(handler);
        }

        // 8. If options["focusReset"] exists, then:
        if let Some(focus_reset) = options.focus_reset {
            // 1. If this's focus reset behavior is not null, and it is not equal to options["focusReset"],
            //    then the user agent may report a warning to the console indicating that the focusReset option
            //    for a previous call to intercept() was overridden by this new value, and the previous value
            //    will be ignored.
            if let Some(previous) = self.focus_reset_behavior.get()
                && previous != focus_reset
            {
                report_warning(
                    cx,
                    &format!(
                        "focusReset behavior on NavigationEvent overridden (was: {}, now: {})",
                        previous.as_str(),
                        focus_reset.as_str()
                    ),
                );
            }

            // 2. Set this's focus reset behavior to options["focusReset"].
            self.focus_reset_behavior.set(Some(focus_reset));
        }

        // 9. If options["scroll"] exists, then:
        if let Some(scroll) = options.scroll {
            // 1. If this's scroll behavior is not null, and it is not equal to options["scroll"], then the user
            //    agent may report a warning to the console indicating that the scroll option for a previous call
            //    to intercept() was overridden by this new value, and the previous value will be ignored.
            if let Some(previous) = self.scroll_behavior.get()
                && previous != scroll
            {
                report_warning(
                    cx,
                    &format!(
                        "scroll option on NavigationEvent overridden (was: {}, now: {})",
                        previous.as_str(),
                        scroll.as_str()
                    ),
                );
            }

            // 2. Set this's scroll behavior to options["scroll"].
            self.scroll_behavior.set(Some(scroll));
        }
        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigateevent-scroll
    pub(crate) fn scroll(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // The scroll() method steps are:
        // 1. Perform shared checks given this.
        self.perform_shared_checks()?;

        // 2. If this's interception state is not "committed", then throw an "InvalidStateError" DOMException.
        if self.interception_state.get() != InterceptionState::Committed {
            return Err(Exception::dom(
                "InvalidStateError",
                "Cannot scroll NavigationEvent that is not committed",
            ));
        }

        // 3. Process scroll behavior given this.
        self.process_scroll_behavior();

        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigateevent-perform-shared-checks
    pub(crate) fn perform_shared_checks(&self) -> WebIdlResult<()> {
        // To perform shared checks for a NavigateEvent event:

        // 1. If event's relevant global object's associated Document is not fully active,
        //    then throw an "InvalidStateError" DOMException.
        if !self.window.associated_document().is_fully_active() {
            return Err(Exception::dom("InvalidStateError", "Document is not fully active"));
        }

        // 2. If event's isTrusted attribute was initialized to false, then throw a "SecurityError" DOMException.
        if !self.event.core().is_trusted() {
            return Err(Exception::dom("SecurityError", "NavigateEvent is not trusted"));
        }

        // 3. If event's canceled flag is set, then throw an "InvalidStateError" DOMException.
        if self.event.core().canceled() {
            return Err(Exception::dom("InvalidStateError", "NavigateEvent already cancelled"));
        }

        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#process-scroll-behavior
    fn process_scroll_behavior(&self) {
        // To process scroll behavior given a NavigateEvent event:

        // 1. Assert: event's interception state is "committed".
        assert!(self.interception_state.get() == InterceptionState::Committed);

        // 2. Set event's interception state to "scrolled".
        self.interception_state.set(InterceptionState::Scrolled);

        // 3. If event's navigationType was initialized to "traverse", then restore scroll position data given event's
        //    relevant global object's navigable's active session history entry.
        if self.navigation_type.get() == NavigationType::Traverse {
            let document = self.window.associated_document();
            if let Some(entry) = (document.navigable()).and_then(|navigable| navigable.active_session_history_entry()) {
                restore_scroll_position_data(document.cell(), &entry);
            }
        }
        // 4. Otherwise:
        else {
            // SAFETY: The bindings run on the main thread.
            let cx = unsafe { OnMainThreadByContract::new() };
            process_scroll_behavior_for_the_fragment(cx, self.window.associated_document().cell());
        }
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#potentially-process-scroll-behavior
    fn potentially_process_scroll_behavior(&self) {
        // 1. Assert: event's interception state is "committed" or "scrolled".
        assert!(matches!(
            self.interception_state.get(),
            InterceptionState::Committed | InterceptionState::Scrolled
        ));

        // 2. If event's interception state is "scrolled", then return.
        if self.interception_state.get() == InterceptionState::Scrolled {
            return;
        }

        // 3. If event's scroll behavior is "manual", then return.
        // NOTE: If it was left as null, then we treat that as "after-transition", and continue onward.
        if self.scroll_behavior.get() == Some(NavigationScrollBehavior::Manual) {
            return;
        }

        // 4. Process scroll behavior given event.
        self.process_scroll_behavior();
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#potentially-reset-the-focus
    fn potentially_reset_the_focus(&self, vm: &Vm) {
        // 1. Assert: event's interception state is "committed" or "scrolled".
        assert!(matches!(
            self.interception_state.get(),
            InterceptionState::Committed | InterceptionState::Scrolled
        ));

        // 2. Let navigation be event's relevant global object's navigation API.
        let navigation = navigation_of_window(vm, &self.window);

        // 3. Let focusChanged be navigation's focus changed during ongoing navigation.
        let focus_changed = navigation.focus_changed_during_ongoing_navigation();

        // 4. Set navigation's focus changed during ongoing navigation to false.
        navigation.set_focus_changed_during_ongoing_navigation(false);

        // 5. If focusChanged is true, then return.
        if focus_changed {
            return;
        }

        // 6. If event's focus reset behavior is "manual", then return.
        // NOTE: If it was left as null, then we treat that as "after-transition", and continue onward.
        if self.focus_reset_behavior.get() == Some(NavigationFocusReset::Manual) {
            return;
        }

        // 7. Let document be event's relevant global object's associated Document.
        let document = self.window.associated_document();

        // 8. FIXME: Let focusTarget be the autofocus delegate for document.
        // 9. If focusTarget is null, then set focusTarget to document's body element.
        // 10. If focusTarget is null, then set focusTarget to document's document element.
        let cx = world::on_main_thread(vm);
        let focus_target = dom_bindings::document_body(cx, document.cell())
            .or_else(|| dom_bindings::document_element(cx, document.cell()));

        // 11. Run the focusing steps for focusTarget, with document's viewport as the fallback target.
        dom_bindings::run_focusing_steps(
            cx,
            focus_target.as_ref().map(|target| target.cell()),
            Some(document.cell()),
        );

        // FIXME: 12. Move the sequential focus navigation starting point to focusTarget.
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigateevent-finish
    pub(crate) fn finish(&self, vm: &Vm, did_fulfill: bool) {
        // 1. Assert: event's interception state is not "intercepted" or "finished".
        assert!(!matches!(
            self.interception_state.get(),
            InterceptionState::Intercepted | InterceptionState::Finished
        ));

        // 2. If event's interception state is "none", then return.
        if self.interception_state.get() == InterceptionState::None {
            return;
        }

        // 3. Potentially reset the focus given event.
        self.potentially_reset_the_focus(vm);

        // 4. If didFulfill is true, then potentially process scroll behavior given event.
        if did_fulfill {
            self.potentially_process_scroll_behavior();
        }

        // 5. Set event's interception state to "finished".
        self.interception_state.set(InterceptionState::Finished);
    }
}

// NB: Each console writes its warnings to the same debug output.
fn report_warning(_cx: &BrandedCallContext<'_>, message: &str) {
    crate::html::debug_output::output_debug_message(
        ConsoleLogLevel::Warn,
        Utf16View::of_string(&Utf16String::from_utf8(message)),
    );
}
