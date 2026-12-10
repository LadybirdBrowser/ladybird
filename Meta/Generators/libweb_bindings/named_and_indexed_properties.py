# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause


from typing import Optional
from typing import TextIO

from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.cpp_types import fully_qualified_name_for_interface
from Generators.libweb_bindings.cpp_types import idl_implementation_cpp_name
from Generators.libweb_bindings.cpp_types import implementation_header_for_interface
from Generators.libweb_bindings.includes import GeneratedIncludes
from Generators.libweb_bindings.rust_types import is_implemented_in_rust
from Generators.libweb_bindings.wrappers import interface_and_inherited_interfaces
from Generators.libweb_bindings.wrappers import wrapper_name
from Utils.webidl_parser import Interface
from Utils.webidl_parser import SpecialOperation

SPECIAL_NAMED_PROPERTY_VALUE_INTERFACES = (
    "HTMLAllCollection",
    "HTMLFormControlsCollection",
    "HTMLFormElement",
)


def interface_supports_named_properties(interface: Interface) -> bool:
    return interface.named_property_getter is not None and "Global" in interface.extended_attributes


INDEXED_PROPERTY_SETTER_FUNCTIONS = (
    "wrappable_set_value_of_new_indexed_property",
    "wrappable_set_value_of_existing_indexed_property",
)

# The functions of LegacyPlatformObjectInfo (Bindings/Rust/src/bindings/platform_object.rs) that the special operations of the
# interfaces implemented in C++ fill in, in declaration order. They take the wrapped implementation object and leave
# the conversions between IDL values and JS values to the Rust bindings, see
# Libraries/LibWeb/Bindings/Rust/src/bindings/platform_object.rs.
LEGACY_PLATFORM_OBJECT_INFO_FUNCTIONS = ("wrappable_item", "wrappable_named_item") + INDEXED_PROPERTY_SETTER_FUNCTIONS


def legacy_platform_object_function_name(interface: Interface, function: str) -> str:
    return f"web_bindings_{wrapper_name(interface)}_{function}"


def legacy_platform_object_function_signature(interface: Interface, function: str) -> str:
    """The signature of the C function of the LegacyPlatformObjectInfo of the wrappers, which the internal methods of
    legacy platform objects in the Rust bindings call, see rust_interface_objects.write_rust_wrapper_classes()."""
    name = legacy_platform_object_function_name(interface, function)
    if function == "wrappable_item":
        return f"Wrappable* {name}(Wrappable* wrappable, u32 index)"
    if function == "wrappable_named_item":
        return f"Wrappable* {name}(Wrappable* wrappable, FlatPtr raw_name)"
    if function in INDEXED_PROPERTY_SETTER_FUNCTIONS:
        return f"bool {name}(Wrappable* wrappable, u32 index, Wrappable* value, DOM::RustFFI::HookException* exception)"
    raise RuntimeError(f"Unknown legacy platform object function '{function}'")


def interface_declares_named_item_value(interface: Interface) -> bool:
    # NB: The Rust bindings find the named properties of a document themselves.
    if interface.name == "Document":
        return False
    return (
        named_property_getter_call(interface) is not None or interface.name in SPECIAL_NAMED_PROPERTY_VALUE_INTERFACES
    )


def legacy_platform_object_functions_declared_by(interface: Interface) -> list[str]:
    functions = []
    if indexed_property_getter_call(interface) is not None:
        functions.append("wrappable_item")
    if interface_declares_named_item_value(interface):
        functions.append("wrappable_named_item")
    if interface.indexed_property_setter is not None:
        if interface.indexed_property_setter.name:
            raise RuntimeError(f"Unsupported indexed property setter with an identifier on '{interface.name}'")
        functions += INDEXED_PROPERTY_SETTER_FUNCTIONS
    if interface.named_property_setter is not None:
        raise RuntimeError(f"Unsupported named property setter on '{interface.name}', which is implemented in C++")
    if interface.named_property_deleter is not None:
        raise RuntimeError(f"Unsupported named property deleter on '{interface.name}', which is implemented in C++")
    return functions


