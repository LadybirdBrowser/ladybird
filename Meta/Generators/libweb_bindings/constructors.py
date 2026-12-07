# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause


from typing import List
from typing import Optional
from typing import TextIO

from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.cpp_types import fully_qualified_name_for_interface
from Generators.libweb_bindings.cpp_types import idl_identifier_cpp_name
from Generators.libweb_bindings.cpp_types import static_utf16_fly_string
from Generators.libweb_bindings.glue_headers import bindings_glue_header_for_interface
from Generators.libweb_bindings.includes import GeneratedIncludes
from Utils.utils import title_case_to_snake_case
from Utils.webidl_parser import Constructor
from Utils.webidl_parser import Interface


def bindings_constructor_call(interface: Interface, arguments: str, needs_realm: bool) -> str:
    arguments_with_leading_comma = f", {arguments}" if arguments else ""
    if needs_realm:
        return f"Web::Bindings::construct_{idl_identifier_cpp_name(interface)}(realm{arguments_with_leading_comma})"
    return f"Web::Bindings::construct_{idl_identifier_cpp_name(interface)}({arguments})"


def cpp_construction_steps(
    context: GenerationContext,
    includes: GeneratedIncludes,
    interface: Interface,
    constructor: Constructor,
    arguments: str,
) -> List[str]:
    """The C++ steps of a constructor of an interface implemented in C++, which the Rust bindings run through the export
    of the interface once they have the prototype of the new object, in `prototype`, and the IDL values of the
    arguments, in the variables named after the parameters, which `arguments` passes. They create the object, wrap it in
    the current realm, give the wrapper the prototype and return it, see rust_cpp_steps.write_cpp_steps_export()."""
    includes.add("AK/Concepts.h")
    includes.add("LibWeb/Bindings/Wrappable.h")
    includes.add("LibWeb/Bindings/WrapperWorld.h")
    lines = []
    arguments_with_leading_comma = f", {arguments}" if arguments else ""
    arguments_with_vm = f"vm{arguments_with_leading_comma}"
    event_constructor_timestamp_argument = ""
    is_event_interface = any(parent.name == "Event" for parent in context.inheritance_stack(interface))
    if is_event_interface:
        includes.add("LibWeb/HTML/Scripting/Environments.h")
        includes.add("LibWeb/HighResolutionTime/TimeOrigin.h")
        time_stamp_argument = (
            "HighResolutionTime::current_high_resolution_time(HTML::principal_realm_settings_object(realm))"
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
            f"[&]<typename StaticImplementation>() -> decltype(StaticImplementation::create_for_constructor(HTML::principal_realm_settings_object(realm){arguments_with_leading_comma})) {{ return StaticImplementation::create_for_constructor(HTML::principal_realm_settings_object(realm){arguments_with_leading_comma}); }}",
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
        construct_impl_call = bindings_constructor_call(
            interface,
            arguments,
            "RealmFreeConstructor" not in constructor.extended_attributes,
        )
        lines.append(
            f"auto impl = TRY(WebIDL::throw_dom_exception_if_needed(realm, [&] {{ return {construct_impl_call}; }}));"
        )
    else:
        lines.append(
            f"""auto construct_impl = [&]<typename Implementation = {implementation_type}>() {{
                return Web::Bindings::invoke_first_available_static<Implementation>(
{constructor_call_list});
            }};
            auto impl = TRY(WebIDL::throw_dom_exception_if_needed(realm, [&] {{ return construct_impl(); }}));"""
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
            "auto* wrapper = web_bindings_wrap(&realm, impl.ptr());",
            "// 7. Set instance.[[Prototype]] to prototype.",
            f"TRY(JS::HostABI::completion_from_abi<void>(web_bindings_set_prototype_of_constructed_wrapper(JS::HostABI::object_to_abi(wrapper), JS::HostABI::object_to_abi(&prototype), to_underlying(InterfaceName::{interface.name}))));",
            f'// FIXME: Steps 8...11. of the "internally create a new object implementing the interface {interface.name}" algorithm',
            "//        (https://webidl.spec.whatwg.org/#js-platform-objects) are currently not handled, or are handled within",
            f"//        {fully_qualified_name_for_interface(interface)}::construct_impl().",
            "return JS::Value(wrapper);",
        ]
    )
    return lines


