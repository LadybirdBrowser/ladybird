# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause


from typing import TextIO

from Generators.libweb_bindings.callback_interfaces import write_callback_interface_declaration
from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.cpp_types import fully_qualified_name_for_interface
from Generators.libweb_bindings.global_mixins import global_mixin_header_is_provided_by_bindings
from Generators.libweb_bindings.global_mixins import write_global_mixin_declaration
from Generators.libweb_bindings.includes import GeneratedIncludes
from Generators.libweb_bindings.named_and_indexed_properties import interface_supports_named_properties
from Generators.libweb_bindings.named_and_indexed_properties import write_legacy_platform_object_function_declarations
from Generators.libweb_bindings.named_and_indexed_properties import write_named_properties_object_declaration
from Generators.libweb_bindings.rust_types import without_rust_bindings
from Generators.libweb_bindings.security_checks import write_cross_origin_function_declarations
from Generators.libweb_bindings.wrappers import LOCATION_WRAPPER_HOOKS
from Generators.libweb_bindings.wrappers import create_wrapper_function_name
from Generators.libweb_bindings.wrappers import cross_origin_property_function_declarations
from Generators.libweb_bindings.wrappers import interface_has_cross_origin_properties
from Generators.libweb_bindings.wrappers import interface_needs_wrapper
from Generators.libweb_bindings.wrappers import wrapper_host_class_name
from Utils.webidl_parser import Interface


def interface_is_location_object(interface: Interface) -> bool:
    return interface.name == "Location"


def write_declaration(
    out: TextIO, includes: GeneratedIncludes, context: GenerationContext, interface: Interface
) -> None:
    if interface.is_callback_interface:
        write_callback_interface_declaration(out, includes, context, interface)
        return

    if interface.is_namespace:
        raise without_rust_bindings(interface, "its members, as a namespace,")

    includes.add("LibJS/Runtime/NativeFunction.h")
    includes.add("LibJS/Runtime/Object.h")
    includes.add("LibWeb/Bindings/InterfaceObject.h")

    if interface_needs_wrapper(interface):
        includes.add("LibJS/HostObjectABI.h")
        includes.add("LibJS/Runtime/HostObject.h")
        includes.add("LibWeb/Bindings/PlatformObject.h")
        impl_type = fully_qualified_name_for_interface(interface)
        if interface.parent_name:
            parent_interface = context.interfaces.get(interface.parent_name)
            if parent_interface is not None:
                includes.add_binding(parent_interface.implemented_name)
        out.write(f"extern WEB_API JSHostClass const {wrapper_host_class_name(interface)};\n")
        if interface_is_location_object(interface):
            out.write(f"extern JSHostObjectHooks const {LOCATION_WRAPPER_HOOKS};\n")
        out.write(
            f"""
GC::Ref<JS::HostObject> {create_wrapper_function_name(interface)}(JS::Realm&, GC::Ref<{impl_type}>);
"""
        )
        if interface_has_cross_origin_properties(interface):
            out.write("\n")
            write_cross_origin_function_declarations(out, interface.name)
            for declaration in cross_origin_property_function_declarations(interface):
                out.write(f"{declaration};\n")
        if interface_is_location_object(interface):
            out.write("void initialize_location_object(JS::Realm&, JS::HostObject& location_wrapper);\n")
        out.write("\n")

        write_legacy_platform_object_function_declarations(out, interface)

    out.write(
        f"""struct {interface.constructor_class} {{
public:
    static void initialize(JS::Realm&, JS::NativeFunction&);
    static JS::ThrowCompletionOr<GC::Ref<JS::Object>> construct(JS::HostFunction&, JS::FunctionObject&);
"""
    )
    out.write(
        """\
};

"""
    )
    out.write(
        f"""struct {interface.prototype_class} {{
public:
    static void initialize(JS::Realm&, JS::Object&);
"""
    )
    # NB: The unforgeable attributes of a [Global] interface live on the global object, which its global mixin defines.
    if "Global" not in interface.extended_attributes:
        out.write("    static void define_unforgeable_attributes(JS::Realm&, JS::Object&);\n")
    out.write(
        """};

"""
    )
    if "Global" in interface.extended_attributes and global_mixin_header_is_provided_by_bindings(interface):
        includes.add_binding(f"{interface.name}GlobalMixin")
    elif "Global" in interface.extended_attributes:
        write_global_mixin_declaration(out, context, interface)
    if interface_supports_named_properties(interface):
        write_named_properties_object_declaration(out, includes, interface)
