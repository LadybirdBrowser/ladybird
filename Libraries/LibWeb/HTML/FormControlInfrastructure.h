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
u64 plan_form_navigation(HTMLFormElement&, DOM::RustFFI::FormNavigation const&, HTMLElement& submitter);

}
