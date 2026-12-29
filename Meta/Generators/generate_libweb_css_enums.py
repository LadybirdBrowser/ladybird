#!/usr/bin/env python3

# Copyright (c) 2022-2026, Sam Atkins <sam@ladybird.org>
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


def write_header_file(out: TextIO, enums_data: dict) -> None:
    out.write("""
#pragma once

#include <AK/Optional.h>
#include <LibWeb/Forward.h>

namespace Web::CSS {
""")

    for name, value in enums_data.items():
        out.write(f"enum class {title_casify(name)} : {underlying_type_for_enum(len(value))} {{\n")
        for member_name in value:
            # Don't include aliases in the enum.
            if "=" in member_name:
                continue
            out.write(f"    {title_casify(member_name)},\n")

        out.write("};\n")
        out.write("\n")

    out.write("}\n")


def main():
    parser = argparse.ArgumentParser(description="Generate CSS Enums", add_help=False)
    parser.add_argument("--help", action="help", help="Show this help message and exit")
    parser.add_argument("-h", "--header", required=True, help="Path to the Enums header file to generate")
    parser.add_argument("-j", "--json", required=True, help="Path to the JSON file to read from")
    args = parser.parse_args()

    with open(args.json, "r", encoding="utf-8") as input_file:
        enums_data = json.load(input_file)

    with open(args.header, "w", encoding="utf-8") as output_file:
        write_header_file(output_file, enums_data)


if __name__ == "__main__":
    main()
