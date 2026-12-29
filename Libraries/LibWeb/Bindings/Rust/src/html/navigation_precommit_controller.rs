/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! NavigationPrecommitController,
//! https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigationprecommitcontroller

use libjs_rust::api::{Trace, Vm};
use libwebcommon_rust::html::url_length::is_url_too_long_to_navigate_to;

use crate::bindings::Exception;
use crate::bindings::WebIdlResult;
use crate::bindings::callback::PromiseCallbackFunction;
use crate::bindings::conversions::UsvString;
use crate::bindings::environment_settings_object::relevant_settings_object;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::html::navigate_event::{InterceptionState, NavigateEvent};
use crate::html::navigation::{
    NavigationHistoryBehavior, NavigationNavigateOptions, can_have_its_url_rewritten, navigation_of_window,
    structured_serialize_session_history_state,
};
use crate::html::navigation_type::NavigationType;

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigationprecommitcontroller
#[derive(Trace)]
pub(crate) struct NavigationPrecommitController {
    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-navigationprecommitcontroller-event
    event: Ref<NavigateEvent>,
}

impl Wrappable for NavigationPrecommitController {}

impl NavigationPrecommitController {
    pub(crate) fn create(vm: &Vm, event: Ref<NavigateEvent>) -> Ref<Self> {
        allocate(vm, |_| Self { event })
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigationprecommitcontroller-redirect
    pub(crate) fn redirect(
        &self,
        cx: &BrandedCallContext<'_>,
        url: UsvString,
        options: NavigationNavigateOptions,
    ) -> WebIdlResult<()> {
        let event = self.event;

        // 1. Assert: this's event's interception state is not "none".
        assert!(event.interception_state() != InterceptionState::None);

        // 2. Perform shared checks given this's event.
        event.perform_shared_checks()?;

        // 3. If this's event's interception state is not "intercepted", then throw an "InvalidStateError" DOMException.
        if event.interception_state() != InterceptionState::Intercepted {
            return Err(Exception::dom(
                "InvalidStateError",
                "Cannot redirect a navigation that is no longer intercepted",
            ));
        }

        // 4. If this's event's navigationType is neither "push" nor "replace", then throw an "InvalidStateError"
        //    DOMException.
        if !matches!(
            event.raw_navigation_type(),
            NavigationType::Push | NavigationType::Replace
        ) {
            return Err(Exception::dom(
                "InvalidStateError",
                "Cannot redirect a navigation that is not a push or replace",
            ));
        }

        // 5. Let document be this's relevant global object's associated Document.
        let window = event.window();
        let document = window.associated_document();

        // 6. Let destinationURL be the result of parsing url given document.
        let settings = relevant_settings_object(window.realm().global_object());
        let destination_url = settings.parse_url(url.as_utf16_string());

        // 7. If destinationURL is failure, then throw a "SyntaxError" DOMException.
        // AD-HOC: A URL that's too long counts as failure.
        let Some(destination_url) = destination_url.filter(|url| !is_url_too_long_to_navigate_to(url)) else {
            return Err(Exception::dom("SyntaxError", "Cannot redirect to an invalid URL"));
        };

        // 8. If document cannot have its URL rewritten to destinationURL, then throw a "SecurityError" DOMException.
        if !can_have_its_url_rewritten(&document, &destination_url) {
            return Err(Exception::dom(
                "SecurityError",
                "Cannot redirect to a URL that the document cannot be rewritten to",
            ));
        }

        // 9. If options["history"] is "push" or "replace", then set this's event's navigationType to options["history"].
        match options.history {
            NavigationHistoryBehavior::Push => event.set_navigation_type(NavigationType::Push),
            NavigationHistoryBehavior::Replace => event.set_navigation_type(NavigationType::Replace),
            NavigationHistoryBehavior::Auto => {}
        }

        // 10. If options["state"] exists:
        if let Some(state) = options.state {
            // 1. Let serializedState be the result of calling StructuredSerializeForStorage(options["state"]). This may
            //    throw an exception.
            let serialized_state = structured_serialize_session_history_state(cx, state.raw())?;

            // 2. Set this's event's destination's state to serializedState.
            event.destination_object().set_state(serialized_state.clone());

            // 3. If this's event's target's ongoing API method tracker is non-null, then set this's event's target's
            //    ongoing API method tracker's serialized state to serializedState.
            if let Some(api_method_tracker) = navigation_of_window(cx.vm(), window).ongoing_api_method_tracker() {
                api_method_tracker.set_serialized_state(Some(serialized_state));
            }
        }

        // 11. Set this's event's destination's URL to destinationURL.
        event.destination_object().set_url(destination_url);

        // 12. If options["info"] exists, then set this's event's info to options["info"].
        if let Some(info) = options.parent.info {
            event.set_info(info);
        }

        Ok(())
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigationprecommitcontroller-addhandler
    pub(crate) fn add_handler(
        &self,
        cx: &BrandedCallContext<'_>,
        handler: PromiseCallbackFunction,
    ) -> WebIdlResult<()> {
        let event = self.event;

        // 1. Assert: this's event's interception state is not "none".
        assert!(event.interception_state() != InterceptionState::None);

        // 2. Perform shared checks given this's event.
        event.perform_shared_checks()?;

        // 3. If this's event's interception state is not "intercepted", then throw an "InvalidStateError" DOMException.
        if event.interception_state() != InterceptionState::Intercepted {
            return Err(Exception::dom(
                "InvalidStateError",
                "Cannot add a handler to a navigation that is no longer intercepted",
            ));
        }

        // 4. Append handler to this's event's navigation handler list.
        event.append_to_navigation_handler_list(cx.vm(), handler);

        Ok(())
    }
}
