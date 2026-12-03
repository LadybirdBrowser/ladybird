/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/HTML/WorkerNavigator.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/worker_navigator.rs.
void* web_rust_worker_navigator_create(JSVM*, WorkerGlobalScope*);
}

GC::Ref<WorkerNavigator> WorkerNavigator::create(WorkerGlobalScope& global_scope)
{
    return *static_cast<WorkerNavigator*>(web_rust_worker_navigator_create(JS::HostABI::vm_to_abi(JS::VM::the()), &global_scope));
}

}
