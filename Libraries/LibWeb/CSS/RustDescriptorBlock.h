/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <AK/RefPtr.h>
#include <LibWeb/CSS/DescriptorID.h>
#include <LibWeb/Export.h>
#include <LibWeb/ValueParserRustFFI.h>

namespace Web::CSS {

class WEB_API RustDescriptorBlock {
    AK_MAKE_NONCOPYABLE(RustDescriptorBlock);

public:
    explicit RustDescriptorBlock(Parser::ValueParserFFI::FfiDescriptorBlock*);
    ~RustDescriptorBlock();
    RustDescriptorBlock(RustDescriptorBlock&&);
    RustDescriptorBlock& operator=(RustDescriptorBlock&&);
    RefPtr<StyleValue const> descriptor(DescriptorID) const;
    bool set(DescriptorID, StyleValue const&);
    auto* handle() const { return m_block; }

private:
    Parser::ValueParserFFI::FfiDescriptorBlock* m_block;
};

}
