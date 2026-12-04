/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentType.h>

namespace Web::DOM {

static_assert(is_shell_of_rust_object<DocumentType, RustFFI::DocumentTypeObject>);

GC::Ref<DocumentType> DocumentType::create(Document& document)
{
    return static_cast<DocumentType&>(*RustFFI::rust_dom_create_document_type(&document));
}

DocumentType::DocumentType(VtableProbe probe)
    : Node(probe)
{
    static_assert(offsetof(DocumentType, m_document_type_core) == offsetof(RustFFI::DocumentTypeObject, core));
}

}
