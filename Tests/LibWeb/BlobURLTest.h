/*
 * Copyright (c) 2027-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Assertions.h>
#include <AK/Types.h>

#if !defined(AK_OS_WINDOWS)
#    include <fcntl.h>
#    include <sys/resource.h>
#endif

namespace Test {

constexpr size_t blob_url_shared_size = 64 * KiB;

#if !defined(AK_OS_WINDOWS)
inline size_t open_descriptor_count()
{
    size_t count = 0;
    rlimit limit {};
    VERIFY(getrlimit(RLIMIT_NOFILE, &limit) == 0);
    for (int fd = 0; static_cast<rlim_t>(fd) < limit.rlim_cur; ++fd) {
        if (fcntl(fd, F_GETFD) >= 0)
            ++count;
    }
    return count;
}
#endif

}
