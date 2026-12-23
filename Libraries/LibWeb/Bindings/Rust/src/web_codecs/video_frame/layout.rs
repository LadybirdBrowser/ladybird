/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use VideoPixelFormat::*;

#[derive(Clone, Copy, PartialEq, Eq, libipc_rust::wire::Encode, libipc_rust::wire::Decode)]
pub(super) struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub fn full(w: u32, h: u32) -> WebIdlResult<Self> {
        // AD-HOC: WebCodecs checks for zero dimensions. Limit the size as well so a packed image fits the renderer.
        if !(1..=65535).contains(&w)
            || !(1..=65535).contains(&h)
            || w.checked_mul(h).is_none_or(|area| area > i32::MAX as u32 / 4)
        {
            return Err(invalid());
        }
        Ok(Self { x: 0, y: 0, w, h })
    }

    pub fn dom(self, cx: &BrandedCallContext<'_>) -> Ref<DOMRectReadOnly> {
        allocate(cx.vm(), |_| {
            DOMRectReadOnly::new(self.x.into(), self.y.into(), self.w.into(), self.h.into())
        })
    }

    fn in_bounds(self, rect: DOMRectInit) -> bool {
        [rect.x, rect.y, rect.width, rect.height]
            .iter()
            .all(|n| n.is_finite() && *n >= 0.0)
            && rect.y + rect.height <= f64::from(self.h)
            && rect.x + rect.width <= f64::from(self.w)
    }

    // https://w3c.github.io/webcodecs/#valid-videoframebufferinit
    pub fn validate_buffer(init: &VideoFrameBufferInit<'_>) -> WebIdlResult<Self> {
        // 1. If codedWidth = 0 or codedHeight = 0,return false.
        let coded = Self::full(init.coded_width, init.coded_height)?;
        // 2. If any attribute of visibleRect is negative or not finite, return false.
        // 3. If visibleRect.y + visibleRect.height > codedHeight, return false.
        // 4. If visibleRect.x + visibleRect.width > codedWidth, return false.
        if init.visible_rect.is_some_and(|rect| !coded.in_bounds(rect)) {
            return Err(invalid());
        }
        // 5. If only one of displayWidth or displayHeight exists, return false.
        // 6. If displayWidth = 0 or displayHeight = 0, return false.
        validate_display_size(init.display_width, init.display_height)?;
        // 7. Return true.
        Ok(coded)
    }

    // https://w3c.github.io/webcodecs/#validate-videoframeinit
    pub fn validate(self, format: VideoPixelFormat, init: &VideoFrameInit) -> WebIdlResult<()> {
        // 1. If visibleRect exists:
        if let Some(rect) = init.visible_rect {
            // 1. Let validAlignment be the result of running the Verify Rect Offset Alignment with format and
            //    visibleRect.
            // 2. If validAlignment is false, return false.
            if !format.aligned(rect.x as u32, rect.y as u32) {
                return Err(invalid());
            }
            // 3. If any attribute of visibleRect is negative or not finite, return false.
            // 4. If visibleRect.width == 0 or visibleRect.height == 0 return false.
            // 5. If visibleRect.y + visibleRect.height > codedHeight, return false.
            // 6. If visibleRect.x + visibleRect.width > codedWidth, return false.
            if !self.in_bounds(rect) || rect.width < 1.0 || rect.height < 1.0 {
                return Err(invalid());
            }
        }
        // 2. If codedWidth = 0 or codedHeight = 0,return false.
        // 3. If only one of displayWidth or displayHeight exists, return false.
        // 4. If displayWidth == 0 or displayHeight == 0, return false.
        // 5. Return true.
        validate_display_size(init.display_width, init.display_height)
    }

    pub fn truncated(rect: DOMRectInit) -> Self {
        Self {
            x: rect.x as u32,
            y: rect.y as u32,
            w: rect.width as u32,
            h: rect.height as u32,
        }
    }

    // https://w3c.github.io/webcodecs/#videoframe-parse-visible-rect
    pub fn parse(self, rect: Option<DOMRectInit>, default: Self, format: VideoPixelFormat) -> WebIdlResult<Self> {
        // 1. Let sourceRect be defaultRect
        // 2. If overrideRect is not undefined:
        let source = if let Some(rect) = rect {
            // 1. If any attribute of overrideRect is negative or not finite, return a TypeError.
            // 2. If either of overrideRect.width or height is 0, return a TypeError.
            // 3. If the sum of overrideRect.x and overrideRect.width is greater than codedWidth, return a TypeError.
            // 4. If the sum of overrideRect.y and overrideRect.height is greater than codedHeight, return a TypeError.
            if !self.in_bounds(rect) || rect.width < 1.0 || rect.height < 1.0 {
                return Err(invalid());
            }
            // 5. Assign overrideRect to sourceRect.
            rect
        } else {
            DOMRectInit {
                x: default.x.into(),
                y: default.y.into(),
                width: default.w.into(),
                height: default.h.into(),
            }
        };
        // 3. Let validAlignment be the result of running the Verify Rect Offset Alignment algorithm with format and
        //    sourceRect.
        // 4. If validAlignment is false, throw a TypeError.
        if !format.aligned(source.x as u32, source.y as u32) {
            return Err(invalid());
        }
        // 5. Return sourceRect.
        Ok(Self::truncated(source))
    }

    pub fn check(self, rect: Self, format: VideoPixelFormat) -> WebIdlResult<()> {
        if rect.w == 0
            || rect.h == 0
            || rect.x.checked_add(rect.w).is_none_or(|right| right > self.w)
            || rect.y.checked_add(rect.h).is_none_or(|bottom| bottom > self.h)
            || !format.aligned(rect.x, rect.y)
        {
            return Err(invalid());
        }
        Ok(())
    }
}

