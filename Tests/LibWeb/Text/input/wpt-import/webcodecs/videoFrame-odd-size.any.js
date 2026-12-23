// META: global=window,dedicatedworker
// META: script=/webcodecs/videoFrame-utils.js

test(t => {
  let fmt = 'I420';
  let vfInit = {
    format: fmt,
    timestamp: 1234,
    codedWidth: 3,
    codedHeight: 3,
    visibleRect: {x: 0, y: 0, width: 3, height: 3},
  };
  let data = new Uint8Array([
    1, 2, 3, 4, 5, 6, 7, 8, 9,  // y
    1, 2, 3, 4,                 // u
    1, 2, 3, 4,                 // v
  ]);
  let frame = new VideoFrame(data, vfInit);
  assert_equals(frame.format, fmt, 'format');
  assert_equals(frame.visibleRect.x, 0, 'visibleRect.x');
  assert_equals(frame.visibleRect.y, 0, 'visibleRect.y');
  assert_equals(frame.visibleRect.width, 3, 'visibleRect.width');
  assert_equals(frame.visibleRect.height, 3, 'visibleRect.height');
  frame.close();
}, 'Test I420 VideoFrame construction with odd coded size');

promise_test(async t => {
  const init = {
    format: 'I420',
    timestamp: 0,
    codedWidth: 3,
    codedHeight: 3,
  };
  const buf = new Uint8Array([
    1, 2, 3, 4, 5, 6, 7, 8, 9,  // y
    10, 11, 12, 13,             // u
    14, 15, 16, 17,             // v
  ]);
  const expectedLayout = [
    {offset: 0, stride: 3},
    {offset: 9, stride: 2},
    {offset: 13, stride: 2},
  ];
  const frame = new VideoFrame(buf, init);
  assert_equals(frame.allocationSize(), buf.length, 'allocationSize()');
  const data = new Uint8Array(buf.length);
  const layout = await frame.copyTo(data);
  assert_layout_equals(layout, expectedLayout);
  assert_buffer_equals(data, buf);
}, 'Test I420 copyTo with odd coded size.');

// Sub-sampled planes have ceil(codedWidth / 2) samples per row and
// ceil(codedHeight / 2) rows. Each case's data is tightly packed, so copyTo()
// returns it unchanged.
const kOddCodedSizes = [
  {
    format: 'I420', codedWidth: 1, codedHeight: 1,
    layout: [{offset: 0, stride: 1}, {offset: 1, stride: 1},
             {offset: 2, stride: 1}],
    allocationSize: 3,
  },
  {
    format: 'I420', codedWidth: 3, codedHeight: 2,
    layout: [{offset: 0, stride: 3}, {offset: 6, stride: 2},
             {offset: 8, stride: 2}],
    allocationSize: 10,
  },
  {
    format: 'I420', codedWidth: 2, codedHeight: 3,
    layout: [{offset: 0, stride: 2}, {offset: 6, stride: 1},
             {offset: 8, stride: 1}],
    allocationSize: 10,
  },
  {
    format: 'I420A', codedWidth: 3, codedHeight: 3,
    layout: [{offset: 0, stride: 3}, {offset: 9, stride: 2},
             {offset: 13, stride: 2}, {offset: 17, stride: 3}],
    allocationSize: 26,
  },
  {
    format: 'NV12', codedWidth: 3, codedHeight: 3,
    layout: [{offset: 0, stride: 3}, {offset: 9, stride: 4}],
    allocationSize: 17,
  },
  {
    format: 'NV12', codedWidth: 3, codedHeight: 2,
    layout: [{offset: 0, stride: 3}, {offset: 6, stride: 4}],
    allocationSize: 10,
  },
  {
    format: 'NV12', codedWidth: 2, codedHeight: 3,
    layout: [{offset: 0, stride: 2}, {offset: 6, stride: 2}],
    allocationSize: 10,
  },
];

