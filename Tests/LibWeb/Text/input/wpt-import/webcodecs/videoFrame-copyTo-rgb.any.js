// META: global=window,dedicatedworker
// META: script=/webcodecs/videoFrame-utils.js
// META: script=/webcodecs/video-encoder-utils.js

const smpte170m = {
  matrix: 'smpte170m',
  primaries: 'smpte170m',
  transfer: 'smpte170m',
  fullRange: false
};
const bt709 = {
  matrix: 'bt709',
  primaries: 'bt709',
  transfer: 'bt709',
  fullRange: false
};
const bt709RgbMatrix = {
  matrix: 'rgb',
  primaries: 'bt709',
  transfer: 'bt709',
  fullRange: true,
};

function compareColors(actual, expected, tolerance, msg) {
  let channel = ['R', 'G', 'B', 'A'];
  for (let i = 0; i < 4; i++) {
    assert_approx_equals(
        actual[i], expected[i], tolerance,
        `${msg} ${channel[i]}: actual: ${actual[i]} expected: ${expected[i]}`);
  }
}

// As per https://w3c.github.io/webcodecs/#videoframe-pick-color-space, we use https://w3c.github.io/webcodecs/#rec709-color-space as default YUV color space.
const kDefaultYUVColorSpace = {matrix: 'bt709', fullRange: false};

// Converts RGB to the YUV values that a frame using `colorSpace` decodes back to the same RGB.
function rgb2yuv(r, g, b, colorSpace) {
  const {matrix, fullRange} = colorSpace ?? kDefaultYUVColorSpace;
  // smpte170m uses the BT.601 matrix.
  const [kr, kb] = matrix === 'bt709' ? [0.2126, 0.0722] : [0.299, 0.114];
  const kg = 1 - kr - kb;

  const yPrime = kr * r + kg * g + kb * b;  // [0, 255]
  const cb = (b - yPrime) / (2 * (1 - kb));  // [-127.5, 127.5]
  const cr = (r - yPrime) / (2 * (1 - kr));  // [-127.5, 127.5]

  const clamp8 = x => Math.max(0, Math.min(255, Math.round(x)));
  if (fullRange) {
    return {y: clamp8(yPrime), u: clamp8(128 + cb), v: clamp8(128 + cr)};
  }

  // Limited range: Y is in [16, 235], U and V are in [16, 240].
  return {
    y: clamp8(16 + yPrime * 219 / 255),
    u: clamp8(128 + cb * 224 / 255),
    v: clamp8(128 + cr * 224 / 255),
  };
}

const kColors = {
  yellow: {r: 0xFF, g: 0xFF, b: 0x00},
  red: {r: 0xFF, g: 0x00, b: 0x00},
  blue: {r: 0x00, g: 0x00, b: 0xFF},
  green: {r: 0x00, g: 0xFF, b: 0x00},
  pink: {r: 0xFF, g: 0x78, b: 0xFF},
  magenta: {r: 0xFF, g: 0x00, b: 0xFF},
  black: {r: 0x00, g: 0x00, b: 0x00},
  white: {r: 0xFF, g: 0xFF, b: 0xFF},
};
const kYUVColorNames =
    ['yellow', 'red', 'blue', 'green', 'magenta', 'black', 'white', 'pink'];
const kRGBXColorNames = ['yellow', 'red', 'blue', 'green', 'black', 'white'];

// The bytes of color, a kColors-like {r, g, b}, in an RGB pixel format, with
// the given fourth byte.
function rgbPixelBytes(color, format, fourthByte = 255) {
  return format.startsWith('BGR') ? [color.b, color.g, color.r, fourthByte] :
                                    [color.r, color.g, color.b, fourthByte];
}

