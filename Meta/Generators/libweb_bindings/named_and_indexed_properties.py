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
from Generators.libweb_bindings.intrinsic_objects import ensure_prototype
from Generators.libweb_bindings.rust_types import is_implemented_in_rust
from Generators.libweb_bindings.rust_types import is_member_implemented_in_rust
from Generators.libweb_bindings.rust_types import rust_member_definition_entry_point
from Generators.libweb_bindings.rust_types import without_rust_bindings
from Generators.libweb_bindings.wrappers import interface_and_inherited_interfaces
from Generators.libweb_bindings.wrappers import wrapper_name
from Utils.utils import title_case_to_snake_case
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

# The functions of LegacyPlatformObjectInfo (LibWeb/Bindings/PlatformObject.h) that the special operations of the
# interfaces implemented in C++ fill in, in declaration order. They take the wrapped implementation object and leave
# the conversions between IDL values and JS values to the Rust bindings, see
# Libraries/LibWeb/Bindings/Rust/src/bindings/platform_object.rs.
LEGACY_PLATFORM_OBJECT_INFO_FUNCTIONS = ("wrappable_item", "wrappable_named_item") + INDEXED_PROPERTY_SETTER_FUNCTIONS


def legacy_platform_object_function_name(interface: Interface, function: str) -> str:
    return f"{wrapper_name(interface)}_{function}"


def legacy_platform_object_function_signature(interface: Interface, function: str) -> str:
    """The signature of the function of LegacyPlatformObjectInfo (LibWeb/Bindings/PlatformObject.h), which the internal
    methods of legacy platform objects in the Rust bindings call."""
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


def write_legacy_platform_object_function_declarations(out: TextIO, interface: Interface) -> None:
    functions = legacy_platform_object_functions_declared_by(interface)
    for function in functions:
        out.write(f"{legacy_platform_object_function_signature(interface, function)};\n")
    if functions:
        out.write("\n")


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
    # NB: libweb_rust finds the indexed properties of a select element, which a free function in HTMLSelectElement.h
    #     asks it for.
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
        out.write(
            f"""{legacy_platform_object_function_signature(interface, "wrappable_item")}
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
        out.write(
            f"""{legacy_platform_object_function_signature(interface, function)}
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
        f"""{signature}
{{
    auto const& impl = static_cast<{implementation} const&>(*wrappable);
    LentUtf16FlyString lent_name {{ raw_name }};
    auto const& name = *lent_name;
    return {value};
}}

"""
    )


def named_properties_object_name(interface: Interface) -> str:
    return f"{interface.name}Properties"


def named_properties_object_host_class_name(interface: Interface) -> str:
    return f"{title_case_to_snake_case(named_properties_object_name(interface))}_host_class"


def create_named_properties_object_function_name(interface: Interface) -> str:
    return f"create_{title_case_to_snake_case(named_properties_object_name(interface))}"


def write_named_properties_object_declaration(out: TextIO, includes: GeneratedIncludes, interface: Interface) -> None:
    includes.add("LibGC/Ptr.h")
    includes.add("LibJS/Forward.h")
    includes.add("LibJS/HostObjectABI.h")
    out.write(
        f"""// https://webidl.spec.whatwg.org/#named-properties-object
extern JSHostClass const {named_properties_object_host_class_name(interface)};
GC::Ref<JS::Object> {create_named_properties_object_function_name(interface)}(JS::Realm&);

"""
    )


