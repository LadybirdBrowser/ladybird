/*
 * Copyright (c) 2022-2023, networkException <networkexception@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibWeb/Export.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/HTML/Scripting/FetchClient.h>
#include <LibWeb/HTML/Scripting/ModuleScript.h>

namespace Web::HTML {

enum class TopLevelModule {
    Yes,
    No
};

using OnFetchScriptComplete = GC::Ref<GC::Function<void(GC::Ptr<Script>)>>;
using ProcessCustomFetchResponse = GC::Ref<GC::Function<Fetch::Infrastructure::FetchAlgorithms::ProcessResponseConsumeBodyFunction::FunctionType>>;
using PerformTheFetchHookFunction = GC::Function<void(NonnullRefPtr<Fetch::Infrastructure::Request>, TopLevelModule, ProcessCustomFetchResponse)>;
using PerformTheFetchHook = GC::Ptr<PerformTheFetchHookFunction>;

template<typename... Values, typename Callable>
OnFetchScriptComplete create_on_fetch_script_complete(GC::Heap& heap, GC::CaptureList<Values...>&& captures, Callable&& callable)
{
    return GC::create_function<void(GC::Ptr<Script>)>(heap, move(captures), forward<Callable>(callable));
}

template<typename Callable>
OnFetchScriptComplete create_on_fetch_script_complete(GC::Heap& heap, Callable&& callable)
{
    return GC::create_function<void(GC::Ptr<Script>)>(heap, GC::CaptureList<> {}, forward<Callable>(callable));
}

// NB: The Rust bindings fetch scripts, and keep the module maps, in Libraries/LibWeb/Bindings/Rust/src/html/fetching.rs
//     and Libraries/LibWeb/Bindings/Rust/src/html/module_map.rs.
WEB_API void fetch_classic_worker_script(URL::URL const&, FetchClient const& fetch_client, Fetch::Infrastructure::Request::Destination, EnvironmentSettingsObject& settings_object, PerformTheFetchHook, OnFetchScriptComplete);
WEB_API void fetch_module_worker_script_graph(URL::URL const&, FetchClient const& fetch_client, Fetch::Infrastructure::Request::Destination, EnvironmentSettingsObject& settings_object, PerformTheFetchHook, OnFetchScriptComplete, Fetch::Infrastructure::Request::CredentialsMode = Fetch::Infrastructure::Request::CredentialsMode::SameOrigin);

}
