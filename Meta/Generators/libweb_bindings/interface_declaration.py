# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause


from typing import TextIO

from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.includes import GeneratedIncludes
from Generators.libweb_bindings.rust_types import without_rust_bindings
from Utils.webidl_parser import Interface


def write_declaration(
    out: TextIO, includes: GeneratedIncludes, context: GenerationContext, interface: Interface
) -> None:
    # NB: The Rust bindings create the wrappers of every interface, with the host classes that they define, see
    #     Meta/Generators/libweb_bindings/rust_interface_objects.py.
    if interface.is_namespace and not interface.is_callback_interface:
        raise without_rust_bindings(interface, "its members, as a namespace,")