def write_named_properties_object_implementation(
    out: TextIO,
    includes: GeneratedIncludes,
    interface: Interface,
) -> None:
    if not interface_supports_named_properties(interface):
        return

    # The named properties object finds the values of named properties through the Window that is its realm's global
    # object, and Window is the only [Global] interface with a named property getter.
    if interface.name != "Window":
        raise RuntimeError(f"{interface.name} would need a named properties object, which only Window has")

    includes.add("AK/TypeCasts.h")
    includes.add("AK/Utf16FlyString.h")
    includes.add("LibJS/HostClassBuilder.h")
    includes.add("LibJS/Runtime/HostObject.h")
    includes.add("LibJS/Runtime/PrimitiveString.h")
    includes.add("LibJS/Runtime/PropertyDescriptor.h")
    includes.add("LibJS/Runtime/PropertyKey.h")
    includes.add("LibWeb/Bindings/Intrinsics.h")
    includes.add("LibWeb/Bindings/PlatformObject.h")
    includes.add("LibWeb/Bindings/WrapperWorld.h")
    includes.add("LibWeb/Bindings/Wrappable.h")
    includes.add("LibWeb/HTML/Window.h")

    name = named_properties_object_name(interface)
    traits = f"{name}Traits"
    hooks = f"{title_case_to_snake_case(name)}_hooks"
    host_class = named_properties_object_host_class_name(interface)
    parent_prototype = f"&{ensure_prototype(f'{interface.parent_name}Prototype', interface.parent_name)}"
    enumerable = "false" if "LegacyUnenumerableNamedProperties" in interface.extended_attributes else "true"

    out.write(
        f"""// The named item of the window as a JS value in the realm, see Bindings/Rust/src/html/named_items.rs.
extern "C" JSValue web_rust_window_named_item_value(void* realm, HTML::Window const* window, FlatPtr name);

namespace {{

struct {traits} {{
    // https://webidl.spec.whatwg.org/#named-properties-object-getownproperty
    static JS::ThrowCompletionOr<Optional<JS::PropertyDescriptor>> get_own_property(JS::HostObject const& named_properties_object, JS::PropertyKey const& property_name)
    {{
        auto& realm = named_properties_object.shape().realm();
        auto& window_wrapper = as<JS::HostObject>(realm.global_object());
        auto* window = &as<HTML::Window>(*static_cast<Bindings::Wrappable*>(window_wrapper.wrappable().ptr()));

        if (TRY(JS::HostABI::completion_from_abi<bool>(web_bindings_is_named_property_exposed_on_object(JS::HostABI::object_to_abi(&window_wrapper), JS::HostABI::property_key_to_abi(property_name))))) {{
            auto property_name_string = Utf16FlyString {{ property_name.to_utf16_string() }};
            auto value = JS::HostABI::value_from_abi(web_rust_window_named_item_value(&realm, window, property_name_string.raw_identity()));
            return JS::PropertyDescriptor {{ .value = value, .writable = true, .enumerable = {enumerable}, .configurable = true }};
        }}

        return named_properties_object.ordinary_get_own_property(property_name);
    }}

    // https://webidl.spec.whatwg.org/#named-properties-object-defineownproperty
    static JS::ThrowCompletionOr<bool> define_own_property(JS::HostObject&, JS::PropertyKey const&, JS::PropertyDescriptor&, Optional<JS::PropertyDescriptor>*)
    {{
        return false;
    }}

    // https://webidl.spec.whatwg.org/#named-properties-object-delete
    static JS::ThrowCompletionOr<bool> delete_property(JS::HostObject&, JS::PropertyKey const&)
    {{
        return false;
    }}

    // https://webidl.spec.whatwg.org/#named-properties-object-preventextensions
    // NB: Failing keeps the named properties object extensible.
    static JS::ThrowCompletionOr<bool> prevent_extensions(JS::HostObject&)
    {{
        return false;
    }}
}};

}}

static constexpr JSHostObjectHooks {hooks} = JS::make_host_object_hooks<{traits}>();

// https://webidl.spec.whatwg.org/#named-properties-object-setprototypeof
// NB: Only a ShadowRealm's global prototype chain is mutable, so [[SetPrototypeOf]] is always SetImmutablePrototype, which
//     the class flag gives the object.
constexpr JSHostClass {host_class} = JS::make_host_class(JS_HOST_CLASS_OBJECT, "{name}"sv, nullptr, &{hooks}, nullptr,
    JS_HOST_CLASS_MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS
        | JS_HOST_CLASS_IMMUTABLE_PROTOTYPE
        | JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE
        | JS_HOST_CLASS_NOT_ELIGIBLE_FOR_OWN_PROPERTY_ENUMERATION_FAST_PATH);

// NB: The named property visibility algorithm in the Rust bindings tells the named properties object apart by its host
//     class.
extern "C" JSHostClass const* const web_bindings_window_properties_host_class;
JSHostClass const* const web_bindings_window_properties_host_class = &{host_class};

GC::Ref<JS::Object> {create_named_properties_object_function_name(interface)}(JS::Realm& realm)
{{
    auto& vm = realm.vm();
    auto named_properties_object = JS::HostObject::create(realm, {host_class}, {parent_prototype});
    named_properties_object->define_direct_property(vm.well_known_symbol_to_string_tag(), JS::PrimitiveString::create(vm, "{name}"_utf16), JS::Attribute::Configurable);
    return named_properties_object;
}}

"""
    )


def define_named_special_operation(out: TextIO, interface: Interface, operation: SpecialOperation) -> None:
    """Defines the regular operation of a special operation with an identifier on the interface prototype object."""
    if is_member_implemented_in_rust(operation):
        # NB: The Rust bindings define the native function of an operation that they implement.
        out.write(f"    {rust_member_definition_entry_point(interface, operation)}(&realm, &object);\n")
        return
    raise without_rust_bindings(interface, operation.name)


def define_the_indexed_property_getter(
    out: TextIO,
    includes: GeneratedIncludes,
    interface: Interface,
) -> None:
    if interface.indexed_property_getter is None:
        return

    operation = interface.indexed_property_getter

    if operation.name:
        define_named_special_operation(out, interface, operation)

    if interface.named_property_getter is not None and interface.named_property_getter.name:
        define_named_special_operation(out, interface, interface.named_property_getter)

    out.write(
        """    object.define_direct_property(vm.well_known_symbol_iterator(), realm.intrinsics().array_prototype()->get_without_side_effects(vm.names.values), JS::Attribute::Configurable | JS::Attribute::Writable);

"""
    )

    if interface.iterable is not None and interface.iterable.key_type is None:
        out.write(
            """    object.define_direct_property(vm.names.entries, realm.intrinsics().array_prototype()->get_without_side_effects(vm.names.entries), default_attributes);
    object.define_direct_property(vm.names.keys, realm.intrinsics().array_prototype()->get_without_side_effects(vm.names.keys), default_attributes);
    object.define_direct_property(vm.names.values, realm.intrinsics().array_prototype()->get_without_side_effects(vm.names.values), default_attributes);
    object.define_direct_property(vm.names.forEach, realm.intrinsics().array_prototype()->get_without_side_effects(vm.names.forEach), default_attributes);

"""
        )


def define_the_named_property_getter(out: TextIO, context: GenerationContext, interface: Interface) -> None:
    if interface.named_property_getter is None:
        return
    if interface.indexed_property_getter is not None:
        return

    operation = interface.named_property_getter
    if not operation.name:
        return

    define_named_special_operation(out, interface, operation)
    out.write("\n")


def define_the_named_property_setter(out: TextIO, context: GenerationContext, interface: Interface) -> None:
    if interface.named_property_setter is None:
        return

    operation = interface.named_property_setter
    if not operation.name:
        return

    define_named_special_operation(out, interface, operation)
    out.write("\n")


def define_the_named_property_deleter(out: TextIO, context: GenerationContext, interface: Interface) -> None:
    if interface.named_property_deleter is None:
        return

    operation = interface.named_property_deleter
    if not operation.name:
        return

    define_named_special_operation(out, interface, operation)
    out.write("\n")
