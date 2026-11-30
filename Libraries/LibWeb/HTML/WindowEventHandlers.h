/*
 * Copyright (c) 2022-2025, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

#define ENUMERATE_WINDOW_EVENT_HANDLERS(E)                             \
    E(onafterprint, HTML::EventNames::afterprint)                      \
    E(onbeforeprint, HTML::EventNames::beforeprint)                    \
    E(onbeforeunload, HTML::EventNames::beforeunload)                  \
    E(ongamepadconnected, Gamepad::EventNames::gamepadconnected)       \
    E(ongamepaddisconnected, Gamepad::EventNames::gamepaddisconnected) \
    E(onhashchange, HTML::EventNames::hashchange)                      \
    E(onlanguagechange, HTML::EventNames::languagechange)              \
    E(onmessage, HTML::EventNames::message)                            \
    E(onmessageerror, HTML::EventNames::messageerror)                  \
    E(onoffline, HTML::EventNames::offline)                            \
    E(ononline, HTML::EventNames::online)                              \
    E(onpagehide, HTML::EventNames::pagehide)                          \
    E(onpagereveal, HTML::EventNames::pagereveal)                      \
    E(onpageshow, HTML::EventNames::pageshow)                          \
    E(onpageswap, HTML::EventNames::pageswap)                          \
    E(onpopstate, HTML::EventNames::popstate)                          \
    E(onrejectionhandled, HTML::EventNames::rejectionhandled)          \
    E(onstorage, HTML::EventNames::storage)                            \
    E(onunhandledrejection, HTML::EventNames::unhandledrejection)      \
    E(onunload, HTML::EventNames::unload)

namespace Web::Bindings {

// https://html.spec.whatwg.org/multipage/webappapis.html#windoweventhandlers
// NB: The bindings of Window, HTMLBodyElement and HTMLFrameSetElement call these for the attributes of the mixin.
#undef __ENUMERATE
#define __ENUMERATE(attribute_name, event_name)                                  \
    WEB_API void set_##attribute_name(DOM::EventTarget&, WebIDL::CallbackType*); \
    WEB_API WebIDL::CallbackType* attribute_name(DOM::EventTarget&);
ENUMERATE_WINDOW_EVENT_HANDLERS(__ENUMERATE)
#undef __ENUMERATE

}
