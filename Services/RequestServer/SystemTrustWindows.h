/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Vector.h>

namespace RequestServer {

// The certificates that Windows trusts to vouch for a server, and the ones that it knows of the authorities between
// those and a server, each as it is encoded. They are read from the stores of the user, which hold what the machine
// trusts as well.
Vector<ByteBuffer> certificates_trusted_by_system();

}
