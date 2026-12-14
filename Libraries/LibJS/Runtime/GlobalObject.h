/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2020-2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibJS/Export.h>
#include <LibJS/Runtime/Object.h>

namespace JS {

// The ordinary global object of a realm whose host does not create one, and the runtime's own global objects, which
// extend it. A host's global object is a host object of a class with JS_HOST_CLASS_IS_GLOBAL_OBJECT instead.
class JS_API GlobalObject : public Object {
};

}
