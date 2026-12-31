/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashTable.h>
#include <AK/NeverDestroyed.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/FileSystem/Locks.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/Page.h>
#include <LibWebCommon/FileSystem/FileSystemRequest.h>

namespace Web::FileSystem {

// NB: These are only compared with the environments of documents that are unloaded. An environment that is gone
//     without that leaves its address here, and at worst one that comes to be there asks for nothing to be released.
static HashTable<HTML::EnvironmentSettingsObject const*>& environments_that_took_locks()
{
    static NeverDestroyed<HashTable<HTML::EnvironmentSettingsObject const*>> environments;
    return *environments;
}

void did_take_lock(HTML::EnvironmentSettingsObject const& environment)
{
    // NB: A worker runs on a thread of its own, and its environment is never that of a document that is unloaded.
    if (!is<HTML::Window>(environment.global_object_impl()))
        return;
    environments_that_took_locks().set(&environment);
}

// Releases the locks that the environment of the document holds. A FileSystemSyncAccessHandle or a
// FileSystemWritableFileStream that was not closed would hold its lock until it is collected otherwise.
// NB: Bindings/Rust/src/html/document_lifecycle.rs calls this.
extern "C" void web_file_system_run_unloading_cleanup_steps(DOM::Document&);
void web_file_system_run_unloading_cleanup_steps(DOM::Document& document)
{
    // NB: A window that another document takes over keeps its environment, and so its locks.
    auto window = document.window();
    if (!window || &window->associated_document() != &document || document.window_is_taken_over_after_unload())
        return;
    auto& environment = HTML::relevant_settings_object(*window);
    if (!environments_that_took_locks().remove(&environment))
        return;

    Request request;
    request.operation = Operation::ReleaseEnvironment;
    (void)document.page().client().page_did_request_file_system_operation(environment, request);
}

}
