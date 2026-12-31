/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The icon that a page shows, https://html.spec.whatwg.org/multipage/links.html#rel-icon

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;

use libfetch_rust::infrastructure::http::request::{CredentialsMode, Destination};
use libgfx_rust::image_frame::ImageFrameHandle;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, Trace, Value, Vm};
use liburl_rust::Url;
use libweb_rust::dom::node_core::DocumentCell;
use libweb_rust::domurl;
use libweb_rust::html::link::{self, LinkedResource};
use libwebcommon_rust::fetch::mime::extract_mime_type;
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

use super::decoded_image_data::{DataRef, data_from_ref, decode_svg_image, vector_frame};
use super::fetch_client::FetchClient;
use super::shared_resource_request::file_name_ends_with;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, WeakCppCell, cpp_class};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::dom::document::{CppDocument, document_of};
use crate::dom::element::CppElement;
use crate::fetch::body::{ProcessBody, fully_read};
use crate::fetch::fetching::{
    BodyIntent, FetchAlgorithms, ProcessResponse, ProcessResponseSteps, UseParallelQueue, fetch,
};
use crate::fetch::infrastructure::http::requests::{InfrastructureRequest, materialize};
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::fetch::response::is_ok_status;
use crate::page::platform_image::decode_first_frame;

// FIXME: Calculate size based on device pixel ratio
const FAVICON_SIZE: (i32, i32) = (32, 32);

/// HTML::FaviconChangeCause.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FaviconChangeCause {
    Page,
    MediaQuery,
}

/// An SVG icon, which is rasterized in the page's preferred color scheme.
#[derive(Trace)]
struct SvgIcon {
    image: DataRef,
    /// The CSS::PreferredColorScheme that the frame of the icon is of.
    color_scheme: Cell<u8>,
}

/// A loaded icon.
#[derive(Trace)]
struct Favicon {
    #[gc(untraced)]
    url: Url,
    #[gc(untraced)]
    frame: RefCell<ImageFrameHandle>,
    svg: Option<SvgIcon>,
}

type FaviconRef = Gc<EmbedderCell<Favicon>>;

static FAVICON_CLASS: EmbedderClass<Favicon> = EmbedderClass::new("Favicon");

impl EmbedderValue for Favicon {
    const CLASS: &'static EmbedderClass<Self> = &FAVICON_CLASS;
}

impl Favicon {
    fn area(&self) -> i64 {
        let frame = self.frame.borrow();
        i64::from(frame.width()) * i64::from(frame.height())
    }

    /// Returns whether the frame changed.
    fn update_svg_for_color_scheme(&self, color_scheme: u8) -> bool {
        let Some(svg) = self.svg.as_ref().filter(|svg| svg.color_scheme.get() != color_scheme) else {
            return false;
        };
        let Some(frame) = vector_frame(svg.image, FAVICON_SIZE, color_scheme) else {
            return false;
        };
        *self.frame.borrow_mut() = frame;
        svg.color_scheme.set(color_scheme);
        true
    }

    fn show(&self, document: &CppDocument, cause: FaviconChangeCause) {
        document
            .page()
            .client()
            .page_did_change_favicon(document, Some((&self.url, &self.frame.borrow())), cause);
    }
}

/// Decodes the icon, and calls back with it, or with none if it cannot be decoded or the document is gone by then. The
/// type of the icon is told from `response_url` too.
fn decode(
    vm: &Vm,
    document: &CppDocument,
    data: &[u8],
    icon_url: Url,
    response_url: &Url,
    mime_type: Option<&MimeType>,
    on_decoded: impl FnOnce(&Vm, Option<FaviconRef>) + 'static,
) {
    let is_svg_icon = mime_type.is_some_and(|mime_type| mime_type.essence().is("image/svg+xml"))
        || file_name_ends_with(response_url, b".svg");
    if is_svg_icon {
        let document_of_icon = document.downgrade(vm);
        decode_svg_image(document, response_url, data, move |image| {
            let vm = Vm::of_this_thread();
            let favicon = image.zip(document_of_icon.get()).and_then(|(image, document)| {
                let image = data_from_ref(image);
                let color_scheme = document.page().preferred_color_scheme();
                let frame = vector_frame(image, FAVICON_SIZE, color_scheme)?;
                Some(FAVICON_CLASS.allocate(vm, |_| Favicon {
                    url: icon_url,
                    frame: RefCell::new(frame),
                    svg: Some(SvgIcon {
                        image,
                        color_scheme: Cell::new(color_scheme),
                    }),
                }))
            });
            on_decoded(vm, favicon);
        });
        return;
    }

    decode_first_frame(data, move |frame| {
        let vm = Vm::of_this_thread();
        let favicon = frame.map(|frame| {
            FAVICON_CLASS.allocate(vm, |_| Favicon {
                url: icon_url,
                frame: RefCell::new(frame),
                svg: None,
            })
        });
        on_decoded(vm, favicon);
    });
}

