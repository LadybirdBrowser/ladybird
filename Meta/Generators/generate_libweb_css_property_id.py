#!/usr/bin/env python3

# Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
# Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import copy
import json
import sys

from pathlib import Path
from typing import TextIO

sys.path.append(str(Path(__file__).resolve().parent.parent))

from Utils.utils import title_casify
from Utils.utils import underlying_type_for_enum
from Utils.utils import write_case_insensitive_ascii_string_to_enum_lookup


def is_legacy_alias(prop: dict) -> bool:
    return "legacy-alias-for" in prop


def verify_alphabetical(data: dict, path: str) -> None:
    most_recent_name = ""
    for name in data:
        if name < most_recent_name:
            print(
                f"`{name}` is in the wrong position in `{path}`. Please keep this list alphabetical!", file=sys.stderr
            )
            sys.exit(1)
        most_recent_name = name


def replace_logical_aliases(properties: dict, logical_property_groups: dict) -> None:
    # Grab the first physical property in each logical group, to use as the template
    first_physical_property_in_logical_group = {}
    for group_name, group in logical_property_groups.items():
        physical = group["physical"]
        if not physical:
            raise ValueError(f"No physical properties in group {group_name}")
        first_physical_property_in_logical_group[group_name] = next(iter(physical.values()))

    logical_aliases = {}
    for name, value in properties.items():
        logical_alias_for = value.get("logical-alias-for")
        if logical_alias_for is not None:
            group_name = logical_alias_for.get("group")
            if group_name is None:
                print(f"Logical alias '{name}' is missing its group", file=sys.stderr)
                sys.exit(1)
            physical_property_name = first_physical_property_in_logical_group.get(group_name)
            if physical_property_name is None:
                print(f"Logical property group '{group_name}' not found! (Property: '{name}')", file=sys.stderr)
                sys.exit(1)
            logical_aliases[name] = physical_property_name

    for name, alias in logical_aliases.items():
        if alias not in properties:
            print(f"No property '{alias}' found for logical alias '{name}'", file=sys.stderr)
            sys.exit(1)
        alias_object = copy.deepcopy(properties[alias])
        # Copy over anything the logical property overrides
        for key, val in properties[name].items():
            alias_object[key] = val
        # Quirks don't carry across to logical aliases
        alias_object.pop("quirks", None)
        properties[name] = alias_object


def populate_all_property_longhands(properties: dict) -> None:
    all_entry = properties.get("all")
    if all_entry is None:
        raise ValueError("Missing 'all' property")

    for name, value in properties.items():
        if "longhands" in value or "legacy-alias-for" in value or name == "direction" or name == "unicode-bidi":
            continue
        all_entry["longhands"].append(name)


def property_ids_in_enum_order(properties: dict) -> tuple[list, list, list]:
    shorthand_property_ids = []
    inherited_longhand_property_ids = []
    noninherited_longhand_property_ids = []

    for name, value in properties.items():
        # Legacy aliases don't get a PropertyID
        if is_legacy_alias(value):
            continue
        inherited = value.get("inherited")
        if "longhands" in value:
            if inherited is not None:
                print(f"Property '{name}' with longhands cannot specify 'inherited'", file=sys.stderr)
                sys.exit(1)
            shorthand_property_ids.append(name)
        else:
            if inherited is None:
                print(f"Property '{name}' is missing 'inherited'", file=sys.stderr)
                sys.exit(1)
            if inherited:
                inherited_longhand_property_ids.append(name)
            else:
                noninherited_longhand_property_ids.append(name)

    return shorthand_property_ids, inherited_longhand_property_ids, noninherited_longhand_property_ids


# NB: The property list lives in LibWebCommon so that processes which do not link LibWeb can name properties.
def write_property_list_header_file(out: TextIO) -> None:
    out.write("""
#pragma once

#include <AK/Span.h>
#include <AK/StringView.h>
#include <LibWebCommon/Export.h>

namespace Web::CSS {

struct PropertyListEntry {
    StringView name;
    // Whether any longhand is, for a shorthand.
    bool is_inherited { false };
};

// Every property that has a PropertyID, in PropertyID order.
WEBCOMMON_API ReadonlySpan<PropertyListEntry> property_list();

}
""")


def write_property_list_implementation_file(out: TextIO, properties: dict) -> None:
    shorthand_property_ids, inherited_longhand_property_ids, noninherited_longhand_property_ids = (
        property_ids_in_enum_order(properties)
    )

    out.write("""
#include <LibWebCommon/CSS/PropertyList.h>

namespace Web::CSS {

static constexpr PropertyListEntry s_property_list[] = {
""")

    inherited_longhands = set(inherited_longhand_property_ids)

    def is_inherited(name: str) -> bool:
        return name in inherited_longhands or any(
            is_inherited(longhand) for longhand in properties[name].get("longhands", [])
        )

    for ids in (shorthand_property_ids, inherited_longhand_property_ids, noninherited_longhand_property_ids):
        out.writelines(f'    {{ "{name}"sv, {"true" if is_inherited(name) else "false"} }},\n' for name in ids)

    out.write("""};

ReadonlySpan<PropertyListEntry> property_list()
{
    return s_property_list;
}

}
""")


