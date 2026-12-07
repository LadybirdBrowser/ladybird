/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/Bindings/InterfaceObject.h>

namespace Web::Bindings {

constexpr JSHostClass interface_prototype_object_parent_host_class = JS::make_host_class(JS_HOST_CLASS_OBJECT, "InterfacePrototypeObject"sv, nullptr, nullptr, nullptr, 0);
constexpr JSHostClass interface_constructor_parent_host_class = JS::make_host_class(JS_HOST_CLASS_FUNCTION, "InterfaceConstructor"sv, nullptr, &web_bindings_interface_object_hooks, nullptr, JS_HOST_CLASS_HAS_CONSTRUCTOR);

}
