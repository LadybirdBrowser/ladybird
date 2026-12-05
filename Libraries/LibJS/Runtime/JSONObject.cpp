/*
 * Copyright (c) 2020, Matthew Olsson <mattco@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/EmbeddingABIConversions.h>
#include <LibJS/Runtime/JSONObject.h>

namespace JS {

using namespace EmbeddingABI;

// 25.5.1.1 ParseJSON ( text ), https://tc39.es/ecma262/#sec-ParseJSON
ThrowCompletionOr<Value> JSONObject::parse_json(VM& vm, Utf16View text, JSONParseRecord* root_record)
{
    VERIFY(!root_record);
    return completion_from_abi<Value>(js_json_parse(vm_to_abi(vm), utf16_view_to_abi(text)));
}

}
