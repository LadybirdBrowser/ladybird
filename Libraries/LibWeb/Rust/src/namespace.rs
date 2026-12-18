/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The namespaces of https://infra.spec.whatwg.org/#namespaces as interned strings, as LibWeb/Namespace.h has them.

/// https://infra.spec.whatwg.org/#html-namespace
pub(crate) static HTML: ak::Utf16FlyString = ak::fly_string!("http://www.w3.org/1999/xhtml");
/// https://infra.spec.whatwg.org/#mathml-namespace
pub(crate) static MATHML: ak::Utf16FlyString = ak::fly_string!("http://www.w3.org/1998/Math/MathML");
/// https://infra.spec.whatwg.org/#svg-namespace
pub(crate) static SVG: ak::Utf16FlyString = ak::fly_string!("http://www.w3.org/2000/svg");
/// https://infra.spec.whatwg.org/#xlink-namespace
pub(crate) static XLINK: ak::Utf16FlyString = ak::fly_string!("http://www.w3.org/1999/xlink");
/// https://infra.spec.whatwg.org/#xml-namespace
pub(crate) static XML: ak::Utf16FlyString = ak::fly_string!("http://www.w3.org/XML/1998/namespace");
/// https://infra.spec.whatwg.org/#xmlns-namespace
pub(crate) static XMLNS: ak::Utf16FlyString = ak::fly_string!("http://www.w3.org/2000/xmlns/");
