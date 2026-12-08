# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

from dataclasses import dataclass
from dataclasses import field
from typing import List
from typing import Optional
from typing import Set
from typing import TextIO

from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.cpp_types import fully_qualified_name_for_interface
from Generators.libweb_bindings.cpp_types import implementation_header_for_interface
from Generators.libweb_bindings.intrinsic_objects import ensure_constructor
from Generators.libweb_bindings.intrinsic_objects import ensure_namespace
from Generators.libweb_bindings.intrinsic_objects import ensure_prototype
from Generators.libweb_bindings.named_and_indexed_properties import create_named_properties_object_function_name
from Generators.libweb_bindings.named_and_indexed_properties import interface_supports_named_properties
from Generators.libweb_bindings.named_and_indexed_properties import named_properties_object_name
from Generators.libweb_bindings.overload_resolution import parameter_list_length
from Generators.libweb_bindings.rust_bindings import interface_name_values
from Generators.libweb_bindings.rust_bindings import is_implemented_in_rust
from Generators.libweb_bindings.rust_bindings import write_ensure_web_prototype_declaration
from Generators.libweb_bindings.rust_bindings import write_ensure_web_prototype_implementation
from Generators.libweb_bindings.rust_types import legacy_factory_function
from Generators.libweb_bindings.rust_types import rust_legacy_factory_function_entry_point
from Generators.libweb_bindings.wrappers import create_wrapper_function_name
from Generators.libweb_bindings.wrappers import interface_needs_wrapper as wrapper_interface_needs_wrapper
from Generators.libweb_bindings.wrappers import wrapper_host_class_name
from Generators.libweb_bindings.wrappers import wrapper_is_only_created_with_kept_shape
from Utils.utils import title_case_to_snake_case
from Utils.webidl_parser import Interface
from Utils.webidl_parser import Module

ALL_WORKERS_EXPOSURE = {
    "DedicatedWorker",
    "SharedWorker",
    "ServiceWorker",
    "AudioWorklet",
}

ALL_EXPOSURE = ALL_WORKERS_EXPOSURE | {
    "Window",
    "Worklet",
}


@dataclass
class InterfaceSets:
    intrinsics: List[Interface] = field(default_factory=list)
    window_exposed: List[Interface] = field(default_factory=list)
    dedicated_worker_exposed: List[Interface] = field(default_factory=list)
    shared_worker_exposed: List[Interface] = field(default_factory=list)
    service_worker_exposed: List[Interface] = field(default_factory=list)
    audio_worklet_exposed: List[Interface] = field(default_factory=list)

    def add_interface(self, interface: Interface) -> None:
        exposed_value = interface.extended_attributes.get("Exposed")
        if exposed_value is None:
            raise RuntimeError(f"Interface {interface.name} is missing extended attribute Exposed")

        exposures = parse_exposure_set(interface.name, exposed_value)

        self.intrinsics.append(interface)

        if "Window" in exposures:
            self.window_exposed.append(interface)

        if "DedicatedWorker" in exposures:
            self.dedicated_worker_exposed.append(interface)

        if "SharedWorker" in exposures:
            self.shared_worker_exposed.append(interface)

        if "ServiceWorker" in exposures:
            self.service_worker_exposed.append(interface)

        # "Worklet" is the union of all worklet global scope types; AudioWorklet is the only one we have.
        if "AudioWorklet" in exposures or "Worklet" in exposures:
            self.audio_worklet_exposed.append(interface)


@dataclass
class LegacyConstructor:
    name: str
    entry_point: str
    length: int


def collect_interface_sets(modules: List[Module]) -> InterfaceSets:
    interface_sets = InterfaceSets()

    for module in modules:
        interface = module.interface
        if interface is None:
            continue
        if not should_have_interface_object(interface):
            continue
        interface_sets.add_interface(interface)

    return interface_sets