# The functions of a wrapper's LegacyPlatformObjectInfo, mapped to the function of the nearest interface in its
# inheritance chain that declares them.
def legacy_platform_object_info_functions(context: GenerationContext, interface: Interface) -> dict[str, str]:
    functions: dict[str, str] = {}
    for interface_in_chain in interface_and_inherited_interfaces(context, interface):
        for function in legacy_platform_object_functions_declared_by(interface_in_chain):
            functions.setdefault(function, legacy_platform_object_function_name(interface_in_chain, function))
    return {
        function: functions[function] for function in LEGACY_PLATFORM_OBJECT_INFO_FUNCTIONS if function in functions
    }


def indexed_property_index_argument(operation: SpecialOperation) -> str:
    if len(operation.parameters) != 1:
        raise RuntimeError("Unsupported indexed property getter arity")
    return "index"


def indexed_property_getter_call(interface: Interface) -> Optional[str]:
    operation = interface.indexed_property_getter
    if operation is None:
        return None

    index_argument = indexed_property_index_argument(operation)
    # NB: HTMLFormElement is a shell, whose indexed properties a free function in HTMLFormElementInlines.h finds.
    if interface.name == "HTMLFormElement":
        return f"HTML::form_item(impl, {index_argument})"
    # NB: libweb_rust finds the indexed properties of a select element, which a free function in
    #     HTMLSelectElementInlines.h asks it for.
    if interface.name == "HTMLSelectElement":
        return f"HTML::select_item(impl, {index_argument})"
    method_name = idl_implementation_cpp_name(operation) or "item"
    return f"impl.{method_name}({index_argument})"


def named_property_getter_call(interface: Interface) -> Optional[str]:
    operation = interface.named_property_getter
    if operation is None:
        return None

    if interface.name in (
        "Document",
        "HTMLAllCollection",
        "HTMLFormControlsCollection",
        "HTMLFormElement",
        "Window",
    ):
        return None

    method_name = idl_implementation_cpp_name(operation)
    if not method_name:
        return None

    return f"impl.{method_name}(name)"


def include_object_property_value_type(
    includes: GeneratedIncludes, interface: Interface, operation: SpecialOperation, context: GenerationContext
) -> None:
    """The special operations of the interfaces implemented in C++ hand up objects of interfaces implemented in C++,
    which the Rust bindings wrap."""
    return_type = operation.return_type.without_nullable()
    implemented_interface = context.interfaces.get(return_type.name)
    if implemented_interface is None or is_implemented_in_rust(implemented_interface):
        raise RuntimeError(f"Unsupported value type '{return_type.name}' of a special operation of '{interface.name}'")
    includes.add(implementation_header_for_interface(implemented_interface))


def write_legacy_platform_object_hook_implementations(
    out: TextIO,
    context: GenerationContext,
    includes: GeneratedIncludes,
    interface: Interface,
) -> None:
    operation = interface.indexed_property_getter
    call = indexed_property_getter_call(interface)
    if operation is not None and call is not None:
        include_object_property_value_type(includes, interface, operation, context)
        includes.add("LibWeb/Bindings/PlatformObject.h")
        signature = legacy_platform_object_function_signature(interface, "wrappable_item")
        out.write(
            f"""extern "C" {signature};
{signature}
{{
    auto const& impl = static_cast<{fully_qualified_name_for_interface(interface)} const&>(*wrappable);
    return legacy_platform_object_property_value({call});
}}

"""
        )

    write_indexed_property_setter_implementations(out, includes, interface)