/// AD-HOC: The spec is underspecified for fetching and processing rel="icon". See:
///         https://github.com/whatwg/html/issues/1769
pub(super) fn process_the_linked_icon_resource(
    vm: &Vm,
    link: &CppElement,
    fetch_generation: u64,
    resource: &LinkedResource<'_>,
) {
    let Some(body_bytes) = resource.body_bytes else {
        return;
    };
    let response_url = resource.url_list.last().unwrap_or(resource.request_url);
    let weak_link = WeakCppCell::new(vm, &CppCell::of_node(link.cell()));
    decode(
        vm,
        &link.document(),
        body_bytes,
        resource.request_url.clone(),
        response_url,
        resource.mime_type.as_ref(),
        move |vm, favicon| {
            // SAFETY: A cell that the weak reference still has is the live element.
            let link = weak_link
                .get()
                .and_then(|link| unsafe { DomNode::from_ptr(link.as_ptr()) });
            if let Some(link) = link {
                set_icon_of_link_element(vm, link, favicon, fetch_generation);
            }
        },
    );
}

fn set_icon_of_link_element(vm: &Vm, link: DomNode, favicon: Option<FaviconRef>, fetch_generation: u64) {
    let icon = favicon.map(|favicon| favicon.as_non_null().cast());
    // SAFETY: The icon is a live cell.
    if unsafe { link::set_icon(on_main_thread(vm), link.cell(), icon, fetch_generation) } {
        update_favicon(vm, &document_of(vm, link.cell()), FaviconChangeCause::Page);
    }
}

/// The icons of a document.
#[derive(Default, Trace)]
struct DocumentFavicons {
    /// The link element whose icon the page shows.
    active: GcRefCell<Option<DomNode>>,
    /// The icon from /favicon.ico, if it is an SVG image.
    fallback_svg: GcRefCell<Option<FaviconRef>>,
}

static DOCUMENT_FAVICONS_CLASS: EmbedderClass<DocumentFavicons> = EmbedderClass::new("DocumentFavicons");

impl EmbedderValue for DocumentFavicons {
    const CLASS: &'static EmbedderClass<Self> = &DOCUMENT_FAVICONS_CLASS;
}

fn favicons_of(document: &CppDocument) -> Option<Gc<EmbedderCell<DocumentFavicons>>> {
    // SAFETY: The cell is of the class.
    unsafe { document.embedder_cell(DocumentCell::Favicons) }
}

fn ensure_favicons_of(vm: &Vm, document: &CppDocument) -> Gc<EmbedderCell<DocumentFavicons>> {
    favicons_of(document).unwrap_or_else(|| {
        let favicons = DOCUMENT_FAVICONS_CLASS.allocate(vm, |_| DocumentFavicons::default());
        // SAFETY: The cell is of the class.
        unsafe { document.set_embedder_cell(DocumentCell::Favicons, favicons) };
        favicons
    })
}

/// The link element whose icon the page of the document shows.
pub(crate) fn active_favicon(document: &CppDocument) -> Option<DomNode> {
    *favicons_of(document)?.active.borrow()
}

/// https://html.spec.whatwg.org/multipage/links.html#rel-icon
fn select_favicon(vm: &Vm, document: &CppDocument) -> Option<(DomNode, FaviconRef)> {
    // If multiple icons are provided, the user agent must select the most appropriate icon according to the type,
    // media, and sizes attributes. If there are multiple equally appropriate icons, user agents must use the last one
    // declared in tree order at the time that the user agent collected the list of icons.
    // SAFETY: The icon of a link element is a Favicon, see set_icon_of_link_element().
    let favicon_of = |icon: NonNull<c_void>| -> FaviconRef { unsafe { Gc::from_non_null(icon.cast()) } };
    link::last_applicable_icon_by_key(on_main_thread(vm), document.cell(), |icon| favicon_of(icon).area())
        .map(|(link, icon)| (DomNode::from(link), favicon_of(icon)))
}

/// Shows the icon that now is the most appropriate one, if that changed.
pub(crate) fn update_favicon(vm: &Vm, document: &CppDocument, cause: FaviconChangeCause) {
    if !document
        .navigable()
        .is_some_and(|navigable| navigable.is_top_level_traversable())
    {
        return;
    }

    let selected = select_favicon(vm, document);
    let link = selected.map(|(link, _)| link);
    let mut changed = link != active_favicon(document);
    if changed {
        *ensure_favicons_of(vm, document).active.borrow_mut(vm) = link;
    }
    if let Some((_, favicon)) = selected {
        changed |= favicon.update_svg_for_color_scheme(document.page().preferred_color_scheme());
        if changed || cause != FaviconChangeCause::MediaQuery {
            favicon.show(document, cause);
        }
        return;
    }

    let fallback_svg = favicons_of(document).and_then(|favicons| *favicons.fallback_svg.borrow());
    let Some(fallback_svg) = fallback_svg else {
        if changed {
            document.page().client().page_did_change_favicon(document, None, cause);
        }
        return;
    };
    changed |= fallback_svg.update_svg_for_color_scheme(document.page().preferred_color_scheme());
    if changed {
        fallback_svg.show(document, cause);
    }
}

