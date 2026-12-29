/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Sam Atkins <atkinssj@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Assertions.h>
#include <AK/GenericShorthands.h>
#include <LibWeb/CSS/Enums.h>
#include <LibWeb/ComputedValuesRustFFI.h>

namespace Web::CSS {

class Display {
public:
    explicit Display(ComputedValuesFFI::FfiDisplay display)
        : m_value(display)
    {
    }

    bool is_internal() const { return m_value.tag == ComputedValuesFFI::DISPLAY_TAG_INTERNAL; }
    DisplayInternal internal() const
    {
        VERIFY(is_internal());
        return static_cast<DisplayInternal>(m_value.internal);
    }

    // https://drafts.csswg.org/css-ruby-1/#ruby-display
    bool is_internal_ruby() const { return is_internal() && first_is_one_of(internal(), DisplayInternal::RubyBase, DisplayInternal::RubyText, DisplayInternal::RubyBaseContainer, DisplayInternal::RubyTextContainer); }
    bool is_table_row() const { return is_internal() && internal() == DisplayInternal::TableRow; }
    bool is_table_cell() const { return is_internal() && internal() == DisplayInternal::TableCell; }
    bool is_table_caption() const { return is_internal() && internal() == DisplayInternal::TableCaption; }

    bool is_none() const { return is_box(DisplayBox::None); }
    bool is_contents() const { return is_box(DisplayBox::Contents); }

    bool is_block_outside() const { return is_outside(DisplayOutside::Block); }
    bool is_inline_outside() const { return is_outside(DisplayOutside::Inline) || is_internal_ruby(); }

    bool is_list_item() const { return is_outside_and_inside() && m_value.list_item; }

    // FIXME: Implement ruby layout. Until then a ruby container and the boxes inside it hold their contents as inline
    //        boxes do, so bases and annotations stay in the line, one after the other.
    bool is_flow_inside() const { return is_inside(DisplayInside::Flow) || is_inside(DisplayInside::Ruby) || is_internal_ruby(); }
    bool is_table_inside() const { return is_inside(DisplayInside::Table); }

private:
    bool is_box(DisplayBox box) const { return m_value.tag == ComputedValuesFFI::DISPLAY_TAG_BOX && m_value.box_value == to_underlying(box); }
    bool is_outside_and_inside() const { return m_value.tag == ComputedValuesFFI::DISPLAY_TAG_OUTSIDE_AND_INSIDE; }
    bool is_outside(DisplayOutside outside) const { return is_outside_and_inside() && m_value.outside == to_underlying(outside); }
    bool is_inside(DisplayInside inside) const { return is_outside_and_inside() && m_value.inside == to_underlying(inside); }

    ComputedValuesFFI::FfiDisplay m_value;
};

}
