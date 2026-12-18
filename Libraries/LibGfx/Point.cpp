/*
 * Copyright (c) 2020-2021, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <LibGfx/Point.h>

namespace Gfx {

template<>
ByteString IntPoint::to_byte_string() const
{
    return ByteString::formatted("[{},{}]", x(), y());
}

template<>
ByteString FloatPoint::to_byte_string() const
{
    return ByteString::formatted("[{},{}]", x(), y());
}

}

template class Gfx::Point<int>;
template class Gfx::Point<float>;
