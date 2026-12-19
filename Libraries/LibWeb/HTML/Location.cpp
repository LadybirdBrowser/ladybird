/*
 * Copyright (c) 2020-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2025, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibURL/URL.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/CrossOrigin/AbstractOperations.h>
#include <LibWeb/HTML/Location.h>
#include <LibWeb/HTML/NavigateParams.h>
#include <LibWeb/HTML/RemoteNavigable.h>
#include <LibWeb/HTML/RemoteWindow.h>
#include <LibWeb/HTML/Window.h>

namespace Web::HTML {

static_assert(to_underlying(Bindings::NavigationHistoryBehavior::Auto) == 0);
static_assert(to_underlying(Bindings::NavigationHistoryBehavior::Push) == 1);
static_assert(to_underlying(Bindings::NavigationHistoryBehavior::Replace) == 2);

extern "C" {
// Defined in Bindings/Rust/src/html/location.rs.
void* web_html_location_create(RemoteWindow&);

// Called by Bindings/Rust/src/html/location.rs.
DOM::Document* web_html_location_window_active_document(Window*);
bool web_html_location_window_is_same_origin(Window*);
Navigable* web_html_location_remote_window_navigable(RemoteWindow*);
bool web_html_location_navigable_active_document_is_completely_loaded(Navigable*);
bool web_html_location_navigate(DOM::RustFFI::HookException*, Navigable*, URL::FFI::RustUrl const*, DOM::Document* source_document, Bindings::NavigationHistoryBehavior);
}

GC::Ref<Location> Location::create(RemoteWindow& window)
{
    return GC::Ref { *static_cast<Location*>(web_html_location_create(window)) };
}

DOM::Document* web_html_location_window_active_document(Window* window)
{
    auto browsing_context = window->browsing_context();
    return browsing_context ? browsing_context->active_document() : nullptr;
}

bool web_html_location_window_is_same_origin(Window* window)
{
    return is_platform_object_same_origin(*window);
}

Navigable* web_html_location_remote_window_navigable(RemoteWindow* window)
{
    return window->navigable().ptr();
}

bool web_html_location_navigable_active_document_is_completely_loaded(Navigable* navigable)
{
    return navigable->active_document_is_completely_loaded();
}

bool web_html_location_navigate(DOM::RustFFI::HookException* exception, Navigable* navigable, URL::FFI::RustUrl const* rust_url, DOM::Document* source_document, Bindings::NavigationHistoryBehavior history_handling)
{
    URL::URL url;
    URL::URL::set_from_rust_callback(&url, rust_url);
    return DOM::completed_normally(*exception, navigable->navigate({
                                                   .url = move(url),
                                                   .source_document = source_document,
                                                   .exceptions_enabled = true,
                                                   .history_handling = history_handling,
                                               }));
}

}