// Returns a 4:2:0 frame of the given size whose pixel at (x, y) has the color
// colorAt(x, y). The format is 'I420', which stores U and V in two separate
// planes, or 'NV12', which interleaves them in one plane as U, V pairs. With
// alphaAt, the frame is I420A and the pixel at (x, y) has the alpha
// alphaAt(x, y).
function makeYUV420Frame(format, size, colorAt, colorSpace, alphaAt) {
  assert_true(
      format === 'I420' || (format === 'NV12' && !alphaAt),
      `Unsupported format ${format}`);
  const {width, height} = size;
  const init = {
    format: alphaAt ? 'I420A' : format,
    timestamp: 0,
    codedWidth: width,
    codedHeight: height,
  };
  if (colorSpace)
    init.colorSpace = colorSpace;
  const yuvAt = (x, y) => {
    const color = colorAt(x, y);
    return rgb2yuv(color.r, color.g, color.b, colorSpace);
  };
  // A chroma sample covers 2x2 luma samples; at an odd edge it covers only the
  // last column or row.
  const chromaWidth = Math.ceil(width / 2);
  const chromaHeight = Math.ceil(height / 2);
  const lumaSize = width * height;
  const chromaSize = chromaWidth * chromaHeight;
  const alphaOffset = lumaSize + chromaSize * 2;
  const data = new Uint8Array(alphaOffset + (alphaAt ? lumaSize : 0));
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      data[y * width + x] = yuvAt(x, y).y;
      if (alphaAt)
        data[alphaOffset + y * width + x] = alphaAt(x, y);
    }
  }
  for (let y = 0; y < chromaHeight; y++) {
    for (let x = 0; x < chromaWidth; x++) {
      const yuv = yuvAt(x * 2, y * 2);
      if (format === 'NV12') {
        data[lumaSize + (y * chromaWidth + x) * 2] = yuv.u;
        data[lumaSize + (y * chromaWidth + x) * 2 + 1] = yuv.v;
      } else {
        data[lumaSize + y * chromaWidth + x] = yuv.u;
        data[lumaSize + chromaSize + y * chromaWidth + x] = yuv.v;
      }
    }
  }
  return new VideoFrame(data, init);
}

function makeI420Frame(size, colorAt, colorSpace, alphaAt) {
  return makeYUV420Frame('I420', size, colorAt, colorSpace, alphaAt);
}

// Returns a frame of the given size and RGB pixel format whose pixel at (x, y)
// has the color colorAt(x, y). The fourth byte is an opaque alpha for RGBA and
// BGRA, and for RGBX and BGRX a padding byte, which is not alpha.
function makeRGBFrame(format, size, colorAt, colorSpace) {
  const {width, height} = size;
  const init = {format, timestamp: 0, codedWidth: width, codedHeight: height};
  if (colorSpace)
    init.colorSpace = colorSpace;
  const fourthByte = format.endsWith('X') ? 0 : 255;
  const data = new Uint8Array(width * height * 4);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      data.set(rgbPixelBytes(colorAt(x, y), format, fourthByte),
               (y * width + x) * 4);
    }
  }
  return new VideoFrame(data, init);
}

async function testFrame(frame, colorSpace, pixelFormat) {
  const width = frame.visibleRect.width;
  const height = frame.visibleRect.height;
  let frame_message = 'Frame: ' + JSON.stringify({
    format: frame.format,
    width: width,
    height: height,
    matrix: frame.colorSpace?.matrix,
    primaries: frame.colorSpace?.primaries,
    transfer: frame.colorSpace?.transfer,
  });
  const cnv = new OffscreenCanvas(width, height);
  const ctx =
      cnv.getContext('2d', {colorSpace: colorSpace, willReadFrequently: true});

  // Read VideoFrame pixels via copyTo()
  let imageData = ctx.createImageData(width, height);
  let copy_to_buf = imageData.data.buffer;
  let layout = null;
  try {
    const options = {
      rect: {x: 0, y: 0, width: width, height: height},
      format: pixelFormat,
      colorSpace: colorSpace
    };
    assert_equals(frame.allocationSize(options), copy_to_buf.byteLength);
    layout = await frame.copyTo(copy_to_buf, options);
  } catch (e) {
    assert_unreached(`copyTo() failure: ${e}`);
    return;
  }
  if (layout.length != 1) {
    assert_unreached('Conversion to RGB is not supported by the browser');
    return;
  }

  // Read VideoFrame pixels via drawImage()
  ctx.drawImage(frame, 0, 0, width, height, 0, 0, width, height);
  imageData = ctx.getImageData(0, 0, width, height, {colorSpace: colorSpace});
  let get_image_buf = imageData.data.buffer;

  // Compare!
  let tolerance = 1;
  if (!frame.format.startsWith('BGR') && !frame.format.startsWith('RGB')) {
    // We increase the tolerance in case we have to do YUV -> RGB conversion.
    tolerance++;
  }
  for (let i = 0; i < copy_to_buf.byteLength; i += 4) {
    if (pixelFormat.startsWith('BGR')) {
      // getImageData() always gives us RGB, we need to swap bytes before
      // comparing them with BGR.
      new Uint8Array(get_image_buf, i, 3).reverse();
    }
    compareColors(
        new Uint8Array(copy_to_buf, i, 4), new Uint8Array(get_image_buf, i, 4),
        tolerance, frame_message + ` Mismatch at offset ${i}`);
  }
}

