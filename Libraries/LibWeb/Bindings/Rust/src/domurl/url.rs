/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! URL, https://url.spec.whatwg.org/#url-class

use core::cell::{RefCell, RefMut};
use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{
    ErrorKind, ErrorType, Gc, INLINE_STRING_CAPACITY, PrimitiveString, RecordedCell, Trace, Value, Vm,
    max_js_string_length,
};
use libsnapshot_rust::{Loader, Refusal, Snapshot, StandsFor, Writer};
use liburl_rust::origin::Origin;
use liburl_rust::url::{State, UrlInput, UrlPart, UrlStorage, basic_parse_cow};
use liburl_rust::{BasicParseOptions, Url, basic_parse_with_state_override};

use super::url_search_params::{URLSearchParams, parse_search};
use crate::bindings::conversions::UsvString;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::file_api::blob::AnyBlob;
use crate::media_source_extensions::media_source::AnyMediaSource;

unsafe extern "C" {
    /// Adds an entry to the blob URL store for the Blob or File whose cell the call borrows, and returns the URL as a
    /// raw AK::Utf16String that the caller owns.
    fn web_url_create_object_url_for_blob(blob: *mut c_void) -> usize;

    /// Adds an entry to the blob URL store for the MediaSource whose cell the call borrows, and returns the URL as a
    /// raw AK::Utf16String that the caller owns.
    fn web_url_create_object_url_for_media_source(media_source: *mut c_void) -> usize;

    /// Runs the revokeObjectURL(url) steps for the URL, a raw AK::Utf16String that the call borrows.
    fn web_url_revoke_object_url(url: usize);
}

/// The union (Blob or MediaSource) of DOMURL/URL.idl, whose members the bindings convert.
pub(crate) enum BlobOrMediaSource {
    Blob(AnyBlob),
    MediaSource(AnyMediaSource),
}

#[derive(Snapshot, Trace)]
#[expect(
    clippy::upper_case_acronyms,
    reason = "the bindings name the implementation after the interface"
)]
pub(crate) struct URL {
    // https://url.spec.whatwg.org/#concept-url-url
    #[gc(untraced)]
    #[snapshot("URL", with = RefCell<UsvString>)]
    url: RefCell<UrlStorage>,
    // The string returned by href, toString and toJSON is immutable and shared
    // until the URL is changed, including changes made through searchParams.
    #[snapshot(made_again = "a cache")]
    serialized: RecordedCell<Option<Gc<PrimitiveString>>>,
    // https://url.spec.whatwg.org/#concept-url-query-object
    #[snapshot("query object")]
    query: RecordedCell<Option<Ref<URLSearchParams>>>,
}

impl Wrappable for URL {}

/// The serialization of a URL, from which it can be parsed.
impl StandsFor<UrlStorage> for UsvString {
    fn of(url: &UrlStorage, _: &mut Writer<'_>) -> Self {
        Self::from_ascii(url.serialize_bytes())
    }

    fn into_field(self, _: &mut Loader<'_>) -> Result<UrlStorage, Refusal> {
        parse_api_url(self, None).ok_or_else(|| Refusal::damaged("the serialization of a URL is none"))
    }
}

// URL components are ASCII. Create the JS string directly from the slice,
// so short components fit in the string cell without a separate allocation.
#[inline]
pub(super) fn js_string(vm: &Vm, bytes: &[u8]) -> WebIdlResult<Value> {
    check_string_length(vm, bytes.len())?;
    Ok(Value::from_string(PrimitiveString::create_from_ascii(vm, bytes)))
}

#[inline]
fn check_string_length(vm: &Vm, length: usize) -> WebIdlResult<()> {
    if length > max_js_string_length() {
        return vm
            .throw_completion(ErrorKind::RangeError, ErrorType::InvalidLength, &[&"string"])
            .map_err(Into::into);
    }
    Ok(())
}

fn parse_api_url(url: UsvString, base: Option<&UsvString>) -> Option<UrlStorage> {
    with_api_base(base, |options| UrlStorage::parse(url.into_utf16_string(), options))
}

