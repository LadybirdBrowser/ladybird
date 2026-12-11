/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Forward.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/TrustedTypes/TrustedHTML.h>
#include <LibWeb/WebIDL/CallbackType.h>
#include <LibWeb/WebIDL/ExceptionOr.h>
#include <LibWeb/WebIDL/Promise.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::DOM {

class Node;
class Event;
class EventTarget;
class Document;
class ShadowRoot;

}

namespace Web::Bindings {

WEB_API HTML::Window* window_from_callback(WebIDL::CallbackType&);

WEB_API GC::Ref<CSS::StyleSheetList> style_sheets(DOM::Document&);
WEB_API WebIDL::ExceptionOr<void> write(DOM::Document&, ReadonlySpan<TrustedTypes::TrustedHTML*>, ReadonlySpan<Utf16String>);
WEB_API WebIDL::ExceptionOr<void> writeln(DOM::Document&, ReadonlySpan<TrustedTypes::TrustedHTML*>, ReadonlySpan<Utf16String>);
WEB_API GC::Ptr<ViewTransition::ViewTransition> start_view_transition(DOM::Document&, GC::Ptr<WebIDL::CallbackType> update_callback);

WEB_API GC::Ref<CSS::StyleSheetList> style_sheets(DOM::ShadowRoot&);

}