function test_4x4_YUV420_frames(format) {
  for (let colorSpace of ['srgb', 'display-p3']) {
    for (let pixelFormat of ['RGBA', 'RGBX', 'BGRA', 'BGRX']) {
      for (let frameColorSpace of [null, smpte170m, bt709]) {
        const frameColorSpaceName = frameColorSpace? frameColorSpace.primaries : "null";
        for (const colorName of kYUVColorNames) {
          promise_test(async t => {
            const frame = makeYUV420Frame(
                format, {width: 4, height: 4}, () => kColors[colorName],
                frameColorSpace);
            t.add_cleanup(() => frame.close());
            await testFrame(frame, colorSpace, pixelFormat);
          }, `Convert 4x4 ${frameColorSpaceName} ${colorName} ${format} frame to ${pixelFormat} / ${colorSpace}`);
        }
      }
    }
  }
}
test_4x4_YUV420_frames('I420');
test_4x4_YUV420_frames('NV12');

function test_NV12_matches_I420() {
  const size = {width: 16, height: 8};
  // Red rises and blue falls across the columns, so U falls and V rises from
  // block to block along a row, and green falls down the rows, so each row of
  // blocks differs from the next. Every component stays within [0, 255] in a
  // 16x8 frame.
  const colorAt = (x, y) =>
      ({r: 40 + 12 * x, g: 200 - 20 * y, b: 230 - 10 * x});
  for (const pixelFormat of ['RGBA', 'RGBX', 'BGRA', 'BGRX']) {
    promise_test(async t => {
      const i420 = makeYUV420Frame('I420', size, colorAt, bt709);
      t.add_cleanup(() => i420.close());
      const nv12 = makeYUV420Frame('NV12', size, colorAt, bt709);
      t.add_cleanup(() => nv12.close());
      const options = {format: pixelFormat, colorSpace: 'srgb'};
      const expected = new Uint8Array(i420.allocationSize(options));
      await i420.copyTo(expected, options);
      const actual = new Uint8Array(nv12.allocationSize(options));
      await nv12.copyTo(actual, options);
      for (let i = 0; i < actual.length; i += 4) {
        const pixel = i / 4;
        compareColors(
            actual.subarray(i, i + 4), expected.subarray(i, i + 4),
            /* tolerance */ 1,
            `Mismatch at (${pixel % size.width}, ` +
                `${Math.floor(pixel / size.width)})`);
      }
    }, `Convert 16x8 bt709 NV12 frame to ${pixelFormat} / srgb like the I420 frame with the same samples`);
  }
}
test_NV12_matches_I420();

function test_4x4_RGB_frames() {
  for (let colorSpace of ['srgb', 'display-p3']) {
    for (let pixelFormat of ['RGBA', 'RGBX', 'BGRA', 'BGRX']) {
      for (let frameColorSpace of [null, smpte170m, bt709]) {
        const frameColorSpaceName = frameColorSpace? frameColorSpace.primaries : "null";
        for (const colorName of kRGBXColorNames) {
          promise_test(async t => {
            const frame = makeRGBFrame(
                'RGBX', {width: 4, height: 4}, () => kColors[colorName],
                frameColorSpace);
            t.add_cleanup(() => frame.close());
            await testFrame(frame, colorSpace, pixelFormat);
          }, `Convert 4x4 ${frameColorSpaceName} ${colorName} RGBX frame to ${pixelFormat} / ${colorSpace}`);
        }
      }
    }
  }
}
test_4x4_RGB_frames();


