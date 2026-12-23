/*
 * Copyright (c) 2021, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/ProcessingInstruction.h>

namespace Web::DOM {

static_assert(is_shell_of_rust_object<ProcessingInstruction, RustFFI::ProcessingInstructionObject>);

ProcessingInstruction::ProcessingInstruction(VtableProbe probe)
    : CharacterData(probe)
{
    static_assert(offsetof(ProcessingInstruction, m_processing_instruction_core) == offsetof(RustFFI::ProcessingInstructionObject, core));
}

}
