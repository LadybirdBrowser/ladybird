/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Tobias Christiansen <tobyase@serenityos.org>
 * Copyright (c) 2021-2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2022-2023, MacDue <macdue@dueutil.tech>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibGC/Cell.h>
#include <LibGC/Weak.h>
#include <LibGfx/Forward.h>
#include <LibURL/URL.h>
#include <LibWeb/CSS/StyleValues/AbstractImageStyleValue.h>
#include <LibWeb/CSS/URL.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/DecodedImageData.h>

namespace Web::CSS {

class ImageStyleValue final
    : public AbstractImageStyleValue
    , public Weakable<ImageStyleValue> {

    using Base = AbstractImageStyleValue;

public:
    // What shows the image: a client registers with the CSS image resource of the image's document that names the
    // image, see Bindings/Rust/src/css/image_resources.rs, and with the image's decoded data once it loads, until it
    // goes.
    // What shows the image: a client registers with the CSS image resource of the image's document that names the
    // image, see Bindings/Rust/src/css/image_resources.rs, which tells it once the image loads and whenever it
    // changes after that.
    class Client {
        friend class ImageStyleValue;

    public:
        Client(DOM::Document&, ImageStyleValue const&);
        virtual ~Client();
        virtual void image_style_value_did_update(ImageStyleValue&) = 0;

        GC::Ptr<HTML::DecodedImageData> decoded_image_data() const { return m_image_data.ptr(); }

        ImageStyleValue const& image() const { return *m_image_style_value; }

        // Called by the resource of the client once its image loads and whenever it changes after that.
        void resource_did_update(HTML::DecodedImageData*);

    protected:
        void image_style_value_finalize();
        GC::Ptr<DOM::Document> document() const { return m_document.ptr(); }
        bool is_registered_with_resource() const { return m_resource_index != no_resource; }
        // The URL of the image of the resource the client registered with.
        String resource_url() const;

    private:
        static constexpr u32 no_resource = NumericLimits<u32>::max();

        NonnullRefPtr<ImageStyleValue const> m_image_style_value;
        GC::Weak<DOM::Document> m_document;
        // NB: The request of the resource keeps the image data alive while the client is registered.
        GC::Weak<HTML::DecodedImageData> m_image_data;
        u32 m_resource_index { no_resource };
        u32 m_client_index { 0 };
    };

    static ValueComparingNonnullRefPtr<ImageStyleValue const> create(URL const&);
    static ValueComparingNonnullRefPtr<ImageStyleValue const> create(URL const&, Optional<::URL::URL> style_resource_base_url);
    static ValueComparingNonnullRefPtr<ImageStyleValue const> create(::URL::URL const&);
    static ValueComparingNonnullRefPtr<ImageStyleValue const> adopt_rust_style_value_data(StyleValueFFI::StyleValueData const*);
    virtual ~ImageStyleValue() override;

    virtual void load_any_resources(DOM::Document&) override;

    virtual bool is_paintable(GC::Ptr<HTML::DecodedImageData> decoded_image_data) const override { return !!decoded_image_data; }

private:
    friend class Client;
    friend class StyleSheetState;
    ImageStyleValue(URL const&, Optional<::URL::URL> style_resource_base_url = {});
    explicit ImageStyleValue(StyleValueFFI::StyleValueData const*);

    void register_client(Client&) const;
    void unregister_client(Client&) const;
    void update_style_sheet_resource_context(StyleSheetState const&);
    GC::Ptr<HTML::SharedResourceRequest> fetch_image(DOM::Document&) const;
    Optional<::URL::URL> resolved_url(DOM::Document const&) const;
    template<typename Callback>
    u64 with_resource_key(DOM::Document const&, Callback) const;
    u64 resource_for_new_user(DOM::Document&) const;
    ::URL::URL style_resource_base_url(DOM::Document const&) const;

    // NB: StyleValue dispatches operations by type tag, so it may call private impls.
    friend class StyleValue;
    void set_style_sheet(StyleSheetState*);

    URL url_value() const;

    static StyleValueFFI::StyleValueData const* make_image_url_data(URL const&, Optional<::URL::URL> const&);

    // NB: Style sheet attachment and loading state, not value data.
    Optional<::URL::URL> m_style_resource_base_url;
    Optional<bool> m_parent_style_sheet_origin_clean;
    bool m_should_absolutize_url_for_computed_value { false };
    mutable Optional<::URL::URL> m_resolved_url;

    // NB: The resource of the document that the value last found for a client, which the next client of the value in
    //     that document takes without working out the key of the resource again.
    mutable GC::Weak<DOM::Document> m_resource_document;
    mutable u64 m_resource_id { 0 };
};

}
