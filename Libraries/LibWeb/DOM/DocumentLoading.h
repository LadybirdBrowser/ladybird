/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/UserNavigationInvolvement.h>
#include <LibWebCommon/HTML/DocumentLoading.h>

namespace Web {

enum class XMLScriptingSupport : u8;

StringView determine_xml_encoding(ReadonlyBytes, Optional<StringView> content_encoding);
bool build_xml_document(DOM::Document& document, ByteBuffer const& data, Optional<StringView> content_encoding, XMLScriptingSupport);
GC::Ref<HTML::PendingDocument> load_document(GC::Ref<HTML::NavigationParams> navigation_params, HTML::DocumentLoadingAlgorithm algorithm, MimeSniff::MimeType const& type);
bool can_load_document_with_type(MimeSniff::MimeType const&);

GC::Ref<HTML::PendingDocument> load_pdf_viewer(GC::Ref<HTML::NavigationParams>, GC::Ref<Fetch::Infrastructure::ResponseView>);

}
