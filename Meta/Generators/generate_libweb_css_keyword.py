#!/usr/bin/env python3

# Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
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


def keyword_name(dashy_name: str) -> str:
    if dashy_name == "-infinity":
        return "NegativeInfinity"
    return title_casify(dashy_name)


def write_header_file(out: TextIO, keyword_data: list) -> None:
    underlying_type = underlying_type_for_enum(len(keyword_data))
    out.write(f"""
#pragma once

#include <AK/Traits.h>
#include <AK/StringView.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16View.h>
#include <LibWeb/Export.h>

namespace Web::CSS {{

enum class Keyword : {underlying_type} {{
    Invalid,
""")

    for name in keyword_data:
        out.write(f"""
    {keyword_name(name)},
""")

    out.write(f"""
}};

// Invalid plus every generated keyword.
static constexpr size_t number_of_keywords = {len(keyword_data) + 1};
""")

    out.write("}\n")


def main():
    parser = argparse.ArgumentParser(description="Generate CSS Keyword", add_help=False)
    parser.add_argument("--help", action="help", help="Show this help message and exit")
    parser.add_argument("-h", "--header", required=True, help="Path to the Keyword header file to generate")
    parser.add_argument("-j", "--json", required=True, help="Path to the JSON file to read from")
    args = parser.parse_args()

    with open(args.json, "r", encoding="utf-8") as input_file:
        keyword_data = json.load(input_file)

    with open(args.header, "w", encoding="utf-8") as output_file:
        write_header_file(output_file, keyword_data)


if __name__ == "__main__":
    main()