function test_4color_canvas_frames() {
  for (let colorSpace of ['srgb', 'display-p3']) {
    for (let pixelFormat of ['RGBA', 'RGBX', 'BGRA', 'BGRX']) {
      promise_test(async t => {
        const frame = createFrame(32, 16);
        await testFrame(frame, colorSpace, pixelFormat);
        frame.close();
      }, `Convert 4-color canvas frame to ${pixelFormat} / ${colorSpace}`);
    }
  }
}
test_4color_canvas_frames();

promise_test(async t => {
  let pixelFormat = 'RGBA'
  const init = {format: 'RGBA', timestamp: 0, codedWidth: 4, codedHeight: 4};
  const src_data = new Uint32Array(init.codedWidth * init.codedHeight);
  src_data.fill(0xFFFFFFFF);
  const offset = 5;
  const stride = 40;
  const dst_data = new Uint8Array(offset + stride * init.codedHeight);
  const options = {
    format: pixelFormat,
    layout: [
      {offset: offset, stride: stride},
    ]
  };
  const frame = new VideoFrame(src_data, init);
  await frame.copyTo(dst_data, options)
  assert_false(dst_data.slice(0, offset).some(e => e != 0), 'offset');
  for (let row = 0; row < init.codedHeight; ++row) {
    let width = init.codedWidth * 4;
    const row_data =
        dst_data.slice(offset + stride * row, offset + stride * row + width);
    const margin_data = dst_data.slice(
        offset + stride * row + width, offset + stride * (row + 1));

    assert_false(
        row_data.some(e => e != 0xFF),
        `unexpected data in row ${row} [${row_data}]`);
    assert_false(
        margin_data.some(e => e != 0),
        `unexpected margin in row ${row} [${margin_data}]`);
  }

  frame.close();
}, `copyTo() with layout`);

function test_unsupported_pixel_formats() {
  const kUnsupportedFormats = [
    'I420', 'I420P10', 'I420P12', 'I420A', 'I422', 'I422A', 'I444', 'I444A',
    'NV12'
  ];

  for (let pixelFormat of kUnsupportedFormats) {
    promise_test(async t => {
      const init =
          {format: 'RGBX', timestamp: 0, codedWidth: 4, codedHeight: 4};
      const data = new Uint32Array(16);
      const options = {format: pixelFormat};
      const frame = new VideoFrame(data, init);
      assert_throws_dom(
        'NotSupportedError', () => frame.allocationSize(options));
      await promise_rejects_dom(
          t, 'NotSupportedError', frame.copyTo(data, options))
      frame.close();
    }, `Unsupported format ${pixelFormat}`);
  }
}
test_unsupported_pixel_formats();

// Suppose colorAt(x, y) gives the color at coded position (x, y) of a frame F,
// and croppedFrame C is a VideoFrame made from the cropRegion of F. Returns a
// function giving the color of C at its coded position (x, y), which is the
// color of F at the corresponding position. C may number its coded pixels
// differently from F, for example by keeping only its visible region, so the
// positions correspond through C's visible rect, which shows cropRegion of F.
function colorShownBy(croppedFrame, cropRegion, colorAt) {
  const visible = croppedFrame.visibleRect;
  return (x, y) =>
      colorAt(cropRegion.x + x - visible.x, cropRegion.y + y - visible.y);
}

// Copies options.rect of frame, or its visible rect, to options.format, which
// must be an RGB format, and checks each copied pixel against expectedAt(x, y),
// the bytes expected at coded position (x, y) of frame. The rect must lie in
// the visible rect.
async function copyToRGBAndCheck(
    frame, options, expectedAt, label, tolerance = 0) {
  const visible = frame.visibleRect;
  const rect = options.rect ?? visible;
  assert_true(
      rect.x >= visible.x && rect.y >= visible.y &&
          rect.x + rect.width <= visible.x + visible.width &&
          rect.y + rect.height <= visible.y + visible.height,
      `${label}: the copied rect lies in the visible rect`);
  assert_equals(
      frame.allocationSize(options), rect.width * rect.height * 4,
      `${label}: allocationSize`);
  const data = new Uint8Array(frame.allocationSize(options));
  const layout = await frame.copyTo(data, options);
  assert_equals(layout.length, 1, `${label}: plane count`);
  const {offset, stride} = layout[0];
  for (let y = 0; y < rect.height; y++) {
    for (let x = 0; x < rect.width; x++) {
      const i = offset + y * stride + x * 4;
      compareColors(
          data.subarray(i, i + 4), expectedAt(rect.x + x, rect.y + y),
          tolerance, `${label}: pixel (${x},${y})`);
    }
  }
}