for (const {format, codedWidth, codedHeight, layout, allocationSize} of
         kOddCodedSizes) {
  promise_test(async t => {
    const buf = new Uint8Array(allocationSize).map((_, i) => i + 1);
    const frame =
        new VideoFrame(buf, {format, timestamp: 0, codedWidth, codedHeight});
    t.add_cleanup(() => frame.close());
    assert_equals(frame.format, format, 'format');
    // The user agent may allocate a larger coded size.
    assert_greater_than_equal(frame.codedWidth, codedWidth, 'codedWidth');
    assert_greater_than_equal(frame.codedHeight, codedHeight, 'codedHeight');
    assert_equals(frame.visibleRect.width, codedWidth, 'visibleRect.width');
    assert_equals(frame.visibleRect.height, codedHeight, 'visibleRect.height');
    assert_equals(frame.allocationSize(), allocationSize, 'allocationSize()');
    const data = new Uint8Array(allocationSize);
    assert_layout_equals(await frame.copyTo(data), layout);
    assert_buffer_equals(data, buf);
  }, `Test ${format} copyTo with odd coded size ${codedWidth}x${codedHeight}.`);
}

test(t => {
  const init = {format: 'I420', timestamp: 0, codedWidth: 3, codedHeight: 3};
  const y = {offset: 0, stride: 3};
  const u = {offset: 9, stride: 2};
  const v = {offset: 13, stride: 2};
  const data = new Uint8Array(17);

  const frame = new VideoFrame(data, {...init, layout: [y, u, v]});
  frame.close();

  assert_throws_js(TypeError, () => {
    new VideoFrame(data.slice(0, 16), init);
  }, 'data too small for rounded-up chroma planes');
  assert_throws_js(TypeError, () => {
    const u = {offset: 9, stride: 1};
    new VideoFrame(data, {...init, layout: [y, u, v]});
  }, 'u stride below the rounded-up chroma width');
  assert_throws_js(TypeError, () => {
    const v = {offset: 13, stride: 1};
    new VideoFrame(data, {...init, layout: [y, u, v]});
  }, 'v stride below the rounded-up chroma width');
}, 'Test I420 VideoFrame construction with odd coded size checks the layout.');

// A 5x5 I420 frame and its 3x3 region at (2, 2). Chroma column 2 and row 2
// cover only luma column 4 and row 4, the frame's last.
const kOddFrameInit = {
  format: 'I420',
  timestamp: 0,
  codedWidth: 5,
  codedHeight: 5,
};
const kOddFrameData = new Uint8Array([
  1,   2,   3,   4,   5,    // y
  6,   7,   8,   9,   10,
  11,  12,  13,  14,  15,
  16,  17,  18,  19,  20,
  21,  22,  23,  24,  25,
  101, 102, 103,            // u
  104, 105, 106,
  107, 108, 109,
  201, 202, 203,            // v
  204, 205, 206,
  207, 208, 209,
]);
const kOddFrameRegion = {x: 2, y: 2, width: 3, height: 3};
const kOddFrameRegionLayout = [
  {offset: 0, stride: 3},
  {offset: 9, stride: 2},
  {offset: 13, stride: 2},
];
const kOddFrameRegionData = new Uint8Array([
  13,  14,  15,  18,  19,  20,  23,  24,  25,  // y
  105, 106, 108, 109,                          // u
  205, 206, 208, 209,                          // v
]);

promise_test(async t => {
  const frame = new VideoFrame(kOddFrameData, kOddFrameInit);
  t.add_cleanup(() => frame.close());
  const options = {rect: kOddFrameRegion};
  assert_equals(
      frame.allocationSize(options), kOddFrameRegionData.length,
      'allocationSize()');
  const data = new Uint8Array(kOddFrameRegionData.length);
  const layout = await frame.copyTo(data, options);
  assert_layout_equals(layout, kOddFrameRegionLayout);
  assert_buffer_equals(data, kOddFrameRegionData);
}, 'Test I420 copyTo with a rect ending at an odd coded edge.');