def write_header_file(out: TextIO, properties: dict) -> None:
    property_id_underlying_type = underlying_type_for_enum(len(properties))

    out.write(f"""
#pragma once

#include <AK/Utf16FlyString.h>
#include <AK/Utf16View.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::CSS {{

enum class PropertyID : {property_id_underlying_type} {{
    Custom,
""")

    shorthand_property_ids, inherited_longhand_property_ids, noninherited_longhand_property_ids = (
        property_ids_in_enum_order(properties)
    )

    first_property_id = shorthand_property_ids[0]
    last_property_id = noninherited_longhand_property_ids[-1]
    first_longhand_property_id = inherited_longhand_property_ids[0]
    last_longhand_property_id = noninherited_longhand_property_ids[-1]
    first_inherited_property_id = inherited_longhand_property_ids[0]
    last_inherited_property_id = inherited_longhand_property_ids[-1]

    for ids in (shorthand_property_ids, inherited_longhand_property_ids, noninherited_longhand_property_ids):
        out.writelines(
            f"""
        {title_casify(name)},
"""
            for name in ids
        )

    out.write(f"""
}};

WEB_API Optional<PropertyID> property_id_from_string(StringView);
WEB_API Optional<PropertyID> property_id_from_string(Utf16View);
[[nodiscard]] WEB_API Utf16FlyString const& string_from_property_id(PropertyID);

constexpr PropertyID first_property_id = PropertyID::{title_casify(first_property_id)};
constexpr PropertyID last_property_id = PropertyID::{title_casify(last_property_id)};
constexpr PropertyID first_inherited_property_id = PropertyID::{title_casify(first_inherited_property_id)};
constexpr PropertyID last_inherited_property_id = PropertyID::{title_casify(last_inherited_property_id)};
constexpr PropertyID first_longhand_property_id = PropertyID::{title_casify(first_longhand_property_id)};
constexpr PropertyID last_longhand_property_id = PropertyID::{title_casify(last_longhand_property_id)};
""")

    out.write("""
} // namespace Web::CSS

namespace AK {

template<>
struct Formatter<Web::CSS::PropertyID> : Formatter<Utf16FlyString> {
    ErrorOr<void> format(FormatBuilder& builder, Web::CSS::PropertyID const& property_id)
    {
        return Formatter<Utf16FlyString>::format(builder, Web::CSS::string_from_property_id(property_id));
    }
};
} // namespace AK
""")


def write_implementation_file(out: TextIO, properties: dict) -> None:
    out.write("""
#include <AK/Assertions.h>
#include <AK/CharacterTypes.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/CSS/PropertyName.h>
#include <LibWebCommon/Infra/Strings.h>

namespace Web::CSS {
""")

    property_ids_by_name = {}
    for name, value in properties.items():
        legacy_alias_for = value.get("legacy-alias-for")
        target = title_casify(legacy_alias_for) if legacy_alias_for is not None else title_casify(name)
        property_ids_by_name[name] = f"PropertyID::{target}"
    write_case_insensitive_ascii_string_to_enum_lookup(
        out, "property_id_from_string_impl", "PropertyID", property_ids_by_name
    )

    out.write("""

Optional<PropertyID> property_id_from_string(StringView string)
{
    if (is_a_custom_property_name_string(string))
        return PropertyID::Custom;

    return property_id_from_string_impl(string);
}

Optional<PropertyID> property_id_from_string(Utf16View string)
{
    if (is_a_custom_property_name_string(string))
        return PropertyID::Custom;

    return property_id_from_string_impl(string);
}

Utf16FlyString const& string_from_property_id(PropertyID property_id) {
    switch (property_id) {
""")

    for name, value in properties.items():
        if is_legacy_alias(value):
            continue
        out.write(f"""
    case PropertyID::{title_casify(name)}: {{
        static Utf16FlyString const& name = *new Utf16FlyString("{name}"_utf16_fly_string);
        return name;
    }}
""")

    out.write("""
    default: {
        static Utf16FlyString const& invalid_property_id_string = *new Utf16FlyString("(invalid CSS::PropertyID)"_utf16_fly_string);
        return invalid_property_id_string;
    }
    }
}

} // namespace Web::CSS
""")


def main():
    parser = argparse.ArgumentParser(description="Generate CSS PropertyID", add_help=False)
    parser.add_argument("--help", action="help", help="Show this help message and exit")
    parser.add_argument("-h", "--header", required=True, help="Path to the PropertyID header file to generate")
    parser.add_argument(
        "-c", "--implementation", required=True, help="Path to the PropertyID implementation file to generate"
    )
    parser.add_argument("-j", "--properties-json", required=True, help="Path to the properties JSON file to read from")
    parser.add_argument("-e", "--enums-json", required=True, help="Path to the enums JSON file to read from")
    parser.add_argument(
        "-g", "--groups-json", required=True, help="Path to the logical property groups JSON file to read from"
    )
    parser.add_argument(
        "--property-list", action="store_true", help="Generate the LibWebCommon property list instead of PropertyID"
    )
    args = parser.parse_args()

    with open(args.properties_json, "r", encoding="utf-8") as f:
        properties = json.load(f)
    with open(args.enums_json, "r", encoding="utf-8") as f:
        enums = json.load(f)
    with open(args.groups_json, "r", encoding="utf-8") as f:
        logical_property_groups = json.load(f)

    verify_alphabetical(properties, args.properties_json)
    verify_alphabetical(logical_property_groups, args.groups_json)
    verify_alphabetical(enums, args.enums_json)

    replace_logical_aliases(properties, logical_property_groups)
    populate_all_property_longhands(properties)

    if args.property_list:
        with open(args.header, "w", encoding="utf-8") as f:
            write_property_list_header_file(f)
        with open(args.implementation, "w", encoding="utf-8") as f:
            write_property_list_implementation_file(f, properties)
        return

    with open(args.header, "w", encoding="utf-8") as f:
        write_header_file(f, properties)

    with open(args.implementation, "w", encoding="utf-8") as f:
        write_implementation_file(f, properties)


if __name__ == "__main__":
    main()
