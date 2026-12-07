# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause


from typing import TextIO

from Generators.libweb_bindings.attributes import define_the_regular_attributes
from Generators.libweb_bindings.attributes import define_the_unforgeable_attributes
from Generators.libweb_bindings.constants import define_the_constants
from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.includes import GeneratedIncludes
from Generators.libweb_bindings.intrinsic_objects import ensure_prototype
from Generators.libweb_bindings.operations import define_the_regular_operations
from Generators.libweb_bindings.operations import define_the_stringifier
from Generators.libweb_bindings.rust_event_handlers import DEFINE_EVENT_HANDLER_ATTRIBUTE_DECLARATION
from Generators.libweb_bindings.rust_event_handlers import is_event_handler_in_rust
from Utils.webidl_parser import Interface


def global_mixin_header_is_provided_by_bindings(interface: Interface) -> bool:
    return interface.name in (
        "AudioWorkletGlobalScope",
        "DedicatedWorkerGlobalScope",
        "ServiceWorkerGlobalScope",
        "SharedWorkerGlobalScope",
        "Window",
    )


def write_global_mixin_declaration(out: TextIO, context: GenerationContext, interface: Interface) -> None:
    out.write(
        f"""class {interface.name}GlobalMixin {{
public:
    void initialize(JS::Realm&, JS::Object&);
    void define_unforgeable_attributes(JS::Realm&, JS::Object&);
    {interface.name}GlobalMixin();
    virtual ~{interface.name}GlobalMixin();
}};

"""
    )


def write_global_mixin_header(
    out: TextIO, context: GenerationContext, includes: GeneratedIncludes, interface: Interface
) -> None:
    includes.add("LibJS/Runtime/Object.h")
    write_global_mixin_declaration(out, context, interface)


def write_global_mixin_implementation(
    out: TextIO, context: GenerationContext, includes: GeneratedIncludes, interface: Interface
) -> None:
    if "Global" not in interface.extended_attributes:
        return

    includes.add("LibWeb/Bindings/Intrinsics.h")

    if any(is_event_handler_in_rust(interface, attribute, context) for attribute in interface.regular_attributes):
        out.write(DEFINE_EVENT_HANDLER_ATTRIBUTE_DECLARATION)

    out.write(
        f"""{interface.name}GlobalMixin::{interface.name}GlobalMixin() = default;
{interface.name}GlobalMixin::~{interface.name}GlobalMixin() = default;

void {interface.name}GlobalMixin::initialize(JS::Realm& realm, [[maybe_unused]] JS::Object& object)
{{
    [[maybe_unused]] auto& vm = realm.vm();
    [[maybe_unused]] u8 default_attributes = JS::Attribute::Enumerable | JS::Attribute::Configurable | JS::Attribute::Writable;

    object.set_prototype(&{ensure_prototype(interface.prototype_class, interface.namespaced_name)});
"""
    )
    define_the_regular_attributes(out, includes, context, interface)
    define_the_regular_operations(out, includes, interface)
    define_the_stringifier(out, includes, interface)
    define_the_constants(out, context, includes, interface)
    out.write(
        f"""}}

void {interface.name}GlobalMixin::define_unforgeable_attributes(JS::Realm& realm, [[maybe_unused]] JS::Object& object)
{{
    [[maybe_unused]] auto& vm = realm.vm();
    [[maybe_unused]] u8 default_attributes = JS::Attribute::Enumerable;
"""
    )
    define_the_unforgeable_attributes(out, includes, context, interface)
    define_the_regular_operations(out, includes, interface, unforgeable=True)
    define_the_stringifier(out, includes, interface, unforgeable=True)
    out.write(
        """}

"""
    )
