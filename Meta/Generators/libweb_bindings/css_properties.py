# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

"""The attributes that CSSStyleProperties has for the CSS properties, which are in no IDL file."""

import json
import re

from pathlib import Path
from typing import List
from typing import Tuple


def css_property_attributes(properties_file: Path) -> List[Tuple[str, str]]:
    """The name of each attribute with that of its CSS property, in the order in which the interface prototype object
    has them, https://drafts.csswg.org/cssom/#cssstyleproperties"""
    attributes = []
    for name in sorted(json.loads(properties_file.read_text(encoding="utf-8"))):
        # https://drafts.csswg.org/cssom/#css-property-to-idl-attribute
        attribute = re.sub("-+(.?)", lambda match: match.group(1).upper(), name)
        # https://drafts.csswg.org/cssom/#dom-cssstyleproperties-camel_cased_attribute
        attributes.append((attribute, name))
        # https://drafts.csswg.org/cssom/#dom-cssstyleproperties-webkit_cased_attribute
        if name.startswith("-webkit-"):
            attributes.append((attribute[0].lower() + attribute[1:], name))
        # https://drafts.csswg.org/cssom/#dom-cssstyleproperties-dashed_attribute
        if "-" in name:
            attributes.append((name, name))
    return attributes