promise_test(async t => {
  const frame = new VideoFrame(
      kOddFrameData, {...kOddFrameInit, visibleRect: kOddFrameRegion});
  t.add_cleanup(() => frame.close());
  assert_equals(
      frame.allocationSize(), kOddFrameRegionData.length, 'allocationSize()');
  const data = new Uint8Array(kOddFrameRegionData.length);
  const layout = await frame.copyTo(data);
  assert_layout_equals(layout, kOddFrameRegionLayout);
  assert_buffer_equals(data, kOddFrameRegionData);
}, 'Test I420 copyTo with a visibleRect ending at an odd coded edge.');

// An even-sized frame whose copied region has an odd width and height. Each
// chroma sample covers two columns and two rows, so a 3x3 region at x = 2 needs
// chroma columns 1-2 and rows 0-1, whose last column and row also cover luma
// outside the region.
const kEvenFrameLuma = [
  1,   2,   3,   4,   5,   6,
  7,   8,   9,   10,  11,  12,
  13,  14,  15,  16,  17,  18,
  19,  20,  21,  22,  23,  24,
];
const kEvenFrameU = [
  101, 102, 103,
  104, 105, 106,
];
const kEvenFrameV = [
  201, 202, 203,
  204, 205, 206,
];
const kEvenFrameInit = {timestamp: 0, codedWidth: 6, codedHeight: 4};
const kOddRegion = {x: 2, y: 0, width: 3, height: 3};
const kOddRegionLuma = [3, 4, 5, 9, 10, 11, 15, 16, 17];
const kOddRegionU = [102, 103, 105, 106];
const kOddRegionV = [202, 203, 205, 206];

function interleave(u, v) {
  return u.flatMap((sample, i) => [sample, v[i]]);
}

const kOddRegionCases = {
  I420: {
    frameData: [...kEvenFrameLuma, ...kEvenFrameU, ...kEvenFrameV],
    regionData: [...kOddRegionLuma, ...kOddRegionU, ...kOddRegionV],
    regionLayout: [
      {offset: 0, stride: 3},
      {offset: 9, stride: 2},
      {offset: 13, stride: 2},
    ],
  },
  NV12: {
    frameData: [...kEvenFrameLuma, ...interleave(kEvenFrameU, kEvenFrameV)],
    regionData: [...kOddRegionLuma, ...interleave(kOddRegionU, kOddRegionV)],
    regionLayout: [{offset: 0, stride: 3}, {offset: 9, stride: 4}],
  },
};

for (const [format, {frameData, regionData, regionLayout}] of Object.entries(
         kOddRegionCases)) {
  const init = {...kEvenFrameInit, format};
  const expected = new Uint8Array(regionData);

  promise_test(async t => {
    const frame = new VideoFrame(
        new Uint8Array(frameData), {...init, visibleRect: kOddRegion});
    t.add_cleanup(() => frame.close());
    assert_equals(frame.allocationSize(), expected.length, 'allocationSize()');
    const data = new Uint8Array(expected.length);
    const layout = await frame.copyTo(data);
    assert_layout_equals(layout, regionLayout);
    assert_buffer_equals(data, expected);
  }, `Test ${format} copyTo with odd-sized visibleRect.`);

  promise_test(async t => {
    const frame = new VideoFrame(new Uint8Array(frameData), init);
    t.add_cleanup(() => frame.close());
    const options = {rect: kOddRegion};
    assert_equals(
        frame.allocationSize(options), expected.length, 'allocationSize()');
    const data = new Uint8Array(expected.length);
    const layout = await frame.copyTo(data, options);
    assert_layout_equals(layout, regionLayout);
    assert_buffer_equals(data, expected);
  }, `Test ${format} copyTo with odd-sized rect.`);
}
