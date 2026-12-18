#!/usr/bin/env python3

# Copyright (c) 2025-2026, Sam Atkins <sam@ladybird.org>
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import sys

from pathlib import Path
from typing import TextIO

sys.path.append(str(Path(__file__).resolve().parent.parent))

from Utils.css_dimensions import get_css_dimensions
from Utils.css_dimensions import load_css_dimensions
from Utils.utils import title_casify
from Utils.utils import underlying_type_for_enum


def canonical_unit_name(units: dict) -> str:
    for unit_name, unit in units.items():
        if unit.get("is-canonical-unit") is True:
            return unit_name
    raise ValueError("No canonical unit found")


def write_header_file(out: TextIO, length_units: dict) -> None:
    out.write(f"""
#pragma once

#include <AK/Utf16FlyString.h>
#include <LibWeb/Export.h>

namespace Web::CSS {{

enum class LengthUnit : {underlying_type_for_enum(len(length_units))} {{
""")
    for unit_name in length_units:
        out.write(f"    {title_casify(unit_name)},\n")

    out.write("""
};

Utf16FlyString to_string(LengthUnit);
WEB_API double ratio_between_units(LengthUnit, LengthUnit);
WEB_API bool is_absolute(LengthUnit);
WEB_API bool is_font_relative(LengthUnit);
WEB_API bool is_container_relative(LengthUnit);
WEB_API bool is_viewport_relative(LengthUnit);

}
""")


def write_implementation_file(out: TextIO, length_units: dict) -> None:
    canonical = title_casify(canonical_unit_name(length_units))
    out.write("""
#include <LibWeb/CSS/Units.h>

namespace Web::CSS {

Utf16FlyString to_string(LengthUnit value)
{
    switch (value) {""")
    for unit_name in length_units:
        out.write(f"""
    case LengthUnit::{title_casify(unit_name)}:
        return "{unit_name}"_utf16_fly_string;""")

    out.write("""
    default:
        VERIFY_NOT_REACHED();
    }
}

double ratio_between_units(LengthUnit from, LengthUnit to)
{
    if (from == to)
        return 1;

    auto ratio_to_canonical_unit = [](LengthUnit unit) -> double {
        switch (unit) {
""")
    for unit_name, unit in length_units.items():
        if "relative-to" in unit:
            continue
        ratio = unit.get("number-of-canonical-unit", 1)
        out.write(f"""
        case LengthUnit::{title_casify(unit_name)}:
            return {ratio};
""")

    out.write(f"""
        default:
            VERIFY_NOT_REACHED();
        }}
    }};

    if (to == LengthUnit::{canonical})
        return ratio_to_canonical_unit(from);
    return ratio_to_canonical_unit(from) / ratio_to_canonical_unit(to);
}}

""")
    out.write("""bool is_absolute(LengthUnit unit)
{
    switch (unit) {
""")
    for unit_name, unit in length_units.items():
        if "relative-to" in unit:
            continue
        out.write(f"    case LengthUnit::{title_casify(unit_name)}:\n")
    out.write("""
        return true;
    default:
        return false;
    }
}

bool is_font_relative(LengthUnit unit)
{
    switch (unit) {
""")
    for unit_name, unit in length_units.items():
        if unit.get("relative-to") != "font":
            continue
        out.write(f"    case LengthUnit::{title_casify(unit_name)}:\n")
    out.write("""
        return true;
    default:
        return false;
    }
}

bool is_container_relative(LengthUnit unit)
{
    switch (unit) {
""")
    for unit_name, unit in length_units.items():
        if unit.get("relative-to") != "container":
            continue
        out.write(f"    case LengthUnit::{title_casify(unit_name)}:\n")
    out.write("""
        return true;
    default:
        return false;
    }
}

bool is_viewport_relative(LengthUnit unit)
{
    switch (unit) {
""")
    for unit_name, unit in length_units.items():
        if unit.get("relative-to") != "viewport":
            continue
        out.write(f"    case LengthUnit::{title_casify(unit_name)}:\n")
    out.write("""
        return true;
    default:
        return false;
    }
}

}
""")


def main():
    parser = argparse.ArgumentParser(description="Generate CSS Units", add_help=False)
    parser.add_argument("--help", action="help", help="Show this help message and exit")
    parser.add_argument("-h", "--header", required=True, help="Path to the Units header file to generate")
    parser.add_argument(
        "-c", "--implementation", required=True, help="Path to the Units implementation file to generate"
    )
    parser.add_argument("-j", "--json", required=True, help="Path to the JSON file to read from")
    args = parser.parse_args()

    load_css_dimensions(args.json)
    length_units = get_css_dimensions()["length"]

    with open(args.header, "w", encoding="utf-8") as output_file:
        write_header_file(output_file, length_units)

    with open(args.implementation, "w", encoding="utf-8") as output_file:
        write_implementation_file(output_file, length_units)


if __name__ == "__main__":
    main()
