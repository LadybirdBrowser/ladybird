/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

namespace Gfx {

// The fonts made last stay alive for a while in case they are asked for again. This lets go of those that nothing else
// holds, and thereby of the data of web fonts that no page uses any more.
void release_recent_fonts();

}
