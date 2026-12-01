/*
 * Copyright (c) 2023, Kenneth Myhra <kennethmyhra@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// NB: The steps of form submission that libweb_rust has C++ take, see Rust/src/html/form_submission.rs.
void fire_formdata_event(HTMLFormElement&, XHR::FormData&);
DOM::RustFFI::FaceSubmissionValue face_submission_value(HTMLElement const&, void* entry_list);
DOM::RustFFI::ChosenNavigable choose_a_navigable_for_form(HTMLFormElement&, DOM::Document& form_document, size_t form_target, void const* rust_url);
u64 plan_form_navigation(HTMLFormElement&, DOM::RustFFI::FormNavigation const&, HTMLElement& submitter);
GC::Ref<HTMLFormControlsCollection> create_form_controls_collection(HTMLFormElement&);

extern "C" {

// Defined in Bindings/Rust/src/html/form_submission.rs.
void web_html_register_entry_list_ops();
}

}