function containsPoint(rect, x, y) {
  return x >= rect.x && x < rect.x + rect.width &&
      y >= rect.y && y < rect.y + rect.height;
}

function positionColor(x, y) {
  return {r: x, g: y, b: (x + y) & 0xff};
}

for (const [size, crop] of [
  [{width: 16, height: 16}, {x: 4, y: 4, width: 8, height: 8}],
  [{width: 16, height: 16}, {x: 3, y: 5, width: 9, height: 7}],
]) {
  const sizeLabel = `${size.width}x${size.height}`;
  const cropLabel = `{x:${crop.x}, y:${crop.y}, ${crop.width}x${crop.height}}`;
  for (const format of ['RGBA', 'BGRA']) {
    promise_test(async t => {
      const frame = makeRGBFrame('RGBA', size, positionColor);
      t.add_cleanup(() => frame.close());
      const cropped = new VideoFrame(frame, {visibleRect: crop});
      t.add_cleanup(() => cropped.close());
      const visible = cropped.visibleRect;
      const {x, y, width, height} = visible;
      assert_equals(width, crop.width, 'visibleRect.width');
      assert_equals(height, crop.height, 'visibleRect.height');
      const copyRects = [
        ['the default rect', undefined],
        ['rect = visibleRect', visible],
        ['a rect inside visibleRect',
         {x: x + 2, y: y + 2, width: width - 4, height: height - 4}],
      ];
      const expectedAt = colorShownBy(
          cropped, crop, (x, y) => rgbPixelBytes(positionColor(x, y), format));
      for (const [name, rect] of copyRects) {
        await copyToRGBAndCheck(cropped, {format, rect}, expectedAt, name);
      }
    }, `copyTo() of a ${sizeLabel} RGBA frame cropped to ${cropLabel}, ` +
           `to ${format}`);
  }
}

promise_test(async t => {
  const size = {width: 16, height: 16};
  const crop = {x: 4, y: 4, width: 8, height: 8};
  // Green has only the channel values 0 and 255, which every transfer function
  // maps to themselves, so the color space conversion keeps it.
  const greenInCrop = (x, y) =>
      containsPoint(crop, x, y) ? kColors.green : kColors.red;
  const frame = makeRGBFrame('RGBA', size, greenInCrop, bt709RgbMatrix);
  t.add_cleanup(() => frame.close());
  const cropped = new VideoFrame(frame, {visibleRect: crop});
  t.add_cleanup(() => cropped.close());
  // The frame's own pixel format is requested, so the srgb color space is the
  // only conversion.
  const visible = cropped.visibleRect;
  const {x, y, width, height} = visible;
  assert_equals(width, crop.width, 'visibleRect.width');
  assert_equals(height, crop.height, 'visibleRect.height');
  const copyRects = [
    ['the default rect', undefined],
    ['rect = visibleRect', visible],
    ['a rect inside visibleRect',
     {x: x + 2, y: y + 2, width: width - 4, height: height - 4}],
  ];
  const expectedAt = colorShownBy(
      cropped, crop, (x, y) => rgbPixelBytes(greenInCrop(x, y), 'RGBA'));
  for (const [name, rect] of copyRects) {
    await copyToRGBAndCheck(
        cropped, {format: 'RGBA', colorSpace: 'srgb', rect}, expectedAt, name,
        1);
  }
}, 'copyTo() of a cropped RGBA frame, converted from a bt709 transfer to srgb');