def parse_exposure_set(interface_name: str, exposed_value: str) -> Set[str]:
    exposed_value = exposed_value.strip()

    if exposed_value == "*":
        return set(ALL_EXPOSURE)
    if exposed_value == "Nobody":
        return set()

    def parse_single_candidate(candidate: str) -> Optional[Set[str]]:
        if candidate == "Window":
            return {"Window"}
        if candidate == "Worker":
            return set(ALL_WORKERS_EXPOSURE)
        if candidate == "DedicatedWorker":
            return {"DedicatedWorker"}
        if candidate == "SharedWorker":
            return {"SharedWorker"}
        if candidate == "ServiceWorker":
            return {"ServiceWorker"}
        if candidate == "AudioWorklet":
            return {"AudioWorklet"}
        if candidate == "LayoutWorklet":
            return {"LayoutWorklet"}
        if candidate == "PaintWorklet":
            return {"PaintWorklet"}
        if candidate == "Worklet":
            return {"Worklet"}
        return None

    if (parsed_candidate := parse_single_candidate(exposed_value)) is not None:
        return parsed_candidate

    if exposed_value.startswith("(") and exposed_value.endswith(")"):
        exposures: Set[str] = set()
        for candidate in exposed_value[1:-1].split(","):
            candidate_name = candidate.strip()
            if (parsed_candidate := parse_single_candidate(candidate_name)) is None:
                raise RuntimeError(
                    f"Unknown Exposed attribute candidate {candidate_name} in {exposed_value!r} in {interface_name}"
                )
            exposures.update(parsed_candidate)

        if exposures:
            return exposures

    raise RuntimeError(f"Unknown Exposed attribute {exposed_value!r} in {interface_name}")


def should_have_interface_object(interface: Interface) -> bool:
    if interface.is_callback_interface:
        return bool(interface.constants)
    return True


def interface_needs_wrapper(interface: Interface) -> bool:
    if interface.is_namespace or interface.is_callback_interface:
        return False

    if interface.parent_name or interface.has_non_constant_member:
        return True

    if "LegacyNoInterfaceObject" in interface.extended_attributes:
        return True

    if interface.has_special_member:
        return True

    if interface.named_property_getter is not None or interface.indexed_property_getter is not None:
        return True

    return not interface.constants


def interface_prototype_has_immutable_prototype(interface: Interface) -> bool:
    # NB: This currently assumes only Workers and Window can be globals.
    return (
        "Global" in interface.extended_attributes
        or interface.name == "WorkerGlobalScope"
        or interface.name == "EventTarget"
    )


# NB: The host class name is the internal class name that LibJS prints in errors, such as "[object Node] is not a
#     constructor".
def interface_prototype_host_class(interface: Interface) -> str:
    flags = "JS_HOST_CLASS_IMMUTABLE_PROTOTYPE" if interface_prototype_has_immutable_prototype(interface) else "0"
    return f'JS::make_host_class(JS_HOST_CLASS_OBJECT, "{interface.name}"sv, &web_bindings_interface_prototype_object_parent_host_class, nullptr, &metadata, {flags})'


def interface_constructor_host_class(name: str, metadata_variable: str) -> str:
    return f'JS::make_host_class(JS_HOST_CLASS_FUNCTION, "{name}"sv, &web_bindings_interface_constructor_parent_host_class, &web_bindings_interface_object_hooks, &{metadata_variable}, JS_HOST_CLASS_HAS_CONSTRUCTOR)'


def lookup_legacy_constructor(interface: Interface) -> Optional[LegacyConstructor]:
    legacy_factory = legacy_factory_function(interface)
    if legacy_factory is None:
        return None

    name, parameters = legacy_factory
    return LegacyConstructor(
        name=name,
        entry_point=rust_legacy_factory_function_entry_point(name),
        length=parameter_list_length(parameters),
    )


def write_intrinsic_definitions_header(out: TextIO, interface_sets: InterfaceSets) -> None:
    out.write(
        """#pragma once

#include <AK/Types.h>
#include <LibJS/HostObjectABI.h>

namespace Web::HTML {

struct EnvironmentSettingsObject;

}

namespace Web::Bindings {

enum class InterfaceName : u16 {
    Unknown = 0,
"""
    )

    for name, value in interface_name_values(interface_sets.intrinsics).items():
        out.write(f"    {name} = {value},\n")

    out.write(
        """};

bool is_exposed(InterfaceName, HTML::EnvironmentSettingsObject&);
"""
    )
    write_ensure_web_prototype_declaration(out)
    out.write(
        """
}
"""
    )


