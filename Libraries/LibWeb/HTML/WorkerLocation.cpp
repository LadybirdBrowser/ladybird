/*
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/HTML/WorkerLocation.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/worker_location.rs.
void* web_rust_worker_location_create(JSVM*, WorkerGlobalScope*);
}

GC::Ref<WorkerLocation> WorkerLocation::create(WorkerGlobalScope& global_scope)
{
    return *static_cast<WorkerLocation*>(web_rust_worker_location_create(JS::HostABI::vm_to_abi(JS::VM::the()), &global_scope));
}

}
