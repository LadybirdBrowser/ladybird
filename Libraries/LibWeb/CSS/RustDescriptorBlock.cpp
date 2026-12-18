/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Parser/RustSyntaxParsing.h>
#include <LibWeb/CSS/RustDescriptorBlock.h>
#include <LibWeb/CSS/StyleValues/StyleValue.h>

namespace Web::CSS {

using namespace Parser::ValueParserFFI;

RustDescriptorBlock::RustDescriptorBlock(FfiDescriptorBlock* block)
    : m_block(block)
{
    VERIFY(m_block);
}

RustDescriptorBlock::~RustDescriptorBlock()
{
    rust_descriptor_block_destroy(m_block);
}

RustDescriptorBlock::RustDescriptorBlock(RustDescriptorBlock&& other)
    : m_block(exchange(other.m_block, nullptr))
{
}

RustDescriptorBlock& RustDescriptorBlock::operator=(RustDescriptorBlock&& other)
{
    RustDescriptorBlock moved(move(other));
    swap(m_block, moved.m_block);
    return *this;
}

RefPtr<StyleValue const> RustDescriptorBlock::descriptor(DescriptorID id) const
{
    // Only custom descriptors need a name for lookup.
    VERIFY(id != DescriptorID::Custom);
    auto* value = rust_descriptor_block_get(m_block, to_underlying(id), {});
    if (!value)
        return nullptr;
    return StyleValue::adopt_rust_style_value_data(StyleValueFFI::rust_style_value_retain(value));
}

bool RustDescriptorBlock::set(DescriptorID id, StyleValue const& value)
{
    FfiDescriptor view { Parser::ffi_utf16_view(to_string(id)), to_underlying(id), value.rust_style_value_data() };
    return rust_descriptor_block_set(m_block, &view);
}

}
