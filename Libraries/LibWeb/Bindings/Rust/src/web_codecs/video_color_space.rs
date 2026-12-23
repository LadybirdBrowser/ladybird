/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://w3c.github.io/webcodecs/#video-color-space-interface

use crate::bindings::WebIdlResult;
use crate::bindings::interface::Wrappable;
use crate::bindings::world::BrandedCallContext;
use libjs_rust::api::Trace;

#[derive(Clone, Copy, PartialEq, Eq, libipc_rust::wire::Encode, libipc_rust::wire::Decode)]
pub(crate) enum VideoColorPrimaries {
    Bt709,
    Bt470bg,
    Smpte170m,
    Bt2020,
    Smpte432,
}
#[derive(Clone, Copy, PartialEq, Eq, libipc_rust::wire::Encode, libipc_rust::wire::Decode)]
pub(crate) enum VideoTransferCharacteristics {
    Bt709,
    Smpte170m,
    Iec6196621,
    Linear,
    Pq,
    Hlg,
}
#[derive(Clone, Copy, PartialEq, Eq, libipc_rust::wire::Encode, libipc_rust::wire::Decode)]
pub(crate) enum VideoMatrixCoefficients {
    Rgb,
    Bt709,
    Bt470bg,
    Smpte170m,
    Bt2020Ncl,
}

#[derive(Clone, Copy, Default, libipc_rust::wire::Encode, libipc_rust::wire::Decode)]
pub(crate) struct VideoColorSpaceInit {
    pub(crate) primaries: Option<VideoColorPrimaries>,
    pub(crate) transfer: Option<VideoTransferCharacteristics>,
    pub(crate) matrix: Option<VideoMatrixCoefficients>,
    pub(crate) full_range: Option<bool>,
}

#[derive(Trace)]
pub(crate) struct VideoColorSpace {
    #[gc(untraced)]
    pub(super) values: VideoColorSpaceInit,
}

impl Wrappable for VideoColorSpace {}

impl VideoColorSpace {
    pub(crate) fn to_json(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<VideoColorSpaceInit> {
        Ok(self.values)
    }

    // https://w3c.github.io/webcodecs/#dom-videocolorspace-videocolorspace
    pub(crate) fn construct(_: &BrandedCallContext<'_>, values: VideoColorSpaceInit) -> WebIdlResult<Self> {
        // 1. Let c be a new VideoColorSpace object, initialized as follows:
        //     1. Assign init.primaries to [[primaries]].
        //     2. Assign init.transfer to [[transfer]].
        //     3. Assign init.matrix to [[matrix]].
        //     4. Assign init.fullRange to [[full range]].
        // 6. Return c.
        Ok(Self { values })
    }

    // https://w3c.github.io/webcodecs/#dom-videocolorspace-primaries
    pub(crate) fn primaries(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<VideoColorPrimaries>> {
        Ok(self.values.primaries)
    }
    // https://w3c.github.io/webcodecs/#dom-videocolorspace-transfer
    pub(crate) fn transfer(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<VideoTransferCharacteristics>> {
        Ok(self.values.transfer)
    }
    // https://w3c.github.io/webcodecs/#dom-videocolorspace-matrix
    pub(crate) fn matrix(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<VideoMatrixCoefficients>> {
        Ok(self.values.matrix)
    }
    // https://w3c.github.io/webcodecs/#dom-videocolorspace-fullrange
    pub(crate) fn full_range(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<bool>> {
        Ok(self.values.full_range)
    }
}

impl VideoColorSpaceInit {
    pub(super) fn for_format(rgb: bool) -> Self {
        Self {
            primaries: Some(VideoColorPrimaries::Bt709),
            transfer: Some(if rgb {
                VideoTransferCharacteristics::Iec6196621
            } else {
                VideoTransferCharacteristics::Bt709
            }),
            matrix: Some(if rgb {
                VideoMatrixCoefficients::Rgb
            } else {
                VideoMatrixCoefficients::Bt709
            }),
            full_range: Some(rgb),
        }
    }
}
