/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/MediaCapture/VideoPictureSource.h>

namespace Web::MediaCapture {

// Black pictures for a sender whose track gives none.
class BlackVideoSource final : public VideoPictureSource {
public:
    static NonnullRefPtr<BlackVideoSource> create(Gfx::IntSize);
    virtual ~BlackVideoSource() override;

    virtual Optional<Gfx::IntSize> picture_size() const override { return m_size; }

private:
    explicit BlackVideoSource(Gfx::IntSize);

    virtual void did_create_remote_source(MediaClient::RemoteLivePictureSource&) override;

    Gfx::IntSize const m_size;
};

}
