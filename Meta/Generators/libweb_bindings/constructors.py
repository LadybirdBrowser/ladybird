# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause


from typing import List
from typing import Optional
from typing import TextIO

from Generators.libweb_bindings.attributes import leading_arguments
from Generators.libweb_bindings.cpp_types import fully_qualified_name_for_interface
from Generators.libweb_bindings.cpp_types import idl_identifier_cpp_name
from Generators.libweb_bindings.glue_headers import bindings_glue_header_for_interface
from Generators.libweb_bindings.includes import GeneratedIncludes
from Utils.utils import title_case_to_snake_case
from Utils.webidl_parser import Constructor
from Utils.webidl_parser import Interface


def bindings_constructor_call(interface: Interface, arguments: str, settings_object: Optional[str]) -> str:
    return f"Web::Bindings::construct_{idl_identifier_cpp_name(interface)}({leading_arguments(settings_object, arguments)})"


def cpp_construction_steps(
    includes: GeneratedIncludes,
    interface: Interface,
    constructor: Constructor,
    arguments: str,
) -> List[str]:
    """The C++ steps of a constructor of an interface implemented in C++, which the Rust bindings run through the export
    of the interface once they have the prototype of the new object and the IDL values of the arguments, in the
    variables named after the parameters, which `arguments` passes. They create the object and return it, and the Rust
    bindings create its wrapper, see rust_cpp_steps.write_cpp_steps_export(). The steps of a constructor that is
    [NeedsSettingsObject] hand its implementation the settings object of the current realm, see
    realms.cpp_steps_settings_object_realm()."""
    includes.add("LibWeb/Bindings/Wrappable.h")
    lines = []
    settings_object = "*settings_object" if "NeedsSettingsObject" in constructor.extended_attributes else None
    implementation_arguments = leading_arguments(settings_object, arguments)

    def candidate(function: str, function_arguments: str) -> str:
        call = f"StaticImplementation::{function}({function_arguments})"
        return f"[&]<typename StaticImplementation>() -> decltype({call}) {{ return {call}; }}"

    constructor_calls = []
    if "ImplementedAs" in constructor.extended_attributes:
        constructor_calls.append(candidate(constructor.extended_attributes["ImplementedAs"], implementation_arguments))
    constructor_calls.append(candidate("construct_impl", implementation_arguments))
    constructor_calls.append(candidate("create_for_constructor", implementation_arguments))
    constructor_calls.append(candidate("create_from_numberish", implementation_arguments))
    constructor_calls.append(
        f"[&]<typename StaticImplementation>() {{ return StaticImplementation::create({implementation_arguments}); }}"
    )
    constructor_call_list = ",\n".join(f"                    {call}" for call in constructor_calls)
    implementation_type = fully_qualified_name_for_interface(interface)
    if "ImplementedInBindings" in constructor.extended_attributes:
        includes.add(bindings_glue_header_for_interface(interface))
        construct_impl_call = bindings_constructor_call(interface, arguments, settings_object)
        lines.append(f"auto impl = TRY(WebIDL::exception_or_of([&] {{ return {construct_impl_call}; }}));")
    else:
        lines.append(
            f"""auto construct_impl = [&]<typename Implementation = {implementation_type}>() {{
                return Web::Bindings::invoke_first_available_static<Implementation>(
{constructor_call_list});
            }};
            auto impl = TRY(WebIDL::exception_or_of([&] {{ return construct_impl(); }}));"""
        )
    lines.extend(
        [
            f'// FIXME: Steps 8...11. of the "internally create a new object implementing the interface {interface.name}" algorithm',
            "//        (https://webidl.spec.whatwg.org/#js-platform-objects) are currently not handled, or are handled within",
            f"//        {fully_qualified_name_for_interface(interface)}::construct_impl().",
            "return static_cast<u64>(reinterpret_cast<FlatPtr>(static_cast<Bindings::Wrappable*>(impl.ptr())));",
        ]
    )
    return lines


# https://html.spec.whatwg.org/#htmlconstructor
# The [[Construct]] steps of the interface object of an interface with an [HTMLConstructor], which the Rust bindings run,
# see Libraries/LibWeb/Bindings/Rust/src/html/html_constructor.rs. They give the steps what they need of the interface.
def write_html_constructor(
    out: TextIO, interface: Interface, constructor: Constructor, includes: GeneratedIncludes
) -> None:
    if constructor.parameters:
        raise RuntimeError(f"Unsupported [HTMLConstructor] with parameters on '{interface.name}'")

    includes.add("AK/Utf16FlyString.h")
    includes.add("LibWeb/DOM/Document.h")
    includes.add("LibWeb/DOM/Element.h")
    includes.add("LibWeb/DOM/ElementFactory.h")
    includes.add("LibWeb/HTML/CustomElements/CustomElementAlgorithms.h")
    includes.add("LibWeb/Namespace.h")

    symbol = f"web_bindings_{title_case_to_snake_case(interface.name)}_html_constructor_interface"
    out.write(
        f"""static DOM::Element* create_element_for_html_constructor(DOM::Document* document, FlatPtr local_name)
{{
    // NB: Every class of elements keeps Cell::initialize(), which does nothing, see
    //     RustElementObjectHooks::is_payload_class() in DOM/ElementObjects.cpp.
    return DOM::allocate_element<{fully_qualified_name_for_interface(interface)}>(*document, DOM::QualifiedName {{ Utf16FlyString::from_raw(local_name), {{}}, Namespace::HTML }}).ptr();
}}

static bool is_valid_local_name_for_html_constructor(FlatPtr local_name)
{{
    static auto const& valid_local_names = *new auto(MUST(DOM::valid_local_names_for_given_html_element_interface("{interface.name}"sv)));
    return valid_local_names.contains_slow(Utf16FlyString::from_raw(local_name));
}}

// NB: The [[Construct]] steps of the interface object, in the Rust bindings, run the [HTMLConstructor] steps with what
//     this gives of the interface, see Bindings/RustBindings.rs.
extern "C" HTMLConstructorInterface const {symbol};
HTMLConstructorInterface const {symbol} {{
    .name = "{interface.name}",
    .name_length = {len(interface.name)},
    .interface_name = to_underlying(InterfaceName::{interface.name}),
    .create_element = create_element_for_html_constructor,
    .is_valid_local_name = is_valid_local_name_for_html_constructor,
}};

"""
    )
