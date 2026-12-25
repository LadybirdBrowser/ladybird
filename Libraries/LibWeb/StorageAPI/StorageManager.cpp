/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/Page.h>

namespace Web::StorageAPI {

extern "C" {

// Declared on the Rust side in Bindings/Rust/src/storage_api/storage_shelf.rs.
u64 web_storage_api_storage_usage(HTML::EnvironmentSettingsObject*);
}

u64 web_storage_api_storage_usage(HTML::EnvironmentSettingsObject* environment)
{
    // FIXME: This should be implemented in a way that works for Workers.
    auto* window = as_if<HTML::Window>(environment->global_object_impl());
    VERIFY(window);
    return window->page().client().page_did_request_storage_usage(environment->id());
}

}
