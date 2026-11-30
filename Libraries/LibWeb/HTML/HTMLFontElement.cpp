/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/HTML/HTMLFontElement.h>
#include <LibWebCommon/Infra/CharacterTypes.h>

namespace Web::HTML {

HTMLFontElement::HTMLFontElement(DOM::VtableProbe probe)
    : HTMLElement(probe)
{
}

}