/// Media queries may match other icons now, and SVG icons may look different.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_update_favicon_for_media_queries(document: &LentCppCell<cpp_class::Document>) {
    update_favicon(
        document.vm(),
        &CppDocument::from_lent(document),
        FaviconChangeCause::MediaQuery,
    );
}

/// https://html.spec.whatwg.org/multipage/links.html#rel-icon:the-link-element-3
#[unsafe(no_mangle)]
pub extern "C" fn web_html_load_fallback_favicon_if_needed(document: &LentCppCell<cpp_class::Document>) {
    let vm = document.vm();
    let document = CppDocument::from_lent(document);

    // NB: A headless page shows no favicon.
    if document.page().client().is_headless() {
        return;
    }

    // In the absence of a link with the icon keyword, for Document objects whose URL's scheme is an HTTP(S) scheme,
    // user agents may instead run these steps in parallel:
    if active_favicon(&document).is_some()
        || !matches!(document.shared_url().scheme(), "http" | "https")
        || link::has_link_with_icon_keyword(on_main_thread(vm), document.cell())
    {
        return;
    }

    // AD-HOC: Don't load fallback favicon for auxiliary browsing contexts (popup windows).
    // This matches the behavior observed in Chrome and Firefox, and avoids unnecessary network requests
    // that can interfere with Content Security Policy violation reporting.
    // See: https://github.com/whatwg/html/issues/12082
    if document
        .browsing_context()
        .is_some_and(|browsing_context| browsing_context.as_browsing_context_ref().is_auxiliary())
    {
        return;
    }

    // 1. Let request be a new request whose URL is the URL record obtained by resolving the URL "/favicon.ico" against
    //    the Document object's URL, client is the Document object's relevant settings object, destination is "image",
    //    credentials mode is "include", and whose use-URL-credentials flag is set.
    let Some(url) = domurl::parse("/favicon.ico", Some(document.shared_url().as_url_ref()), None) else {
        return;
    };
    let settings = document.relevant_settings_object();
    let mut request = InfrastructureRequest::new(url.clone());
    request.client = Some(FetchClient::SettingsObject(settings.clone()));
    request.destination = Some(Destination::Image);
    request.credentials_mode = CredentialsMode::Include;
    request.use_url_credentials = true;
    // AD-HOC: The icon of a page does not prompt the end user for credentials.
    request.prompts_for_credentials = false;

    // 2. Fetch request, with processResponse set to the following steps given response response:
    let steps = ProcessFallbackIconResponse {
        document,
        icon_url: url,
    };
    let algorithms = FetchAlgorithms {
        process_response: Some(ProcessResponseSteps::new(vm, steps)),
        ..FetchAlgorithms::new(BodyIntent::DeliverStreamToConsumerAgent)
    };
    fetch(&settings, &materialize(&request), &algorithms, UseParallelQueue::No);
}

#[derive(Trace)]
struct ProcessFallbackIconResponse {
    document: CppDocument,
    #[gc(untraced)]
    icon_url: Url,
}

impl ProcessResponse for ProcessFallbackIconResponse {
    fn process_response(&self, vm: &Vm, response: &CppResponseView) {
        let fields = response.describe_without_body();

        // Check for failed favicon response
        if !is_ok_status(fields.status) {
            return;
        }

        // 1. Use response's unsafe response as an icon as if it had been declared using the icon keyword.
        let Some(body) = response.unsafe_response().body() else {
            return;
        };
        let steps = ProcessFallbackIconBody {
            document: self.document.clone(),
            response_url: fields.url().unwrap_or(&self.icon_url).clone(),
            icon_url: self.icon_url.clone(),
            mime_type: extract_mime_type(&*fields.header_list.borrow()),
        };
        let realm = self.document.relevant_settings_object().realm();
        fully_read(vm, realm, &body, steps, realm);
    }
}

#[derive(Trace)]
struct ProcessFallbackIconBody {
    document: CppDocument,
    #[gc(untraced)]
    icon_url: Url,
    #[gc(untraced)]
    response_url: Url,
    #[gc(untraced)]
    mime_type: Option<MimeType>,
}

impl ProcessBody for ProcessFallbackIconBody {
    fn process_body(&self, vm: &Vm, data: Vec<u8>) {
        let document = self.document.downgrade(vm);
        decode(
            vm,
            &self.document,
            &data,
            self.icon_url.clone(),
            &self.response_url,
            self.mime_type.as_ref(),
            move |vm, favicon| {
                if let Some((document, favicon)) = document.get().zip(favicon) {
                    show_fallback_favicon(vm, &document, favicon);
                }
            },
        );
    }

    fn process_body_error(&self, _: &Vm, _: Value) {}
}

fn show_fallback_favicon(vm: &Vm, document: &CppDocument, favicon: FaviconRef) {
    let is_top_level = document
        .navigable()
        .is_some_and(|navigable| navigable.is_top_level_traversable());
    if !is_top_level || !document.is_fully_active() || active_favicon(document).is_some() {
        return;
    }
    let favicons = ensure_favicons_of(vm, document);
    *favicons.fallback_svg.borrow_mut(vm) = favicon.svg.is_some().then_some(favicon);
    favicon.show(document, FaviconChangeCause::Page);
}