def write_intrinsic_definitions_implementation(
    out: TextIO, interface_sets: InterfaceSets, context: GenerationContext
) -> None:
    out.write(
        """#include <LibGC/DeferGC.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/Intrinsics.h>
#include <LibJS/Runtime/Object.h>
#include <LibWeb/Bindings/InterfaceObject.h>
#include <LibWeb/Bindings/Intrinsics.h>
#include <LibWeb/Bindings/PrincipalHostDefined.h>
#include <LibWeb/Export.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/DedicatedWorkerGlobalScope.h>
#include <LibWeb/HTML/SharedWorkerGlobalScope.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/ServiceWorker/ServiceWorkerGlobalScope.h>
#include <LibWeb/WebAudio/AudioWorkletGlobalScope.h>
#include <LibWebCommon/Loader/NavigatorCompatibilityMode.h>
"""
    )

    for interface in interface_sets.intrinsics:
        out.write(f"#include <LibWeb/Bindings/{interface.implemented_name}.h>\n")

    out.write(
        """
namespace Web::Bindings {
"""
    )

    write_secure_context_switch(out, interface_sets.intrinsics)
    write_experimental_switch(out, interface_sets.intrinsics)
    write_experimental_name_switch(out, interface_sets.intrinsics)
    write_navigator_compatibility_mode_switch(out, interface_sets.intrinsics)
    write_global_exposed_switch(out, "window", interface_sets.window_exposed)
    write_global_exposed_switch(out, "dedicated_worker", interface_sets.dedicated_worker_exposed)
    write_global_exposed_switch(out, "shared_worker", interface_sets.shared_worker_exposed)
    write_global_exposed_switch(out, "service_worker", interface_sets.service_worker_exposed)
    write_global_exposed_switch(out, "audio_worklet", interface_sets.audio_worklet_exposed)

    out.write(
        """
// An interface, callback interface, namespace, or member construct is exposed in a given realm realm if the following steps return true:
// NB: The realm is the principal realm of the settings object: what these steps read is the same in every world.
bool is_exposed(InterfaceName name, HTML::EnvironmentSettingsObject& settings)
{
    auto const& global_object = settings.global_object_impl();

    // 1. If construct’s exposure set is not *, and realm.[[GlobalObject]] does not implement an interface that is in construct’s exposure set, then return false.
    if (is<HTML::Window>(global_object)) {
       if (!is_window_exposed(name))
           return false;
    } else if (is<HTML::DedicatedWorkerGlobalScope>(global_object)) {
       if (!is_dedicated_worker_exposed(name))
           return false;
    } else if (is<HTML::SharedWorkerGlobalScope>(global_object)) {
        if (!is_shared_worker_exposed(name))
            return false;
    } else if (is<ServiceWorker::ServiceWorkerGlobalScope>(global_object)) {
        if (!is_service_worker_exposed(name))
            return false;
    } else if (is<WebAudio::AudioWorkletGlobalScope>(global_object)) {
        if (!is_audio_worklet_exposed(name))
            return false;
    } else {
        TODO(); // FIXME: Non-audio WorkletGlobalScopes.
    }

    // 2. If realm’s settings object is not a secure context, and construct is conditionally exposed on
    //    [SecureContext], then return false.
    if (is_secure_context_interface(name) && HTML::is_non_secure_context(settings))
        return false;

    // AD-HOC: Do not expose experimental interfaces unless the global switch or a site-compatibility rule says so.
    if (is_experimental_interface(name) && !HTML::WindowOrWorkerGlobalScopeMixin::expose_experimental_interface(settings, experimental_interface_name(name)))
        return false;

    // AD-HOC: An interface only one engine has exists only while the navigator claims to be that engine.
    if (auto mode = navigator_compatibility_mode_of_interface(name); mode.has_value() && *mode != ResourceLoader::navigator_compatibility_mode())
        return false;

    // FIXME: 3. If realm’s settings object’s cross-origin isolated capability is false, and construct is
    //           conditionally exposed on [CrossOriginIsolated], then return false.

    // 4. Return true.
    return true;
}

"""
    )

    for interface in interface_sets.intrinsics:
        if interface.is_namespace:
            write_namespace_creation(out, interface, interface_sets.intrinsics)
        else:
            write_interface_creation(out, interface)
            write_iterator_prototype_creation(out, interface)

    write_ensure_web_prototype_implementation(out, interface_sets.intrinsics, context)

    out.write(
        """}
"""
    )