# https://html.spec.whatwg.org/#htmlconstructor
def write_html_constructor_steps(
    out: TextIO, interface: Interface, constructor: Constructor, includes: GeneratedIncludes
) -> None:
    if constructor.parameters:
        raise RuntimeError(f"Unsupported [HTMLConstructor] with parameters on '{interface.name}'")

    includes.add("AK/Optional.h")
    includes.add("AK/String.h")
    includes.add("LibWeb/Bindings/Wrappable.h")
    includes.add("LibWeb/Bindings/WrapperWorld.h")
    includes.add("LibWeb/HTML/CustomElements/CustomElementAlgorithms.h")
    includes.add("LibGC/Ptr.h")
    includes.add("LibJS/Runtime/Error.h")
    includes.add("LibWeb/Bindings/MainThreadVM.h")
    includes.add("LibWeb/DOM/Document.h")
    includes.add("LibWeb/DOM/Element.h")
    includes.add("LibWeb/DOM/ElementFactory.h")
    includes.add("LibWeb/HTML/CustomElements/CustomElementDefinition.h")
    includes.add("LibWeb/HTML/CustomElements/CustomElementRegistry.h")
    includes.add("LibWeb/HTML/Scripting/Environments.h")
    includes.add("LibWeb/HTML/Window.h")
    includes.add("LibWeb/WebIDL/AbstractOperations.h")

    out.write(
        f"""    auto& vm = constructor.vm();
    auto& realm = *vm.current_realm();
    auto& window = HTML::current_window();
    {static_utf16_fly_string("interface_name", interface.namespaced_name)}

    // 1. If NewTarget is equal to the active function object, then throw a TypeError.
    if (&new_target == vm.active_function_object())
        return vm.throw_completion<JS::TypeError>("Cannot directly construct an HTML element, it must be inherited"_utf16);

    // 2. Let registry be null.
    GC::Ptr<HTML::CustomElementRegistry> registry;

    // 3. If the surrounding agent's active custom element constructor map[NewTarget] exists:
    //    1. Set registry to the surrounding agent's active custom element constructor map[NewTarget].
    //    2. Remove the surrounding agent's active custom element constructor map[NewTarget].
    if (auto* registry_for_constructor = web_rust_take_active_custom_element_constructor_registry(JS::HostABI::object_to_abi(&new_target))) {{
        registry = registry_for_constructor;
    }}
    // 4. Otherwise, set registry to current global object's associated Document's custom element registry.
    else {{
        registry = window.associated_document().custom_element_registry();
    }}

    // 5. Let definition be the item in registry's custom element definition set with constructor equal to NewTarget.
    //    If there is no such item, then throw a TypeError.
    GC::Ptr<HTML::CustomElementDefinition> definition = web_rust_custom_element_registry_definition_with_constructor(registry.ptr(), JS::HostABI::object_to_abi(&new_target));
    if (!definition)
        return vm.throw_completion<JS::TypeError>("There is no custom element definition assigned to the given constructor"_utf16);

    // 6. Let isValue be null.
    Optional<Utf16FlyString> is_value;

    // 7. If definition's local name is equal to definition's name (i.e., definition is for an autonomous custom element):
    if (definition->local_name() == definition->name()) {{
        // 1. If the active function object is not HTMLElement, then throw a TypeError.
        {'return vm.throw_completion<JS::TypeError>("Autonomous custom elements can only inherit from HTMLElement"_utf16);' if interface.name != "HTMLElement" else ""}
    }}
    // 8. Otherwise (i.e., if definition is for a customized built-in element):
    else {{
        // 1. Let valid local names be the list of local names for elements defined in this specification or in other applicable specifications that use the active function object as their element interface.
        static auto const& valid_local_names = *new auto(MUST(DOM::valid_local_names_for_given_html_element_interface("{interface.name}"sv)));

        // 2. If valid local names does not contain definition's local name, then throw a TypeError.
        if (!valid_local_names.contains_slow(definition->local_name()))
            return vm.throw_completion<JS::TypeError>(Utf16String::formatted("Local name '{{}}' of customized built-in element is not a valid local name for {interface.name}", definition->local_name()));

        // 3. Set isValue to definition's name.
        is_value = definition->name();
    }}

    // 9. If definition's construction stack is empty:
    auto last_entry = definition->last_entry_in_construction_stack();
    if (last_entry.is_empty_stack) {{
        // 1. Let element be the result of internally creating a new object implementing the interface to which the active function object corresponds, given the current Realm Record and NewTarget.
        // 2. Set element's node document to the current global object's associated Document.
        // 3. Set element's namespace to the HTML namespace.
        // 4. Set element's namespace prefix to null.
        // 5. Set element's local name to definition's local name.
        // NB: Every class of elements keeps JS::Cell::initialize(), which does nothing, see
        //     RustElementObjectHooks::is_payload_class() in DOM/ElementObjects.cpp.
        auto element = DOM::allocate_element<{fully_qualified_name_for_interface(interface)}>(window.associated_document(), DOM::QualifiedName {{ definition->local_name(), {{}}, Namespace::HTML }});

        auto* wrapper = web_bindings_wrap(&realm, element.ptr());

        // https://webidl.spec.whatwg.org/#internally-create-a-new-object-implementing-the-interface
        TRY(JS::HostABI::completion_from_abi<void>(web_bindings_set_prototype_from_new_target(JS::HostABI::object_to_abi(wrapper), JS::HostABI::object_to_abi(&new_target), to_underlying(InterfaceName::{interface.name}))));

        // 6. Set element's custom element registry to registry.
        element->set_custom_element_registry(registry);

        // 7. Set element's custom element state to "custom".
        // 8. Set element's custom element definition to definition.
        // 9. Set element's is value to isValue.
        element->setup_custom_element_from_constructor(*definition, is_value);

        // 10. Return element.
        return *wrapper;
    }}

    // 10. Let prototype be ? Get(NewTarget, "prototype").
    auto prototype = TRY(new_target.get(vm.names.prototype));

    // 11. If Type(prototype) is not Object, then:
    if (!prototype.is_object()) {{
        // 1. Let realm be ? GetFunctionRealm(NewTarget).
        auto* function_realm = TRY(JS::get_function_realm(vm, new_target));

        // 2. Set prototype to the interface prototype object of realm whose interface is the same as the interface of the active function object.
        VERIFY(function_realm);
        prototype = JS::HostABI::object_from_abi(web_bindings_ensure_intrinsic(function_realm, IntrinsicKind::Prototype, interface_name.raw_identity(), create_web_prototype_and_constructor<{interface.prototype_class}>));
    }}

    VERIFY(prototype.is_object());

    // 12. Let element be the last entry in definition's construction stack.
    // NB: The prototype steps above can run script, which can change the stack.
    last_entry = definition->last_entry_in_construction_stack();
    VERIFY(!last_entry.is_empty_stack);

    // 13. If element is an already constructed marker, then throw a TypeError.
    if (!last_entry.element)
        return vm.throw_completion<JS::TypeError>("Custom element has already been constructed"_utf16);

    // 14. Perform ? element.[[SetPrototypeOf]](prototype).
    GC::Ref<DOM::Element> actual_element = *last_entry.element;
    auto* wrapper = web_bindings_wrap(&realm, actual_element.ptr());
    web_rust_remember_custom_element_definition_prototype(definition.ptr(), JS::HostABI::object_to_abi(&prototype.as_object()));
    TRY(wrapper->internal_set_prototype_of(&prototype.as_object()));
    TRY(JS::HostABI::completion_from_abi<void>(web_bindings_set_prototype_of_main_world_wrapper(actual_element.ptr(), JS::HostABI::object_to_abi(&prototype.as_object()))));

    // 15. Replace the last entry in definition's construction stack with an already constructed marker.
    definition->replace_last_entry_in_construction_stack_with_already_constructed_marker();

    // 16. Return element.
    return *wrapper;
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
