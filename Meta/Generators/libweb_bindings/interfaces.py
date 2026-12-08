# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause


from typing import Optional
from typing import TextIO

from Generators.libweb_bindings import constructors
from Generators.libweb_bindings import interface_declaration
from Generators.libweb_bindings import named_and_indexed_properties
from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.cpp_types import fully_qualified_name_for_interface
from Generators.libweb_bindings.cpp_types import idl_identifier_cpp_name
from Generators.libweb_bindings.cpp_types import idl_implementation_cpp_name
from Generators.libweb_bindings.cpp_types import implementation_header_for_interface
from Generators.libweb_bindings.includes import GeneratedIncludes
from Generators.libweb_bindings.rust_cpp_steps import write_cpp_steps_export
from Generators.libweb_bindings.rust_interface_objects import direct_getter_offset_symbol
from Generators.libweb_bindings.rust_types import cpp_constructors
from Generators.libweb_bindings.rust_types import cpp_defines_rust_attribute
from Generators.libweb_bindings.rust_types import cpp_getter_attributes
from Generators.libweb_bindings.rust_types import cpp_getter_export
from Generators.libweb_bindings.rust_types import rust_implemented_members
from Generators.libweb_bindings.rust_types import without_rust_bindings
from Generators.libweb_bindings.wrappers import interface_needs_wrapper
from Utils.webidl_parser import IDLType
from Utils.webidl_parser import Interface

GENERATED_GLOBAL_SCOPE_EXPOSURE_PREFIXES = (
    "AudioWorkletGlobalScope",
    "DedicatedWorkerGlobalScope",
    "ServiceWorkerGlobalScope",
    "SharedWorkerGlobalScope",
)


def write_cpp_getter_export(
    out: TextIO, context: GenerationContext, includes: GeneratedIncludes, interface: Interface
) -> None:
    """The export through which the Rust bindings of the [CppGetter] attributes of a node interface get the objects that
    their C++ getters return, by the number of the attribute among them."""
    attributes = cpp_getter_attributes(interface)
    if not attributes:
        return
    includes.add("LibWeb/Bindings/RustInterface.h")
    for attribute in attributes:
        includes.add(implementation_header_for_interface(context.interfaces[attribute.type.name]))
    export = cpp_getter_export(interface)
    cases = "".join(
        f"    case {number}:\n        return cell_of(implementation.{idl_implementation_cpp_name(attribute)}());\n"
        for number, attribute in enumerate(attributes)
    )
    out.write(
        f"""// NB: The Rust bindings of the [CppGetter] attributes of {interface.name} get their objects here, as the start of
//     their cells.
extern "C" void* {export}(DOM::Node*, u8 attribute);
void* {export}(DOM::Node* node, u8 attribute)
{{
    auto cell_of = [](auto const& object) -> void* {{
        auto const* pointer = object.ptr();
        if constexpr (IsBaseOf<GC::Cell, RemoveCVReference<decltype(*pointer)>>)
            return const_cast<GC::Cell*>(static_cast<GC::Cell const*>(pointer));
        else
            return const_cast<Bindings::RustInterfaceCell*>(static_cast<Bindings::RustInterfaceCell const*>(pointer));
    }};
    auto& implementation = static_cast<{fully_qualified_name_for_interface(interface)}&>(*node);
    switch (attribute) {{
{cases}    }}
    VERIFY_NOT_REACHED();
}}

"""
    )


def write_wrapper_implementation(
    out: TextIO, context: GenerationContext, includes: GeneratedIncludes, interface: Interface
) -> None:
    if not interface_needs_wrapper(interface):
        return

    named_and_indexed_properties.write_legacy_platform_object_hook_implementations(out, context, includes, interface)
    named_and_indexed_properties.write_named_item_value_implementation(out, context, includes, interface)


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

    write_wrapper_implementation(out, context, includes, interface)

    if interface.name in GENERATED_GLOBAL_SCOPE_EXPOSURE_PREFIXES:
        implementation_namespace = fully_qualified_name_for_interface(interface).rsplit("::", 1)[0]
        out.write(
            f"""}} // namespace Web::Bindings

namespace Web::{implementation_namespace} {{

// NB: The Rust bindings set up the interfaces exposed to the global scope and the members of the {interface.name}
//     interface on the global object of the realm, a wrapper of the global scope, see
//     web_bindings_initialize_web_interfaces() in Libraries/LibWeb/Bindings/Rust/src/bindings/wrapper.rs.
void {interface.name}::initialize_web_interfaces_impl()
{{
    Bindings::web_bindings_initialize_web_interfaces(this, to_underlying(Bindings::InterfaceName::{interface.name}));

    Base::initialize_web_interfaces_impl();
}}

}} // namespace Web::{implementation_namespace}

namespace Web::Bindings {{

"""
        )

    if interface.constructors and not cpp_constructors(interface):
        constructors.write_html_constructor(out, interface, interface.constructors[0], includes)

    for attribute in interface.regular_attributes:
        if "DirectGetter" in attribute.extended_attributes and cpp_defines_rust_attribute(attribute):
            field = attribute.extended_attributes.get("DirectGetter") or idl_identifier_cpp_name(attribute)
            symbol = direct_getter_offset_symbol(interface, attribute)
            out.write(
                f"""// NB: The [DirectGetter] attribute {interface.name}.{attribute.name} reads the field at this offset, see
//     Bindings/RustBindings.rs.
extern "C" size_t const {symbol};
size_t const {symbol} = {fully_qualified_name_for_interface(interface)}::{field}_offset();

"""
            )

    if rust_implemented_members(interface) is not None:
        write_cpp_getter_export(out, context, includes, interface)
    write_cpp_steps_export(out, context, includes, interface)

    named_and_indexed_properties.write_named_properties_object_implementation(out, includes, interface)
