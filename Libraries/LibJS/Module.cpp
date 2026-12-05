/*
 * Copyright (c) 2022, David Tuin <davidot@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/CyclicModule.h>
#include <LibJS/Module.h>
#include <LibJS/Runtime/VM.h>
#include <LibJS/ScriptAndModuleABIConversions.h>

namespace JS {

using namespace EmbeddingABI;

static_assert(static_cast<int>(ResolvedBinding::BindingName) == JS_RESOLVED_BINDING_BINDING_NAME);
static_assert(static_cast<int>(ResolvedBinding::Namespace) == JS_RESOLVED_BINDING_NAMESPACE);
static_assert(static_cast<int>(ResolvedBinding::Ambiguous) == JS_RESOLVED_BINDING_AMBIGUOUS);
static_assert(static_cast<int>(ResolvedBinding::Null) == JS_RESOLVED_BINDING_NULL);

Realm& Module::realm()
{
    return cell_ref_from_abi<Realm>(js_module_realm(module_to_abi(*this)));
}

Realm const& Module::realm() const
{
    return cell_ref_from_abi<Realm>(js_module_realm(module_to_abi(*this)));
}

GC::Ptr<ModuleEnvironment> Module::environment()
{
    return reinterpret_cast<ModuleEnvironment*>(js_module_environment(module_to_abi(*this)));
}

GC::Ptr<GC::Cell> Module::host_defined() const
{
    return static_cast<GC::Cell*>(js_module_host_defined(module_to_abi(*this)));
}

ThrowCompletionOr<void> Module::link(VM& vm)
{
    return completion_from_abi<void>(js_module_link(vm_to_abi(vm), module_to_abi(*this)));
}

ThrowCompletionOr<GC::Ref<PromiseCapability>> Module::evaluate(VM& vm)
{
    return completion_from_abi<GC::Ref<PromiseCapability>>(js_module_evaluate(vm_to_abi(vm), module_to_abi(*this)));
}

PromiseCapability& Module::load_requested_modules(GC::Ptr<GC::Cell> host_defined)
{
    auto* capability = js_module_load_requested_modules(vm_to_abi(vm()), module_to_abi(*this), host_defined.ptr());
    VERIFY(capability);
    return *reinterpret_cast<PromiseCapability*>(capability);
}

}