fn validate_display_size(width: Option<u32>, height: Option<u32>) -> WebIdlResult<()> {
    match (width, height) {
        (Some(w), Some(h)) => Rect::full(w, h).map(|_| ()),
        (None, None) => Ok(()),
        _ => Err(invalid()),
    }
}

impl VideoPixelFormat {
    // https://w3c.github.io/webcodecs/#videoframe-verify-rect-offset-alignment
    fn aligned(self, x: u32, y: u32) -> bool {
        // 1. If format is null, return true.
        // 2. Let planeIndex be 0.
        // 3. Let numPlanes be the number of planes as defined by format.
        // 4. While planeIndex is less than numPlanes:
        //     1. Let plane be the Plane identified by planeIndex as defined by format.
        //     2. Let sampleWidth be the horizontal sub-sampling factor of each subsample for plane.
        //     3. Let sampleHeight be the vertical sub-sampling factor of each subsample for plane.
        // NB: The chroma factors are multiples of every other plane's factors.
        let (sx, sy) = self.subsampling();
        //     4. If rect.x is not a multiple of sampleWidth, return false.
        //     5. If rect.y is not a multiple of sampleHeight, return false.
        //     AD-HOC: The spec checks the offsets as given, so a fractional offset is never aligned. Take them truncated,
        //             as they're used to locate the samples, for interoperability.
        //     8. Increment planeIndex by 1.
        // 5. Return true.
        x.is_multiple_of(sx) && y.is_multiple_of(sy)
    }

    pub(super) fn rgb(self) -> bool {
        matches!(self, RGBA | RGBX | BGRA | BGRX)
    }

    pub(super) fn opaque(self) -> Self {
        match self {
            RGBA => RGBX,
            BGRA => BGRX,
            I420A => I420,
            I420AP10 => I420P10,
            I420AP12 => I420P12,
            I422A => I422,
            I422AP10 => I422P10,
            I422AP12 => I422P12,
            I444A => I444,
            I444AP10 => I444P10,
            I444AP12 => I444P12,
            other => other,
        }
    }

    pub(super) fn depth(self) -> u32 {
        match self {
            I420P10 | I422P10 | I444P10 | I420AP10 | I422AP10 | I444AP10 => 10,
            I420P12 | I422P12 | I444P12 | I420AP12 | I422AP12 | I444AP12 => 12,
            _ => 8,
        }
    }

    pub(super) fn subsampling(self) -> (u32, u32) {
        match self.opaque() {
            I420 | I420P10 | I420P12 | NV12 => (2, 2),
            I422 | I422P10 | I422P12 => (2, 1),
            _ => (1, 1),
        }
    }
}

pub(super) struct Plane {
    pub layout: PlaneLayout,
    pub rows: u32,
    pub row_bytes: u32,
    pub sx: u32,
    pub sy: u32,
    pub sample_bytes: u32,
}

impl Plane {
    pub fn start(&self, row: u32) -> usize {
        (self.layout.offset + self.layout.stride * row) as usize
    }

    pub fn range(&self, row: u32) -> std::ops::Range<usize> {
        let start = self.start(row);
        start..start + self.row_bytes as usize
    }

    pub fn sample(&self, x: u32, y: u32) -> usize {
        self.start(y / self.sy) + (x / self.sx * self.sample_bytes) as usize
    }
}

pub(super) struct Layout {
    pub planes: Vec<Plane>,
    pub size: u32,
}

