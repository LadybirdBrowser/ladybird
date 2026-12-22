/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/RefCounted.h>
#include <AK/Utf16String.h>
#include <AK/WeakPtr.h>
#include <AK/Weakable.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace WebView {

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#window
class WEBVIEW_API CanonicalWindow final
    : public RefCounted<CanonicalWindow>
    , public Weakable<CanonicalWindow> {
public:
    static NonnullRefPtr<CanonicalWindow> create(NonnullRefPtr<CanonicalSimilarOriginWindowAgent>);

    ~CanonicalWindow();

    // NB: The agent of the Window's realm.
    CanonicalSimilarOriginWindowAgent& agent() const { return m_agent; }

    CanonicalEnvironmentSettingsObject const& relevant_settings_object() const;
    void set_up_a_window_environment_settings_object(Optional<Web::HTML::EnvironmentId> id, URL::URL top_level_creation_url);

    bool has_associated_document() const { return m_associated_document; }
    CanonicalDocument const& associated_document() const;
    void set_associated_document(Badge<CanonicalDocument>, CanonicalDocument&);

    CanonicalNavigable* navigable() const;

    // https://html.spec.whatwg.org/multipage/interaction.html#sticky-activation
    bool has_sticky_activation() const { return m_has_sticky_activation; }
    void set_has_sticky_activation(bool value) { m_has_sticky_activation = value; }

private:
    explicit CanonicalWindow(NonnullRefPtr<CanonicalSimilarOriginWindowAgent>);

    NonnullRefPtr<CanonicalSimilarOriginWindowAgent> m_agent;
    OwnPtr<CanonicalEnvironmentSettingsObject> m_relevant_settings_object;
    WeakPtr<CanonicalDocument> m_associated_document;

    // https://html.spec.whatwg.org/multipage/interaction.html#has-sticky-activation
    bool m_has_sticky_activation { false };
};

}
