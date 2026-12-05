/*
 * Copyright (c) 2022, David Tuin <davidot@serenityos.org>
 * Copyright (c) 2023, networkException <networkexception@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/CyclicModule.h>
#include <LibJS/ScriptAndModuleABIConversions.h>

namespace JS {

using namespace EmbeddingABI;

GC::Ref<Module> CyclicModule::get_imported_module(ModuleRequest const& request)
{
    ModuleRequestForABI abi_request { request };
    return module_from_abi(js_module_get_imported_module(module_to_abi(*this), abi_request.ptr()));
}

}