def write_secure_context_switch(out: TextIO, interfaces: List[Interface]) -> None:
    out.write(
        """static constexpr bool is_secure_context_interface(InterfaceName name)
{
    switch (name) {
"""
    )
    for interface in interfaces:
        if "SecureContext" not in interface.extended_attributes:
            continue
        out.write(f"    case InterfaceName::{interface.name}:\n")

    out.write(
        """        return true;
    default:
        return false;
    }
}
"""
    )


def write_experimental_name_switch(out: TextIO, interfaces: List[Interface]) -> None:
    # The name a site-compatibility rule lists to expose the interface for the sites it matches.
    out.write(
        """static constexpr StringView experimental_interface_name(InterfaceName name)
{
    switch (name) {
"""
    )
    for interface in interfaces:
        if "Experimental" not in interface.extended_attributes:
            continue
        out.write(f'    case InterfaceName::{interface.name}:\n        return "{interface.name}"sv;\n')

    out.write(
        """    default:
        return {};
    }
}

"""
    )


def write_navigator_compatibility_mode_switch(out: TextIO, interfaces: List[Interface]) -> None:
    # The engine an interface belongs to, for one that only exists while the navigator claims that engine.
    out.write(
        """static constexpr Optional<NavigatorCompatibilityMode> navigator_compatibility_mode_of_interface(InterfaceName name)
{
    switch (name) {
"""
    )
    for interface in interfaces:
        if "NavigatorCompatibilityMode" not in interface.extended_attributes:
            continue
        mode = interface.extended_attributes["NavigatorCompatibilityMode"]
        out.write(f"    case InterfaceName::{interface.name}:\n        return NavigatorCompatibilityMode::{mode};\n")

    out.write(
        """    default:
        return {};
    }
}

"""
    )


def write_experimental_switch(out: TextIO, interfaces: List[Interface]) -> None:
    out.write(
        """static constexpr bool is_experimental_interface(InterfaceName name)
{
    switch (name) {
"""
    )
    for interface in interfaces:
        if "Experimental" not in interface.extended_attributes:
            continue
        out.write(f"    case InterfaceName::{interface.name}:\n")

    out.write(
        """        return true;
    default:
        return false;
    }
}
"""
    )


def write_global_exposed_switch(out: TextIO, global_name: str, interfaces: List[Interface]) -> None:
    out.write(
        f"""static constexpr bool is_{global_name}_exposed(InterfaceName name)
{{
    switch (name) {{
"""
    )

    for interface in interfaces:
        out.write(f"    case InterfaceName::{interface.name}:\n")

    out.write(
        """        return true;
    default:
        return false;
    }
}
"""
    )


def write_namespace_creation(out: TextIO, interface: Interface, interfaces: List[Interface]) -> None:
    out.write(
        f"""template<>
void create_web_namespace<{interface.namespace_class}>(void* raw_realm)
{{
    auto& realm = *static_cast<JS::Realm*>(raw_realm);

    // https://webidl.spec.whatwg.org/#namespace-object
    auto namespace_object = JS::Object::create(realm, realm.intrinsics().object_prototype());
    {interface.namespace_class}::initialize(realm, namespace_object);
    web_bindings_set_intrinsic(raw_realm, IntrinsicKind::Namespace, "{interface.name}"_utf16_fly_string.raw_identity(), JS::HostABI::object_to_abi(namespace_object.ptr()));

    [[maybe_unused]] static constexpr u8 attr = JS::Attribute::Writable | JS::Attribute::Configurable;
"""
    )

    for owned_interface in interfaces:
        if owned_interface.extended_attributes.get("LegacyNamespace") != interface.name:
            continue

        out.write(
            f"""    namespace_object->define_intrinsic_accessor("{owned_interface.name}"_utf16_fly_string, attr, [](auto& realm) -> JS::Value {{ return &{ensure_constructor(owned_interface.prototype_class, f"{interface.name}.{owned_interface.name}")}; }});
"""
        )

    out.write(
        """}
"""
    )


