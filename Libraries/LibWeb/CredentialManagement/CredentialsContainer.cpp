/*
 * Copyright (c) 2025, Altomani Gianluca <altomanigianluca@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CredentialManagement/CredentialsContainer.h>

namespace Web::CredentialManagement {

extern "C" {
CredentialsContainer* web_rust_credentials_container_create();
}

GC::Ref<CredentialsContainer> CredentialsContainer::create()
{
    return *web_rust_credentials_container_create();
}

}
