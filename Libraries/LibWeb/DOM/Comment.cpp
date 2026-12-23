/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Comment.h>
#include <LibWeb/DOM/Document.h>

namespace Web::DOM {

#if ARCH(X86_64) && !defined(AK_OS_WINDOWS)
static_assert(sizeof(Comment) == 104);
#endif

static_assert(is_shell_of_rust_object<Comment, RustFFI::CommentObject>);

Comment::Comment(VtableProbe probe)
    : CharacterData(probe)
{
}

}
