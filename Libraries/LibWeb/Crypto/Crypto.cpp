/*
 * Copyright (c) 2021, Idan Horowitz <idan.horowitz@serenityos.org>
 * Copyright (c) 2022, stelar7 <dudedbz@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Random.h>
#include <LibWeb/Crypto/Crypto.h>

namespace Web::Crypto {

String generate_random_uuid()
{
    return AK::generate_random_uuid();
}

}
