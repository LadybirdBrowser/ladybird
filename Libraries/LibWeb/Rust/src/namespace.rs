/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The namespaces of https://infra.spec.whatwg.org/#namespaces as interned strings, as LibWeb/Namespace.h has them.

use std::sync::LazyLock;

/// https://infra.spec.whatwg.org/#html-namespace
pub(crate) static HTML: LazyLock<ak::Utf16FlyString> =
    LazyLock::new(|| ak::Utf16FlyString::from_utf8("http://www.w3.org/1999/xhtml"));
/// https://infra.spec.whatwg.org/#mathml-namespace
pub(crate) static MATHML: LazyLock<ak::Utf16FlyString> =
    LazyLock::new(|| ak::Utf16FlyString::from_utf8("http://www.w3.org/1998/Math/MathML"));
/// https://infra.spec.whatwg.org/#svg-namespace
pub(crate) static SVG: LazyLock<ak::Utf16FlyString> =
    LazyLock::new(|| ak::Utf16FlyString::from_utf8("http://www.w3.org/2000/svg"));
