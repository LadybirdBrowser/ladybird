# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause


from typing import List
from typing import Optional
from typing import TextIO

from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.cpp_types import fully_qualified_name_for_interface
from Generators.libweb_bindings.cpp_types import idl_identifier_cpp_name
from Generators.libweb_bindings.glue_headers import bindings_glue_header_for_interface
from Generators.libweb_bindings.includes import GeneratedIncludes
from Utils.utils import title_case_to_snake_case
from Utils.webidl_parser import Constructor
from Utils.webidl_parser import Interface


def bindings_constructor_call(interface: Interface, arguments: str, needs_realm: bool) -> str:
    arguments_with_leading_comma = f", {arguments}" if arguments else ""
    if needs_realm:
        # NB: The steps receive the settings object of the realm of the constructor, that of its principal realm.
        return f"Web::Bindings::construct_{idl_identifier_cpp_name(interface)}(*HTML::web_bindings_settings_object_of_realm(&realm){arguments_with_leading_comma})"
    return f"Web::Bindings::construct_{idl_identifier_cpp_name(interface)}({arguments})"


def cpp_construction_steps(
    context: GenerationContext,
    includes: GeneratedIncludes,
    interface: Interface,
    constructor: Constructor,
    arguments: str,
) -> List[str]:
    """The C++ steps of a constructor of an interface implemented in C++, which the Rust bindings run through the export
    of the interface once they have the prototype of the new object and the IDL values of the arguments, in the
    variables named after the parameters, which `arguments` passes. They create the object and return it, and the Rust
    bindings create its wrapper, see rust_cpp_steps.write_cpp_steps_export()."""
    includes.add("AK/Concepts.h")
    includes.add("LibWeb/Bindings/Wrappable.h")
    lines = []
    arguments_with_leading_comma = f", {arguments}" if arguments else ""
    arguments_with_vm = f"vm{arguments_with_leading_comma}"
    event_constructor_timestamp_argument = ""
    is_event_interface = any(parent.name == "Event" for parent in context.inheritance_stack(interface))
    if is_event_interface:
        includes.add("LibWeb/HTML/Scripting/Environments.h")
        includes.add("LibWeb/HighResolutionTime/TimeOrigin.h")
        time_stamp_argument = (
            "HighResolutionTime::current_high_resolution_time(*HTML::web_bindings_settings_object_of_realm(&realm))"
        )
        event_constructor_timestamp_argument = (
            f"{arguments}, {time_stamp_argument}" if arguments else time_stamp_argument
        )
    constructor_calls = []
    event_create_for_constructor_call: Optional[str] = None
    event_create_call: Optional[str] = None
    if event_constructor_timestamp_argument:
        event_create_for_constructor_call = f"""[&]<typename StaticImplementation>() requires (
                requires {{ {{ StaticImplementation::create_for_constructor({event_constructor_timestamp_argument}) }} -> SameAs<GC::Ref<StaticImplementation>>; }}
                || requires {{ {{ StaticImplementation::create_for_constructor({event_constructor_timestamp_argument}) }} -> SameAs<WebIDL::ExceptionOr<GC::Ref<StaticImplementation>>>; }})
            {{ return StaticImplementation::create_for_constructor({event_constructor_timestamp_argument}); }}"""
        event_create_call = f"""[&]<typename StaticImplementation>() requires (
                requires {{ {{ StaticImplementation::create({event_constructor_timestamp_argument}) }} -> SameAs<GC::Ref<StaticImplementation>>; }}
                || requires {{ {{ StaticImplementation::create({event_constructor_timestamp_argument}) }} -> SameAs<WebIDL::ExceptionOr<GC::Ref<StaticImplementation>>>; }})
            {{ return StaticImplementation::create({event_constructor_timestamp_argument}); }}"""
    if "ImplementedAs" in constructor.extended_attributes:
        constructor_method_name = constructor.extended_attributes["ImplementedAs"]
        constructor_calls.extend(
            [
                f"[&]<typename StaticImplementation>() -> decltype(StaticImplementation::{constructor_method_name}(realm{arguments_with_leading_comma})) {{ return StaticImplementation::{constructor_method_name}(realm{arguments_with_leading_comma}); }}",
                f"[&]<typename StaticImplementation>() -> decltype(StaticImplementation::{constructor_method_name}({arguments_with_vm})) {{ return StaticImplementation::{constructor_method_name}({arguments_with_vm}); }}",
                f"[&]<typename StaticImplementation>() -> decltype(StaticImplementation::{constructor_method_name}({arguments})) {{ return StaticImplementation::{constructor_method_name}({arguments}); }}",
            ]
        )
    constructor_calls.extend(
        [
            f"[&]<typename StaticImplementation>() -> decltype(StaticImplementation::construct_impl(realm{arguments_with_leading_comma})) {{ return StaticImplementation::construct_impl(realm{arguments_with_leading_comma}); }}",
            f"[&]<typename StaticImplementation>() -> decltype(StaticImplementation::construct_impl({arguments_with_vm})) {{ return StaticImplementation::construct_impl({arguments_with_vm}); }}",
            f"[&]<typename StaticImplementation>() -> decltype(StaticImplementation::construct_impl({arguments})) {{ return StaticImplementation::construct_impl({arguments}); }}",
            f"[&]<typename StaticImplementation>() -> decltype(StaticImplementation::create_for_constructor(*HTML::web_bindings_settings_object_of_realm(&realm){arguments_with_leading_comma})) {{ return StaticImplementation::create_for_constructor(*HTML::web_bindings_settings_object_of_realm(&realm){arguments_with_leading_comma}); }}",
            f"[&]<typename StaticImplementation>() -> decltype(StaticImplementation::create_for_constructor(realm{arguments_with_leading_comma})) {{ return StaticImplementation::create_for_constructor(realm{arguments_with_leading_comma}); }}",
            f"[&]<typename StaticImplementation>() -> decltype(StaticImplementation::create_for_constructor({arguments_with_vm})) {{ return StaticImplementation::create_for_constructor({arguments_with_vm}); }}",
            f"[&]<typename StaticImplementation>() -> decltype(StaticImplementation::create_for_constructor({arguments})) {{ return StaticImplementation::create_for_constructor({arguments}); }}",
        ]
    )
    if event_create_for_constructor_call:
        constructor_calls.append(event_create_for_constructor_call)
    constructor_calls.extend(
        [
            f"[&]<typename StaticImplementation>() -> decltype(StaticImplementation::create_from_numberish({arguments})) {{ return StaticImplementation::create_from_numberish({arguments}); }}",
            f"[&]<typename StaticImplementation>() -> decltype(StaticImplementation::create(realm{arguments_with_leading_comma})) {{ return StaticImplementation::create(realm{arguments_with_leading_comma}); }}",
            f"[&]<typename StaticImplementation>() -> decltype(StaticImplementation::create({arguments_with_vm})) {{ return StaticImplementation::create({arguments_with_vm}); }}",
        ]
    )
    if event_create_call:
        constructor_calls.append(event_create_call)
    constructor_calls.append(
        f"[&]<typename StaticImplementation>() {{ return StaticImplementation::create({arguments}); }}"
    )
    constructor_call_list = ",\n".join(f"                    {call}" for call in constructor_calls)
    implementation_type = fully_qualified_name_for_interface(interface)
    if "ImplementedInBindings" in constructor.extended_attributes:
        includes.add(bindings_glue_header_for_interface(interface))
        includes.add("LibWeb/HTML/Scripting/Environments.h")
        construct_impl_call = bindings_constructor_call(
            interface,
            arguments,
            "RealmFreeConstructor" not in constructor.extended_attributes,
        )
        lines.append(f"auto impl = TRY(WebIDL::exception_or_of([&] {{ return {construct_impl_call}; }}));")
    else:
        lines.append(
            f"""auto construct_impl = [&]<typename Implementation = {implementation_type}>() {{
                return Web::Bindings::invoke_first_available_static<Implementation>(
{constructor_call_list});
            }};
            auto impl = TRY(WebIDL::exception_or_of([&] {{ return construct_impl(); }}));"""
        )
    if is_event_interface:
        lines.extend(
            [
                "// https://dom.spec.whatwg.org/#dom-event-istrusted",
                "// When an event is created the attribute must be initialized to false.",
                "impl->set_is_trusted(false);",
            ]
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

    out.write(
        f"""extern "C" JSCompletion web_rust_html_constructor(JSObject* new_target, HTMLConstructorInterface const*);

static DOM::Element* create_element_for_html_constructor(DOM::Document* document, FlatPtr local_name)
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

JSCompletion {interface.constructor_class}::construct(JSObject*, JSObject* new_target)
{{
    static constexpr HTMLConstructorInterface interface {{
        .name = "{interface.name}",
        .name_length = {len(interface.name)},
        .interface_name = to_underlying(InterfaceName::{interface.name}),
        .create_element = create_element_for_html_constructor,
        .is_valid_local_name = is_valid_local_name_for_html_constructor,
    }};
    return web_rust_html_constructor(new_target, &interface);
}}

"""
    )


# The [[Construct]] steps of the interface object, which the Rust bindings run for the generated C++, complete with the
# new object as a value.
def write_construct_through_rust(out: TextIO, interface: Interface, entry_point: str) -> None:
    out.write(
        f"""JSCompletion {interface.constructor_class}::construct(JSObject* constructor, JSObject* new_target)
{{
    return {entry_point}(constructor, new_target);
}}

"""
    )


def construct_steps_function_name(interface: Interface) -> str:
    return f"{title_case_to_snake_case(interface.name)}_construct_steps"


def write_construct_steps_start(out: TextIO, interface: Interface) -> None:
    out.write(
        f"""static JS::ThrowCompletionOr<GC::Ref<JS::Object>> {construct_steps_function_name(interface)}([[maybe_unused]] JS::HostFunction& constructor, [[maybe_unused]] JS::FunctionObject& new_target)
{{
"""
    )


def write_not_a_constructor_steps(out: TextIO, interface: Interface) -> None:
    out.write(
        f'    return constructor.vm().throw_completion<JS::TypeError>(JS::ErrorType::NotAConstructor, "{interface.name}");\n'
    )


def write_construct_steps_end(out: TextIO, interface: Interface) -> None:
    out.write(
        f"""}}

JSCompletion {interface.constructor_class}::construct(JSObject* constructor, JSObject* new_target)
{{
    auto object = {construct_steps_function_name(interface)}(static_cast<JS::HostFunction&>(*JS::HostABI::object_from_abi(constructor)), static_cast<JS::FunctionObject&>(*JS::HostABI::object_from_abi(new_target)));
    if (object.is_error())
        return JS::HostABI::completion_to_abi(JS::ThrowCompletionOr<JS::Value> {{ object.release_error() }});
    return JS::HostABI::completion_to_abi(JS::ThrowCompletionOr<JS::Value> {{ JS::Value {{ object.value().ptr() }} }});
}}

"""
    )