def indexed_property_setter_call(interface: Interface, operation: SpecialOperation, function: str) -> str:
    value_name = "idl_value"
    # NB: libweb_rust sets the indexed properties of an options collection and of its select element, which a free
    #     function in HTMLOptionsCollection.h has it do.
    if interface.name == "HTMLOptionsCollection":
        return f"HTML::set_value_of_indexed_property_of_options(impl.select(), index, {value_name})"
    if interface.name == "HTMLSelectElement":
        return f"HTML::set_value_of_indexed_property_of_options(impl, index, {value_name})"
    return f"impl.{function.removeprefix('wrappable_')}(index, {value_name})"


def write_indexed_property_setter_implementations(
    out: TextIO,
    includes: GeneratedIncludes,
    interface: Interface,
) -> None:
    operation = interface.indexed_property_setter
    if operation is None:
        return
    if len(operation.parameters) != 2:
        raise RuntimeError(f"Unsupported indexed property setter arity on '{interface.name}'")
    # NB: The Rust bindings convert the value to the nullable Element that the setters take, see
    #     indexed_property_setter_value() in Libraries/LibWeb/Bindings/Rust/src/bindings/platform_object.rs.
    value_type = operation.parameters[1].type
    if value_type.name != "HTMLOptionElement" or not value_type.nullable:
        raise RuntimeError(f"Unsupported indexed property setter value type on '{interface.name}'")

    includes.add("LibWeb/DOM/Element.h")
    includes.add("LibWeb/DOM/Node.h")
    includes.add("LibWeb/HTML/HTMLOptionsCollection.h")
    for function in INDEXED_PROPERTY_SETTER_FUNCTIONS:
        call = indexed_property_setter_call(interface, operation, function)
        signature = legacy_platform_object_function_signature(interface, function)
        out.write(
            f"""extern "C" {signature};
{signature}
{{
    auto& impl = static_cast<{fully_qualified_name_for_interface(interface)}&>(*wrappable);
    Optional<GC::Ref<DOM::Element>> idl_value;
    if (value)
        idl_value = as<DOM::Element>(*value);
    auto result = [&]() -> WebIDL::ExceptionOr<void> {{
        TRY({call});
        return {{}};
    }}();
    return DOM::completed_normally(*exception, result);
}}

"""
        )


def write_named_item_value_implementation(
    out: TextIO,
    context: GenerationContext,
    includes: GeneratedIncludes,
    interface: Interface,
) -> None:
    if not interface_declares_named_item_value(interface):
        return

    includes.add("LibWeb/Bindings/PlatformObject.h")
    signature = legacy_platform_object_function_signature(interface, "wrappable_named_item")
    implementation = fully_qualified_name_for_interface(interface)

    if interface.name in SPECIAL_NAMED_PROPERTY_VALUE_INTERFACES:
        includes.add("AK/Variant.h")
        includes.add("LibWeb/DOM/Element.h")
        includes.add("LibWeb/DOM/HTMLCollection.h")
        includes.add("LibWeb/DOM/Node.h")
        includes.add("LibWeb/HTML/RadioNodeList.h")
        value_source_by_interface = {
            "HTMLAllCollection": "impl.named_item(name)",
            "HTMLFormControlsCollection": "impl.named_item_or_radio_node_list(name)",
            "HTMLFormElement": "HTML::form_named_item_or_radio_node_list(impl, name)",
        }
        value = f"""{value_source_by_interface[interface.name]}.visit(
        [](Empty) -> Wrappable* {{ return nullptr; }},
        [](auto const& value) -> Wrappable* {{ return legacy_platform_object_property_value(value); }})"""
    else:
        operation = interface.named_property_getter
        assert operation is not None
        include_object_property_value_type(includes, interface, operation, context)
        value = f"legacy_platform_object_property_value({named_property_getter_call(interface)})"

    out.write(
        f"""extern "C" {signature};
{signature}
{{
    auto const& impl = static_cast<{implementation} const&>(*wrappable);
    LentUtf16FlyString lent_name {{ raw_name }};
    auto const& name = *lent_name;
    return {value};
}}

"""
    )