def create_interface_objects_call(interface: Interface) -> str:
    return f"""    web_bindings_create_interface_prototype_object_and_interface_object(&realm, metadata.prototype_host_class, metadata.constructor_host_class,
        "{interface.name}"_utf16_fly_string.raw_identity(), "{interface.namespaced_name}"_utf16_fly_string.raw_identity(),
        [](void* realm, JSObject* prototype) {{ {interface.prototype_class}::initialize(*static_cast<JS::Realm*>(realm), *JS::HostABI::object_from_abi(prototype)); }},
        [](void* realm, JSObject* constructor) {{ {interface.constructor_class}::initialize(*static_cast<JS::Realm*>(realm), static_cast<JS::NativeFunction&>(*JS::HostABI::object_from_abi(constructor))); }});
"""


# FIXME: The Rust bindings create the interface prototype objects and the interface objects of the interfaces
#        implemented in Rust when this generated C++ asks them to, and set them up through the initialize functions
#        of its generated classes.
def write_interface_creation(out: TextIO, interface: Interface) -> None:
    if interface.is_callback_interface:
        out.write(
            f"""template<>
WEB_API void create_web_prototype_and_constructor<{interface.prototype_class}>(void* raw_realm)
{{
    auto& realm = *static_cast<JS::Realm*>(raw_realm);
    static constexpr InterfaceObjectMetadata metadata {{
        .namespaced_name = "{interface.namespaced_name}"sv,
        .prototype_host_class = {interface_prototype_host_class(interface)},
        .constructor_host_class = {interface_constructor_host_class(interface.name, "metadata")},
    }};
{create_interface_objects_call(interface)}}}
"""
        )
        return

    legacy_constructor = lookup_legacy_constructor(interface)
    if legacy_constructor is not None:
        out.write(
            f'extern "C" JSCompletion {legacy_constructor.entry_point}(JSObject* constructor, JSObject* new_target);\n\n'
        )

    out.write(
        f"""template<>
WEB_API void create_web_prototype_and_constructor<{interface.prototype_class}>(void* raw_realm)
{{
    auto& realm = *static_cast<JS::Realm*>(raw_realm);
"""
    )

    # NB: The interface object of an interface without a constructor throws a TypeError when it is constructed.
    construct_member = (
        f"        .construct = &{interface.constructor_class}::construct,\n" if interface.constructors else ""
    )
    out.write(
        f"""    static constexpr InterfaceObjectMetadata metadata {{
        .namespaced_name = "{interface.namespaced_name}"sv,
{construct_member}        .prototype_host_class = {interface_prototype_host_class(interface)},
        .constructor_host_class = {interface_constructor_host_class(interface.name, "metadata")},
    }};
"""
    )

    # https://webidl.spec.whatwg.org/#named-properties-object
    # The interface prototype object's [[Prototype]] is its named properties object, so that has to exist first.
    if interface_supports_named_properties(interface):
        out.write(
            f"""    auto named_properties_object = {create_named_properties_object_function_name(interface)}(realm);
    web_bindings_set_intrinsic(raw_realm, IntrinsicKind::Prototype, "{named_properties_object_name(interface)}"_utf16_fly_string.raw_identity(), JS::HostABI::object_to_abi(named_properties_object.ptr()));
"""
        )

    out.write(create_interface_objects_call(interface))

    legacy_constructor = lookup_legacy_constructor(interface)
    if legacy_constructor is not None:
        # NB: The Rust bindings convert the arguments and run the steps, see write_rust_legacy_factory_function().
        out.write(
            f"""
    // https://webidl.spec.whatwg.org/#legacy-factory-functions
    static constexpr InterfaceObjectMetadata legacy_factory_function_metadata {{
        .namespaced_name = "{legacy_constructor.name}"sv,
        .construct = &{legacy_constructor.entry_point},
        .constructor_host_class = {interface_constructor_host_class(legacy_constructor.name, "legacy_factory_function_metadata")},
    }};
    auto& legacy_factory_function_prototype = {ensure_prototype(interface.prototype_class, interface.namespaced_name)};
    web_bindings_create_legacy_factory_function(&realm, legacy_factory_function_metadata.constructor_host_class, "{legacy_constructor.name}"_utf16_fly_string.raw_identity(), {legacy_constructor.length}, JS::HostABI::object_to_abi(&legacy_factory_function_prototype));
"""
        )

    out.write(
        """}
"""
    )


