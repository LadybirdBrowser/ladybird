/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/MediaCapture/BlackVideoSource.h>
#include <LibWeb/MediaClient/RemoteLivePictureSource.h>

namespace Web::MediaCapture {

NonnullRefPtr<BlackVideoSource> BlackVideoSource::create(Gfx::IntSize size)
{
    return adopt_ref(*new BlackVideoSource(size));
}

BlackVideoSource::BlackVideoSource(Gfx::IntSize size)
    : m_size(size)
{
}

BlackVideoSource::~BlackVideoSource() = default;

void BlackVideoSource::did_create_remote_source(MediaClient::RemoteLivePictureSource& source)
{
    source.add_black_picture(m_size);
}

}