impl Layout {
    // https://w3c.github.io/webcodecs/#videoframe-compute-layout-and-allocation-size
    pub fn new(rect: Rect, format: VideoPixelFormat, supplied: Option<&[PlaneLayout]>) -> WebIdlResult<Self> {
        // 1. Let numPlanes be the number of planes as defined by format.
        let count = if format.rgb() {
            1
        } else if format == NV12 {
            2
        } else if format != format.opaque() {
            4
        } else {
            3
        };
        // 2. If layout is not undefined and its length does not equal numPlanes, throw a TypeError.
        if supplied.is_some_and(|planes| planes.len() != count) {
            return Err(invalid());
        }
        // 3. Let minAllocationSize be 0.
        // 4. Let computedLayouts be a new list.
        // 5. Let endOffsets be a new list.
        let mut planes = Vec::with_capacity(count);
        let mut size = 0;
        let mut intervals = Vec::with_capacity(count);
        // 6. Let planeIndex be 0.
        // 7. While planeIndex < numPlanes:
        for index in 0..count {
            // 1. Let plane be the Plane identified by planeIndex as defined by format.
            // 2. Let sampleBytes be the number of bytes per sample for plane, multiplied by the number of samples
            //    stored at each position of plane (for example, 2 for the UV plane of NV12 and 4 for RGBA).
            // 3. Let sampleWidth be the horizontal sub-sampling factor of each subsample for plane.
            // 4. Let sampleHeight be the vertical sub-sampling factor of each subsample for plane.
            let (sx, sy) = if index == 1 || index == 2 {
                format.subsampling()
            } else {
                (1, 1)
            };
            let sample_bytes = if format.rgb() {
                4
            } else if format == NV12 && index == 1 {
                2
            } else {
                format.depth().div_ceil(8)
            };
            // 5. Let computedLayout be a new computed plane layout.
            // 6. Set computedLayout's sourceTop to the result of the division of truncated parsedRect.y by
            //    sampleHeight, rounded up to the nearest integer.
            // 7. Set computedLayout's sourceHeight to the result of the division of truncated parsedRect.height by
            //    sampleHeight, rounded up to the nearest integer.
            // 8. Set computedLayout's sourceLeftBytes to the result of the integer division of truncated parsedRect.x
            //    by sampleWidth, multiplied by sampleBytes.
            // 9. Set computedLayout's sourceWidthBytes to the result of the division of truncated parsedRect.width by
            //    sampleWidth, rounded up to the nearest integer, multiplied by sampleBytes.
            let row_bytes = rect.w.div_ceil(sx).checked_mul(sample_bytes).ok_or_else(invalid)?;
            let rows = rect.h.div_ceil(sy);
            // 10. If layout is not undefined:
            //     1. Let planeLayout be the PlaneLayout in layout at position planeIndex.
            //     2. If planeLayout.stride is less than computedLayout's sourceWidthBytes, return a TypeError.
            //     3. Assign planeLayout.offset to computedLayout's destinationOffset.
            //     4. Assign planeLayout.stride to computedLayout's destinationStride.
            // 11. Otherwise:
            let layout = supplied.map_or(
                // 1. Assign minAllocationSize to computedLayout's destinationOffset.
                // 2. Assign computedLayout's sourceWidthBytes to computedLayout's destinationStride.
                PlaneLayout {
                    offset: size,
                    stride: row_bytes,
                },
                |list| list[index],
            );
            if layout.stride < row_bytes {
                return Err(invalid());
            }
            // 12. Let planeSize be the product of multiplying computedLayout's destinationStride and sourceHeight.
            // 13. Let planeEnd be the sum of planeSize and computedLayout's destinationOffset.
            // 14. If planeSize or planeEnd is greater than maximum range of unsigned long, return a TypeError.
            let end = layout
                .stride
                .checked_mul(rows)
                .and_then(|n| layout.offset.checked_add(n))
                .ok_or_else(invalid)?;
            // 15. Append planeEnd to endOffsets.
            // 16. Assign the maximum of minAllocationSize and planeEnd to minAllocationSize.
            size = size.max(end);
            // 17. Let earlierPlaneIndex be 0.
            // 18. While earlierPlaneIndex is less than planeIndex.
            //     1. Let earlierLayout be computedLayouts[earlierPlaneIndex].
            //     2. If endOffsets[planeIndex] is less than or equal to earlierLayout's destinationOffset or if
            //        endOffsets[earlierPlaneIndex] is less than or equal to computedLayout's destinationOffset,
            //        continue.
            //     3. Otherwise, return a TypeError.
            //     4. Increment earlierPlaneIndex by 1.
            if intervals.iter().any(|&(a, b)| layout.offset < b && end > a) {
                return Err(invalid());
            }
            intervals.push((layout.offset, end));
            // 19. Append computedLayout to computedLayouts.
            // 20. Increment planeIndex by 1.
            planes.push(Plane {
                layout,
                rows,
                row_bytes,
                sx,
                sy,
                sample_bytes,
            });
        }
        // 8. Let combinedLayout be a new combined buffer layout, initialized as follows:
        //     1. Assign computedLayouts to computedLayouts.
        //     2. Assign minAllocationSize to allocationSize.
        // 9. Return combinedLayout.
        Ok(Self { planes, size })
    }

    pub fn allocate(&self) -> WebIdlResult<Vec<u8>> {
        let mut result = Vec::new();
        result
            .try_reserve_exact(self.size as usize)
            .map_err(|_| unavailable())?;
        result.resize(self.size as usize, 0);
        Ok(result)
    }
}
