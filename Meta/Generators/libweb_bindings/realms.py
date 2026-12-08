# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

from typing import Optional
from typing import Union

from Utils.webidl_parser import Attribute
from Utils.webidl_parser import Constructor
from Utils.webidl_parser import Interface
from Utils.webidl_parser import Operation


def cpp_steps_settings_object_realm(
    member: Union[Attribute, Operation, Constructor],
    *,
    interface: Interface,
    kind: str,
) -> Optional[str]:
    """The Rust expression of the realm whose settings object the C++ steps of a member receive, or None if they
    receive none.

    See Meta/Generators/libweb_bindings/REALM_POLICY.md. The steps of a member receive the settings object of the
    realm of the call if their implementation takes it, which [NeedsSettingsObject] says. The realm of the call is the
    realm of the context of the call, except for an instance member that is [NeedsCallerRealm], whose context has the
    realm of the object it runs on, and whose steps run in the current realm."""
    if "NeedsSettingsObject" not in member.extended_attributes:
        return None

    # NB: The context of a static operation, a constructor or a namespace member has the current realm.
    if (
        kind in ("getter", "setter", "operation")
        and not interface.is_namespace
        and "NeedsCallerRealm" in member.extended_attributes
    ):
        return 'cx.vm().current_realm().expect("a native function runs in a realm")'
    return "cx.realm()"