// https://url.spec.whatwg.org/#api-url-parser
fn with_api_base<T>(base: Option<&UsvString>, parse: impl FnOnce(BasicParseOptions<'_>) -> Option<T>) -> Option<T> {
    // 1. Let parsedBase be null.
    // 2. If base is non-null:
    let parsed_base = match base {
        // 1. Set parsedBase to the result of running the basic URL parser on base.
        // 2. If parsedBase is failure, then return failure.
        Some(base) => Some(basic_parse_cow(base.units(), BasicParseOptions::new())?),
        None => None,
    };

    // 3. Return the result of running the basic URL parser on url with parsedBase.
    let mut options = BasicParseOptions::new();
    if let Some(parsed_base) = &parsed_base {
        options = options.base_url(parsed_base.as_url_ref());
    }
    parse(options)
}

impl URL {
    // https://url.spec.whatwg.org/#url-initialize
    fn initialize(url_record: UrlStorage) -> Self {
        // OPTIMIZATION: Defer creating and initializing the query object until searchParams is accessed.
        // 2. Set url's URL to urlRecord.
        Self {
            url: RefCell::new(url_record),
            serialized: RecordedCell::new(None),
            query: RecordedCell::new(None),
        }
    }

    // https://url.spec.whatwg.org/#url-initialize
    // NB: The steps of initialize that searchParams defers.
    fn initialize_query_object(this: &Ref<Self>, vm: &Vm) -> Ref<URLSearchParams> {
        // 1. Let query be urlRecord's query, if that is non-null; otherwise the empty string.
        let url = this.url.borrow();
        let search = url.part(UrlPart::Search);

        // 3. Set url's query object to a new URLSearchParams object.
        // 4. Initialize url's query object with query.
        // 5. Set url's query object's URL object to url.
        let query_object = allocate(vm, |_| URLSearchParams::new(parse_search(search), Some(*this)));
        this.query.set(Some(query_object));
        query_object
    }

    // https://url.spec.whatwg.org/#dom-url-url
    pub(crate) fn construct(_: &BrandedCallContext<'_>, url: UsvString, base: Option<UsvString>) -> WebIdlResult<Self> {
        // 1. Let parsedURL be the result of running the API URL parser on url with base, if given.
        // 2. If parsedURL is failure, then throw a TypeError.
        let parsed_url = parse_api_url(url, base.as_ref()).ok_or_else(|| Exception::type_error("Invalid URL"))?;

        // 3. Initialize this with parsedURL.
        Ok(Self::initialize(parsed_url))
    }

    // https://url.spec.whatwg.org/#dom-url-parse
    pub(crate) fn parse(
        cx: &BrandedCallContext<'_>,
        url: UsvString,
        base: Option<UsvString>,
    ) -> WebIdlResult<Option<Ref<Self>>> {
        // 1. Let parsedURL be the result of running the API URL parser on url with base, if given.
        // 2. If parsedURL is failure, then return null.
        let Some(parsed_url) = parse_api_url(url, base.as_ref()) else {
            return Ok(None);
        };

        // 3. Let url be a new URL object.
        // 4. Initialize url with parsedURL.
        // 5. Return url.
        Ok(Some(allocate(cx.vm(), |_| Self::initialize(parsed_url))))
    }

    // https://url.spec.whatwg.org/#dom-url-canparse
    pub(crate) fn can_parse(_: &BrandedCallContext<'_>, url: UsvString, base: Option<UsvString>) -> WebIdlResult<bool> {
        // 1. Let parsedURL be the result of running the API URL parser on url with base, if given.
        // 2. If parsedURL is failure, then return false.
        // 3. Return true.
        Ok(with_api_base(base.as_ref(), |options| {
            UrlStorage::can_parse(url.into_utf16_string(), options).then_some(())
        })
        .is_some())
    }

    // https://w3c.github.io/FileAPI/#dfn-createObjectURL
    pub(crate) fn create_object_url(_: &BrandedCallContext<'_>, obj: BlobOrMediaSource) -> WebIdlResult<Utf16String> {
        // The createObjectURL(obj) static method must return the result of adding an entry to the blob URL store for
        // obj.
        // SAFETY: The object is live, and LibWeb returns a string that the caller owns.
        Ok(unsafe {
            Utf16String::from_raw_owned(match obj {
                BlobOrMediaSource::Blob(blob) => web_url_create_object_url_for_blob(blob.cell_into_abi()),
                BlobOrMediaSource::MediaSource(media_source) => {
                    web_url_create_object_url_for_media_source(media_source.cell_into_abi())
                }
            })
        })
    }

    // https://w3c.github.io/FileAPI/#dfn-revokeObjectURL
    pub(crate) fn revoke_object_url(_: &BrandedCallContext<'_>, url: Utf16String) -> WebIdlResult<()> {
        // SAFETY: The string outlives the call, which borrows it.
        unsafe { web_url_revoke_object_url(url.raw_identity()) };
        Ok(())
    }

    // https://url.spec.whatwg.org/#extract-an-origin
    pub(crate) fn extract_an_origin(&self) -> Origin {
        // Objects implementing the URL interface's extract an origin steps are to return this's URL's origin.
        self.url.borrow().as_url_ref().origin()
    }

    fn url_mut(&self) -> RefMut<'_, Url<String, ()>> {
        self.serialized.set(None);
        RefMut::map(self.url.borrow_mut(), UrlStorage::make_mut)
    }

    pub(crate) fn set_query(&self, query: Option<&str>) {
        self.url_mut().set_query(query);
    }

    // https://url.spec.whatwg.org/#dom-url-href
    pub(crate) fn href(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        // The href getter steps and the toJSON() method steps are to return the serialization of this's URL.
        if let Some(serialized) = self.serialized.get() {
            return Ok(Value::from_string(serialized));
        }
        let mut url = self.url.borrow_mut();
        let bytes = url.serialize_bytes();
        check_string_length(cx.vm(), bytes.len())?;
        let serialized = if bytes.len() <= INLINE_STRING_CAPACITY {
            PrimitiveString::create_from_ascii(cx.vm(), bytes)
        } else {
            let string = url.share(|string| PrimitiveString::account_new_storage(cx.vm(), string));
            PrimitiveString::create(cx.vm(), string)
        };
        self.serialized.set(Some(serialized));
        Ok(Value::from_string(serialized))
    }

    // https://url.spec.whatwg.org/#dom-url-tojson
    pub(crate) fn to_json(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        // The href getter steps and the toJSON() method steps are to return the serialization of this's URL.
        self.href(cx)
    }

    // https://url.spec.whatwg.org/#ref-for-dom-url-href②
    pub(crate) fn set_href(&self, _: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
        // 1. Let parsedURL be the result of running the basic URL parser on the given value.
        // 2. If parsedURL is failure, then throw a TypeError.
        let parsed_url = parse_api_url(value, None).ok_or_else(|| Exception::type_error("Invalid URL"))?;

        // 3. Set this's URL to parsedURL.
        self.serialized.set(None);
        *self.url.borrow_mut() = parsed_url;

        if let Some(query_object) = self.query.get() {
            // 4. Empty this's query object's list.
            // 5. Let query be this's URL's query.
            // 6. If query is non-null, then set this's query object's list to the result of parsing query.
            query_object.set_list(parse_search(self.url.borrow().part(UrlPart::Search)));
        }
        Ok(())
    }

    // https://url.spec.whatwg.org/#dom-url-origin
    pub(crate) fn origin(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        // The origin getter steps are to return the serialization of this's URL's origin. [HTML]
        self.url
            .borrow()
            .with_serialized_origin(|bytes| js_string(cx.vm(), bytes))
    }

    // https://url.spec.whatwg.org/#dom-url-protocol
    pub(crate) fn protocol(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        // The protocol getter steps are to return this's URL's scheme, followed by U+003A (:).
        js_string(cx.vm(), self.url.borrow().part(UrlPart::Protocol))
    }

    // https://url.spec.whatwg.org/#ref-for-dom-url-protocol%E2%91%A0
    pub(crate) fn set_protocol(&self, _: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
        // The protocol setter steps are to basic URL parse the given value, followed by U+003A (:), with this's URL as
        // url and scheme start state as state override.
        self.url_mut().set_protocol(value.units());
        Ok(())
    }

    // https://url.spec.whatwg.org/#dom-url-username
    pub(crate) fn username(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        // The username getter steps are to return this's URL's username.
        js_string(cx.vm(), self.url.borrow().part(UrlPart::Username))
    }

    // https://url.spec.whatwg.org/#ref-for-dom-url-username%E2%91%A0
    pub(crate) fn set_username(&self, _: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
        let mut url = self.url_mut();

        // 1. If this's URL cannot have a username/password/port, then return.
        if url.cannot_have_a_username_or_password_or_port() {
            return Ok(());
        }

        // 2. Set the username given this's URL and the given value.
        url.set_username(value.units());
        Ok(())
    }

    // https://url.spec.whatwg.org/#dom-url-password
    pub(crate) fn password(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        // The password getter steps are to return this's URL's password.
        js_string(cx.vm(), self.url.borrow().part(UrlPart::Password))
    }

    // https://url.spec.whatwg.org/#ref-for-dom-url-password%E2%91%A0
    pub(crate) fn set_password(&self, _: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
        let mut url = self.url_mut();

        // 1. If this's URL cannot have a username/password/port, then return.
        if url.cannot_have_a_username_or_password_or_port() {
            return Ok(());
        }

        // 2. Set the password given this's URL and the given value.
        url.set_password(value.units());
        Ok(())
    }

    // https://url.spec.whatwg.org/#dom-url-host
    pub(crate) fn host(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        // 1. Let url be this's URL.
        // 2. If url's host is null, then return the empty string.
        // 3. If url's port is null, return url's host, serialized.
        // 4. Return url's host, serialized, followed by U+003A (:) and url's port, serialized.
        js_string(cx.vm(), self.url.borrow().part(UrlPart::Host))
    }

    // https://url.spec.whatwg.org/#dom-url-host
    pub(crate) fn set_host(&self, _: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
        let mut url = self.url_mut();

        // 1. If this's URL has an opaque path, then return.
        if url.has_opaque_path() {
            return Ok(());
        }

        // 2. Basic URL parse the given value with this's URL as url and host state as state override.
        basic_parse_with_state_override(value.units(), &mut url, State::Host, None);
        Ok(())
    }

    // https://url.spec.whatwg.org/#dom-url-hostname
    pub(crate) fn hostname(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        // 1. If this's URL's host is null, then return the empty string.
        // 2. Return this's URL's host, serialized.
        js_string(cx.vm(), self.url.borrow().part(UrlPart::Hostname))
    }

    // https://url.spec.whatwg.org/#ref-for-dom-url-hostname①
    pub(crate) fn set_hostname(&self, _: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
        let mut url = self.url_mut();

        // 1. If this's URL has an opaque path, then return.
        if url.has_opaque_path() {
            return Ok(());
        }

        // 2. Basic URL parse the given value with this's URL as url and hostname state as state override.
        basic_parse_with_state_override(value.units(), &mut url, State::Hostname, None);
        Ok(())
    }

    // https://url.spec.whatwg.org/#dom-url-port
    pub(crate) fn port(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        // 1. If this's URL's port is null, then return the empty string.
        // 2. Return this's URL's port, serialized.
        js_string(cx.vm(), self.url.borrow().part(UrlPart::Port))
    }

    // https://url.spec.whatwg.org/#ref-for-dom-url-port%E2%91%A0
    pub(crate) fn set_port(&self, _: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
        let mut url = self.url_mut();

        // 1. If this's URL cannot have a username/password/port, then return.
        if url.cannot_have_a_username_or_password_or_port() {
            return Ok(());
        }

        // 2. If the given value is the empty string, then set this's URL's port to null.
        if value.length_in_code_units() == 0 {
            url.set_port(None);
        }
        // 3. Otherwise, basic URL parse the given value with this's URL as url and port state as state override.
        else {
            basic_parse_with_state_override(value.units(), &mut url, State::Port, None);
        }
        Ok(())
    }

    // https://url.spec.whatwg.org/#dom-url-pathname
    pub(crate) fn pathname(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        // The pathname getter steps are to return the result of URL path serializing this's URL.
        js_string(cx.vm(), self.url.borrow().part(UrlPart::Pathname))
    }

    // https://url.spec.whatwg.org/#ref-for-dom-url-pathname%E2%91%A0
    pub(crate) fn set_pathname(&self, _: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
        let mut url = self.url_mut();

        // 1. If this's URL has an opaque path, then return.
        if url.has_opaque_path() {
            return Ok(());
        }

        // 2. Empty this's URL's path.
        // 3. Basic URL parse the given value with this's URL as url and path start state as state override.
        url.parse_and_set_path(value.units());
        Ok(())
    }

    // https://url.spec.whatwg.org/#dom-url-search
    pub(crate) fn search(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        // 1. If this's URL's query is either null or the empty string, then return the empty string.
        // 2. Return U+003F (?), followed by this's URL's query.
        js_string(cx.vm(), self.url.borrow().part(UrlPart::Search))
    }

    // https://url.spec.whatwg.org/#ref-for-dom-url-search%E2%91%A0
    pub(crate) fn set_search(&self, _: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
        // 1. Let url be this's URL.
        let mut url = self.url_mut();

        // 2. If the given value is the empty string, then set url's query to null, empty this's query object's list,
        //    and return.
        if value.length_in_code_units() == 0 {
            url.set_query(None);
            if let Some(query_object) = self.query.get() {
                query_object.set_list(Vec::new());
            }
            return Ok(());
        }

        // 3. Let input be the given value with a single leading U+003F (?) removed, if any.
        let input = UrlInput::from(value.units()).without_leading_ascii(b'?');

        // 4. Set url's query to the empty string.
        // 5. Basic URL parse input with url as url and query state as state override.
        url.parse_and_set_query(input, None);

        // 6. Set this's query object's list to the result of parsing url's query.
        if let Some(query_object) = self.query.get() {
            query_object.set_list(parse_search(url.part(UrlPart::Search)));
        }
        Ok(())
    }

    // https://url.spec.whatwg.org/#dom-url-searchparams
    pub(crate) fn search_params(this: &Ref<Self>, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<URLSearchParams>> {
        // The searchParams getter steps are to return this's query object.
        Ok(this
            .query
            .get()
            .unwrap_or_else(|| Self::initialize_query_object(this, cx.vm())))
    }

    // https://url.spec.whatwg.org/#dom-url-hash
    pub(crate) fn hash(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
        // 1. If this's URL's fragment is either null or the empty string, then return the empty string.
        // 2. Return U+0023 (#), followed by this's URL's fragment.
        js_string(cx.vm(), self.url.borrow().part(UrlPart::Hash))
    }

    // https://url.spec.whatwg.org/#ref-for-dom-url-hash%E2%91%A0
    pub(crate) fn set_hash(&self, _: &BrandedCallContext<'_>, value: UsvString) -> WebIdlResult<()> {
        let mut url = self.url_mut();

        // 1. If the given value is the empty string, then set this's URL's fragment to null and return.
        if value.length_in_code_units() == 0 {
            url.set_fragment(None);
            return Ok(());
        }

        // 2. Let input be the given value with a single leading U+0023 (#) removed, if any.
        let input = UrlInput::from(value.units()).without_leading_ascii(b'#');

        // 3. Set this's URL's fragment to the empty string.
        // 4. Basic URL parse input with this's URL as url and fragment state as state override.
        url.parse_and_set_fragment(input);
        Ok(())
    }
}
