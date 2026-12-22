#!/usr/bin/env python3

# Copyright (c) 2022-2026, Sam Atkins <sam@ladybird.org>
# Copyright (c) 2024, Luke Wilde <luke@ladybird.org>
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import json
import sys

from pathlib import Path
from typing import TextIO

sys.path.append(str(Path(__file__).resolve().parent.parent))

from Utils.utils import title_casify
from Utils.utils import underlying_type_for_enum


def is_legacy_alias(descriptor: dict) -> bool:
    return "legacy-alias-for" in descriptor


def collect_all_descriptors(at_rules_data: dict) -> list:
    names = set()
    for at_rule in at_rules_data.values():
        for descriptor_name, descriptor in at_rule.get("descriptors", {}).items():
            if is_legacy_alias(descriptor):
                continue
            names.add(descriptor_name)
    return sorted(names)


def write_header_file(out: TextIO, at_rules_data: dict, all_descriptors: list) -> None:
    at_rule_count = len(at_rules_data)
    at_rule_id_underlying_type = underlying_type_for_enum(at_rule_count)
    descriptor_id_underlying_type = underlying_type_for_enum(len(all_descriptors))

    out.write(f"""
#pragma once

#include <AK/Utf16FlyString.h>
#include <AK/Types.h>
#include <LibWeb/Forward.h>

namespace Web::CSS {{

enum class AtRuleID : {at_rule_id_underlying_type} {{
""")

    for at_rule_name in at_rules_data:
        out.write(f"    {title_casify(at_rule_name)},\n")

    out.write(f"""
}};

enum class DescriptorID : {descriptor_id_underlying_type} {{
""")
    for descriptor_name in all_descriptors:
        out.write(f"    {title_casify(descriptor_name)},\n")

    out.write("""
    Custom,
};

Utf16FlyString const& to_string(DescriptorID);


}
""")


def write_implementation_file(out: TextIO, all_descriptors: list) -> None:
    out.write("""
#include <LibWeb/CSS/DescriptorID.h>

namespace Web::CSS {

Utf16FlyString const& to_string(DescriptorID descriptor_id)
{
    switch (descriptor_id) {
""")

    for descriptor_name in all_descriptors:
        out.write(f"""
    case DescriptorID::{title_casify(descriptor_name)}: {{
        static Utf16FlyString const& name = *new Utf16FlyString("{descriptor_name}"_utf16_fly_string);
        return name;
    }}
""")

    out.write("""
    case DescriptorID::Custom:
        VERIFY_NOT_REACHED();
    }
    VERIFY_NOT_REACHED();
}

}
""")


def main():
    parser = argparse.ArgumentParser(description="Generate CSS DescriptorID", add_help=False)
    parser.add_argument("--help", action="help", help="Show this help message and exit")
    parser.add_argument("-h", "--header", required=True, help="Path to the DescriptorID header file to generate")
    parser.add_argument(
        "-c",
        "--implementation",
        required=True,
        help="Path to the DescriptorID implementation file to generate",
    )
    parser.add_argument("-j", "--json", required=True, help="Path to the JSON file to read from")
    args = parser.parse_args()

    with open(args.json, "r", encoding="utf-8") as input_file:
        at_rules_data = json.load(input_file)

    all_descriptors = collect_all_descriptors(at_rules_data)

    with open(args.header, "w", encoding="utf-8") as output_file:
        write_header_file(output_file, at_rules_data, all_descriptors)

    with open(args.implementation, "w", encoding="utf-8") as output_file:
        write_implementation_file(output_file, all_descriptors)


if __name__ == "__main__":
    main()
