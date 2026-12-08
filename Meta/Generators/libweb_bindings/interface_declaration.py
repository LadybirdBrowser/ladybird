# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause


from typing import TextIO

from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.cpp_types import fully_qualified_name_for_interface
from Generators.libweb_bindings.includes import GeneratedIncludes
from Generators.libweb_bindings.named_and_indexed_properties import write_legacy_platform_object_function_declarations
from Generators.libweb_bindings.rust_types import without_rust_bindings
from Generators.libweb_bindings.wrappers import LOCATION_WRAPPER_HOOKS
from Generators.libweb_bindings.wrappers import create_wrapper_function_name
from Generators.libweb_bindings.wrappers import interface_needs_wrapper
from Generators.libweb_bindings.wrappers import wrapper_host_class_name
from Utils.webidl_parser import Interface


def interface_is_location_object(interface: Interface) -> bool:
    return interface.name == "Location"


def write_declaration(
    out: TextIO, includes: GeneratedIncludes, context: GenerationContext, interface: Interface
) -> None:
    if interface.is_callback_interface:
        return

    if interface.is_namespace:
        raise without_rust_bindings(interface, "its members, as a namespace,")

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
            out.write(f'extern "C" JSHostObjectHooks const {LOCATION_WRAPPER_HOOKS};\n')
        out.write(
            f"""
GC::Ref<JS::HostObject> {create_wrapper_function_name(interface)}(JS::Realm&, GC::Ref<{impl_type}>);
"""
        )
        if interface_is_location_object(interface):
            out.write('extern "C" void web_html_initialize_location_object(JSObject* location_wrapper);\n')
        out.write("\n")

        write_legacy_platform_object_function_declarations(out, interface)
