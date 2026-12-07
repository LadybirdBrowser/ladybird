/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/Runtime/FunctionObject.h>
#include <LibJS/Runtime/VM.h>
#include <LibJS/ScriptAndModuleABIConversions.h>
#include <LibJS/ScriptCompilation.h>

namespace JS {

using namespace EmbeddingABI;

static_assert(to_underlying(FunctionKind::Normal) == JS_FUNCTION_KIND_NORMAL);
static_assert(to_underlying(FunctionKind::Generator) == JS_FUNCTION_KIND_GENERATOR);
static_assert(to_underlying(FunctionKind::Async) == JS_FUNCTION_KIND_ASYNC);
static_assert(to_underlying(FunctionKind::AsyncGenerator) == JS_FUNCTION_KIND_ASYNC_GENERATOR);
static_assert(sizeof(ScriptOrModule) == sizeof(JSScriptOrModule));

CompiledDynamicFunction::CompiledDynamicFunction(GC::Ref<FunctionData> function_data)
    : m_function_data(function_data)
{
}

Result<CompiledDynamicFunction, Utf16String> CompiledDynamicFunction::compile(VM& vm, Utf16View source_text, Utf16View parameters_string, Utf16View body_parse_string, FunctionKind kind)
{
    JSOwnedUtf16String error_message {};
    auto* function_data = js_function_compile_dynamic(vm_to_abi(vm), utf16_view_to_abi(source_text), utf16_view_to_abi(parameters_string), utf16_view_to_abi(body_parse_string), to_underlying(kind), &error_message);
    if (!function_data)
        return owned_utf16_string_from_abi(error_message);
    return CompiledDynamicFunction { *reinterpret_cast<FunctionData*>(function_data) };
}

GC::Ref<FunctionObject> CompiledDynamicFunction::instantiate(Realm& realm, Environment& scope, GC::Ptr<PrivateEnvironment> private_environment, ScriptOrModule script_or_module) const
{
    auto* function = js_function_instantiate_dynamic(
        vm_to_abi(realm.vm()),
        realm_to_abi(realm),
        reinterpret_cast<JSSharedFunctionData*>(m_function_data.ptr()),
        reinterpret_cast<JSEnvironment*>(&scope),
        reinterpret_cast<JSPrivateEnvironment*>(private_environment.ptr()),
        bit_cast<JSScriptOrModule>(script_or_module));
    return static_cast<FunctionObject&>(object_from_abi(function));
}

bool functions_share_code(VM& vm, FunctionObject const& a, FunctionObject const& b)
{
    return js_function_shares_code(vm_to_abi(vm), object_to_abi(a), object_to_abi(b));
}

void clear_jit_hints()
{
    js_jit_hints_clear();
}

}