# https://webidl.spec.whatwg.org/#dfn-iterator-prototype-object
# https://webidl.spec.whatwg.org/#dfn-asynchronous-iterator-prototype-object
def write_iterator_prototype_creation(out: TextIO, interface: Interface) -> None:
    iterator_prototypes = []
    if interface.iterable is not None and interface.iterable.key_type is not None:
        iterator_prototypes.append((f"{interface.name}Iterator", "iterator_prototype"))
    if interface.async_iterable is not None:
        iterator_prototypes.append((f"{interface.name}AsyncIterator", "async_iterator_prototype"))

    for iterator_name, parent_prototype_intrinsic in iterator_prototypes:
        out.write(
            f"""template<>
WEB_API void create_web_prototype_and_constructor<{iterator_name}Prototype>(void* raw_realm)
{{
    auto& realm = *static_cast<JS::Realm*>(raw_realm);
    auto prototype = JS::Object::create(realm, realm.intrinsics().{parent_prototype_intrinsic}());
    {iterator_name}Prototype::initialize(realm, prototype);
    web_bindings_set_intrinsic(raw_realm, IntrinsicKind::Prototype, "{iterator_name}"_utf16_fly_string.raw_identity(), JS::HostABI::object_to_abi(prototype.ptr()));
}}
"""
        )


def write_exposed_interface_header(out: TextIO, class_name: str) -> None:
    snake_name = title_case_to_snake_case(class_name)
    out.write(
        f"""#pragma once

#include <LibJS/Forward.h>

namespace Web::Bindings {{

void add_{snake_name}_exposed_interfaces(JS::Object&);

}}
"""
    )


def write_exposed_interface_implementation(out: TextIO, class_name: str, exposed_interfaces: List[Interface]) -> None:
    snake_name = title_case_to_snake_case(class_name)
    out.write(
        f"""#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/FunctionObject.h>
#include <LibJS/Runtime/Object.h>
#include <LibWeb/Bindings/Intrinsics.h>
#include <LibWeb/Bindings/{class_name}ExposedInterfaces.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWebCommon/Loader/NavigatorCompatibilityMode.h>
"""
    )

    for interface in exposed_interfaces:
        out.write(f"#include <LibWeb/Bindings/{interface.implemented_name}.h>\n")

    out.write(
        f"""
namespace Web::Bindings {{

void add_{snake_name}_exposed_interfaces(JS::Object& global)
{{
    static constexpr u8 attr = JS::Attribute::Writable | JS::Attribute::Configurable;

    [[maybe_unused]] auto& global_settings = *HTML::web_bindings_settings_object_of_realm(&global.shape().realm());
    [[maybe_unused]] bool is_secure_context = HTML::is_secure_context(global_settings);
"""
    )

    for interface in exposed_interfaces:
        if interface.is_namespace:
            write_namespace_global_accessor(out, interface)
            continue

        if "LegacyNamespace" in interface.extended_attributes:
            continue

        if "LegacyNoInterfaceObject" in interface.extended_attributes:
            continue

        if not should_have_interface_object(interface):
            continue

        write_interface_global_accessor(out, class_name, interface)

    out.write(
        """}

}
"""
    )


def write_interface_global_accessor(out: TextIO, class_name: str, interface: Interface) -> None:
    indentation = "    "

    def write_constructor_accessor(name: str, constructor_name: str) -> None:
        out.write(
            f'{indentation}global.define_intrinsic_accessor("{name}"_utf16_fly_string, attr, [](auto& realm) -> JS::Value {{ return &{ensure_constructor(interface.prototype_class, constructor_name)}; }});\n'
        )

    if "SecureContext" in interface.extended_attributes:
        out.write(
            """    if (is_secure_context) {
"""
        )
        indentation += "    "

    if "Experimental" in interface.extended_attributes:
        out.write(
            f"""{indentation}if (HTML::WindowOrWorkerGlobalScopeMixin::expose_experimental_interface(global_settings, "{interface.name}"sv)) {{
"""
        )
        indentation += "    "

    if "NavigatorCompatibilityMode" in interface.extended_attributes:
        mode = interface.extended_attributes["NavigatorCompatibilityMode"]
        out.write(
            f"""{indentation}if (ResourceLoader::navigator_compatibility_mode() == NavigatorCompatibilityMode::{mode}) {{
"""
        )
        indentation += "    "

    write_constructor_accessor(interface.namespaced_name, interface.namespaced_name)

    if class_name == "Window":
        legacy_window_alias = interface.extended_attributes.get("LegacyWindowAlias")
        if legacy_window_alias:
            if legacy_window_alias.startswith("(") and legacy_window_alias.endswith(")"):
                aliases = [alias.strip() for alias in legacy_window_alias[1:-1].split(",")]
            else:
                aliases = [legacy_window_alias]

            for alias in aliases:
                write_constructor_accessor(alias, interface.namespaced_name)

    legacy_constructor = lookup_legacy_constructor(interface)
    if legacy_constructor is not None:
        write_constructor_accessor(legacy_constructor.name, legacy_constructor.name)

    if "NavigatorCompatibilityMode" in interface.extended_attributes:
        indentation = indentation[:-4]
        out.write(
            f"""{indentation}}}
"""
        )

    if "Experimental" in interface.extended_attributes:
        indentation = indentation[:-4]
        out.write(
            f"""{indentation}}}
"""
        )

    if "SecureContext" in interface.extended_attributes:
        indentation = indentation[:-4]
        out.write(
            f"""{indentation}}}
"""
        )