for (const withAlpha of [false, true]) {
  for (const format of ['RGBA', 'BGRA']) {
    promise_test(async t => {
      const size = {width: 16, height: 16};
      const crop = {x: 4, y: 4, width: 8, height: 8};
      // White and black both have neutral chroma, so the crop edges do not
      // depend on how chroma is upsampled.
      const whiteInCrop = (x, y) =>
          containsPoint(crop, x, y) ? kColors.white : kColors.black;
      const alphaAt = withAlpha ?
          (x, y) => (containsPoint(crop, x, y) ? 255 : 0) :
          undefined;
      const frame = makeI420Frame(size, whiteInCrop, bt709, alphaAt);
      t.add_cleanup(() => frame.close());
      const cropped = new VideoFrame(frame, {visibleRect: crop});
      t.add_cleanup(() => cropped.close());
      const expectedAt = colorShownBy(
          cropped, crop,
          (x, y) => rgbPixelBytes(
              whiteInCrop(x, y), format, alphaAt ? alphaAt(x, y) : 255));
      const visible = cropped.visibleRect;
      const {x, y, width, height} = visible;
      assert_equals(width, crop.width, 'visibleRect.width');
      assert_equals(height, crop.height, 'visibleRect.height');
      const copyRects = [
        ['the default rect', undefined],
        ['rect = visibleRect', visible],
        ['a rect inside visibleRect',
         {x: x + 2, y: y + 2, width: width - 4, height: height - 4}],
      ];
      for (const [name, rect] of copyRects) {
        await copyToRGBAndCheck(cropped, {format, rect}, expectedAt, name, 2);
      }
    }, `copyTo() of a cropped ${withAlpha ? 'I420A' : 'I420'} frame, ` +
           `to ${format}`);
  }
}

promise_test(async t => {
  const frame = makeI420Frame({width: 3, height: 3}, () => kColors.red);
  t.add_cleanup(() => frame.close());
  // Red's 8-bit limited-range YUV converts back to RGB with an error of up to
  // 3.
  await copyToRGBAndCheck(
      frame, {format: 'RGBA'}, () => rgbPixelBytes(kColors.red, 'RGBA'),
      'the default rect', 3);
}, 'copyTo() of a 3x3 I420 frame, to RGBA');

for (const format of ['RGBA', 'BGRA']) {
  promise_test(async t => {
    const size = {width: 16, height: 16};
    const crop = {x: 4, y: 4, width: 8, height: 8};
    const canvas = new OffscreenCanvas(size.width, size.height);
    const ctx = canvas.getContext('2d');
    const image = ctx.createImageData(size.width, size.height);
    for (let y = 0; y < size.height; y++) {
      for (let x = 0; x < size.width; x++) {
        image.data.set(
            rgbPixelBytes(positionColor(x, y), 'RGBA'),
            (y * size.width + x) * 4);
      }
    }
    ctx.putImageData(image, 0, 0);

    const withVisibleRect =
        new VideoFrame(canvas, {timestamp: 0, visibleRect: crop});
    t.add_cleanup(() => withVisibleRect.close());
    const whole = new VideoFrame(canvas, {timestamp: 0});
    t.add_cleanup(() => whole.close());
    const cropped = new VideoFrame(whole, {visibleRect: crop});
    t.add_cleanup(() => cropped.close());
    for (const [frameName, frame] of [
             ['a canvas frame with a visibleRect', withVisibleRect],
             ['a crop of a canvas frame', cropped],
    ]) {
      const visible = frame.visibleRect;
      const {x, y, width, height} = visible;
      assert_equals(width, crop.width, 'visibleRect.width');
      assert_equals(height, crop.height, 'visibleRect.height');
      const copyRects = [
        ['the default rect', undefined],
        ['rect = visibleRect', visible],
        ['a rect inside visibleRect',
         {x: x + 2, y: y + 2, width: width - 4, height: height - 4}],
      ];
      const expectedAt = colorShownBy(
          frame, crop, (x, y) => rgbPixelBytes(positionColor(x, y), format));
      for (const [name, rect] of copyRects) {
        await copyToRGBAndCheck(
            frame, {format, rect}, expectedAt, `${frameName}, ${name}`);
      }
    }
  }, `copyTo() of a cropped canvas frame, to ${format}`);
}
