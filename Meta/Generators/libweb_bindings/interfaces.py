# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause


from typing import Optional
from typing import TextIO

from Generators.libweb_bindings import interface_declaration
from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.cpp_types import implementation_header_for_interface
from Generators.libweb_bindings.includes import GeneratedIncludes
from Generators.libweb_bindings.rust_cpp_steps import write_cpp_steps_export
from Generators.libweb_bindings.rust_types import without_rust_bindings
from Generators.libweb_bindings.wrappers import interface_needs_wrapper
from Utils.webidl_parser import IDLType
from Utils.webidl_parser import Interface


def write_declaration(
    out: TextIO, includes: GeneratedIncludes, context: GenerationContext, interface: Optional[Interface]
) -> None:
    if interface is None:
        return

    interface_declaration.write_declaration(out, includes, context, interface)


def write_implementation(
    out: TextIO, includes: GeneratedIncludes, context: GenerationContext, interface: Optional[Interface]
) -> None:
    if interface is None:
        return

    if interface.is_callback_interface:
        return

    if interface.is_namespace:
        raise without_rust_bindings(interface, "its members, as a namespace,")

    if interface.async_iterable is not None:
        raise RuntimeError(
            f"Async iterable declarations are only supported on Rust interfaces, not on '{interface.name}'"
        )

    includes.add_binding(interface.implemented_name)
    if interface_needs_wrapper(interface):
        includes.add("AK/StdLibExtras.h")
        includes.add("LibWeb/Bindings/Wrappable.h")
    if interface.parent_name:
        parent_interface = context.interface(IDLType(interface.parent_name))
        includes.add_binding(parent_interface.implemented_name if parent_interface else interface.parent_name)
    includes.add(implementation_header_for_interface(interface))

    write_cpp_steps_export(out, context, includes, interface)