def write_namespace_global_accessor(out: TextIO, interface: Interface) -> None:
    out.write(
        f"""    global.define_intrinsic_accessor("{interface.name}"_utf16_fly_string, attr, [](auto& realm) -> JS::Value {{ return &{ensure_namespace(interface.namespace_class, interface.name)}; }});
"""
    )


def interface_inherits_from(
    interface: Interface, inherited_interface_name: str, interfaces_by_name: dict[str, Interface]
) -> bool:
    parent_name = interface.parent_name
    while parent_name:
        if parent_name == inherited_interface_name:
            return True
        parent = interfaces_by_name.get(parent_name)
        if parent is None:
            return False
        parent_name = parent.parent_name
    return False


def write_wrapper_factory_implementation(
    out: TextIO, interface_sets: InterfaceSets, context: GenerationContext
) -> None:
    # NB: The implementation of an interface implemented in Rust is not a Wrappable, so it never reaches the factory.
    interfaces = [
        interface
        for interface in interface_sets.intrinsics
        if wrapper_interface_needs_wrapper(interface) and not is_implemented_in_rust(interface)
    ]
    out.write(
        """#include <AK/Assertions.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/Realm.h>
#include <LibWeb/DOM/BindingsGlue.h>
#include <LibWeb/HTML/BindingsGlue.h>
#include <LibWeb/Bindings/PlatformObject.h>
#include <LibWeb/Bindings/Wrappable.h>
"""
    )

    for interface in interfaces:
        out.write(f"#include <LibWeb/Bindings/{interface.implemented_name}.h>\n")
        out.write(f"#include <{implementation_header_for_interface(interface)}>\n")

    out.write(
        """
namespace Web::Bindings {

using CreateWrapperFunction = GC::Ref<JS::HostObject> (*)(JS::Realm&, GC::Ref<Wrappable>);
using NodeWrapperCreators = Array<CreateWrapperFunction, DOM::node_class_id_count>;

// Makes the function that creates the wrapper of a node of the class Implementation the one for its class id, if
// Implementation is a class of nodes whose interface_name() is `interface_name`, so that the function is the one that
// the switch in create_wrapper_of_wrappable() would pick for such a node.
template<typename Implementation, InterfaceName interface_name, auto create_wrapper>
static constexpr void add_node_wrapper_creator(NodeWrapperCreators& creators)
{
    if constexpr (DOM::HasNodeClassId<Implementation> && requires { Implementation::s_interface_name; }) {
        if constexpr (Implementation::s_interface_name == interface_name) {
            creators[to_underlying(DOM::NodeClassTraits<Implementation>::id)] = [](JS::Realm& realm, GC::Ref<Wrappable> wrappable) {
                return create_wrapper(realm, GC::Ref { static_cast<Implementation&>(*wrappable) });
            };
        }
    }
}

// The function that creates the wrapper of a node, by the id of the node's class, or null for a class whose nodes the
// switch in create_wrapper_of_wrappable() handles.
static constexpr NodeWrapperCreators node_wrapper_creators = [] {
    NodeWrapperCreators creators {};
"""
    )

    for interface in interfaces:
        out.write(
            f"    add_node_wrapper_creator<{fully_qualified_name_for_interface(interface)}, InterfaceName::{interface.name}, &{create_wrapper_function_name(interface)}>(creators);\n"
        )

    out.write(
        """    return creators;
}();

// The interface and the host class of the wrappers of the nodes of a class, by class id, for a class whose wrappers are
// created with nothing beyond the shape that the realm keeps for the wrappers of the interface, once it keeps one. The
// entries of any other class are 0 and null.
// OPTIMIZATION: The Rust bindings then create the wrapper of such a node themselves, without a call into C++, see
//               create_wrapper() in Libraries/LibWeb/Bindings/Rust/src/bindings/wrapper.rs.
extern "C" WEB_API Array<u16, DOM::node_class_id_count> const web_bindings_node_wrapper_interface_names;
extern "C" WEB_API Array<JSHostClass const*, DOM::node_class_id_count> const web_bindings_node_wrapper_host_classes;

struct NodeWrapperClasses {
    Array<u16, DOM::node_class_id_count> interface_names {};
    Array<JSHostClass const*, DOM::node_class_id_count> host_classes {};
};

// Makes the interface and the host class of the wrappers of nodes of the class Implementation the ones for its class
// id, under the same condition as add_node_wrapper_creator().
template<typename Implementation, InterfaceName interface_name>
static constexpr void add_node_wrapper_class(NodeWrapperClasses& classes, JSHostClass const& host_class)
{
    if constexpr (DOM::HasNodeClassId<Implementation> && requires { Implementation::s_interface_name; }) {
        if constexpr (Implementation::s_interface_name == interface_name) {
            auto index = to_underlying(DOM::NodeClassTraits<Implementation>::id);
            classes.interface_names[index] = to_underlying(interface_name);
            classes.host_classes[index] = &host_class;
        }
    }
}

static constexpr NodeWrapperClasses node_wrapper_classes = [] {
    NodeWrapperClasses classes {};
"""
    )

    for interface in interfaces:
        if not wrapper_is_only_created_with_kept_shape(context, interface):
            continue
        out.write(
            f"    add_node_wrapper_class<{fully_qualified_name_for_interface(interface)}, InterfaceName::{interface.name}>(classes, {wrapper_host_class_name(interface)});\n"
        )

    out.write(
        """    return classes;
}();

constinit Array<u16, DOM::node_class_id_count> const web_bindings_node_wrapper_interface_names = node_wrapper_classes.interface_names;
constinit Array<JSHostClass const*, DOM::node_class_id_count> const web_bindings_node_wrapper_host_classes = node_wrapper_classes.host_classes;

static GC::Ref<JS::HostObject> create_wrapper_of_wrappable(JS::Realm& realm, GC::Ref<Wrappable> wrappable)
{
    // OPTIMIZATION: The id of a node's class gives the function that creates its wrapper without a virtual call.
    // NB: An object that is no node can keep an id of its own where a node keeps its class id, as a range does, which
    //     is past the class ids.
    if (auto index = to_underlying(wrappable->node_class_id()); index < node_wrapper_creators.size()) {
        if (auto create_wrapper = node_wrapper_creators[index])
            return create_wrapper(realm, wrappable);
    }

    switch (wrappable->interface_name()) {
"""
    )

    for interface in interfaces:
        out.write(
            f"""    case InterfaceName::{interface.name}:
        return {create_wrapper_function_name(interface)}(realm, GC::Ref {{ static_cast<{fully_qualified_name_for_interface(interface)}&>(*wrappable) }});
"""
        )

    out.write(
        """    default:
        VERIFY_NOT_REACHED();
    }
}

// A new wrapper of the wrappable in the realm, for the Rust bindings, which find the wrapper of a wrappable in the
// wrapper world of the realm, or create it here, see Libraries/LibWeb/Bindings/Rust/src/bindings/wrapper.rs.
extern "C" JSObject* web_bindings_create_wrapper(void* realm, Wrappable* wrappable);
JSObject* web_bindings_create_wrapper(void* realm, Wrappable* wrappable)
{
    return JS::HostABI::object_to_abi(create_wrapper_of_wrappable(*static_cast<JS::Realm*>(realm), *wrappable).ptr());
}

}
"""
    )
