// resources/halves.svg is 200x100: blue on the left half, lime (or the --right link parameter)
// on the right half. VIEW selects the right half, a 100x100 square, which the default
// preserveAspectRatio (xMidYMid meet) centers in the 200x100 viewport. In canvas pixels:
//   x = 75 and 125 show the right half, and x = 175 is past the end of the image.
const VIEW = '#svgView(viewBox(100,0,100,100))';

const BLUE = [0, 0, 255, 255];
const LIME = [0, 255, 0, 255];
const FUCHSIA = [255, 0, 255, 255];
const TRANSPARENT = [0, 0, 0, 0];

const SVG_URL = new URL('halves.svg', document.currentScript.src).href;

function svgURL(tag, fragment = '') {
  return SVG_URL + '?' + tag + fragment;
}

function loadImage(url, { attach = false, style = '' } = {}) {
  return new Promise((resolve, reject) => {
    const img = attach ? document.createElement('img') : new Image();
    img.onload = () => resolve(img);
    img.onerror = () => reject(new Error('failed to load ' + url));
    if (attach) {
      img.setAttribute('style', style);
      document.body.appendChild(img);
    }
    img.src = url;
  });
}

function canvasForImage() {
  const canvas = document.createElement('canvas');
  canvas.width = 200;
  canvas.height = 100;
  return canvas;
}

function assertPixels(canvas, expected) {
  for (const [x, color] of Object.entries(expected))
    _assertPixelApprox(canvas, Number(x), 50, ...color, 2);
}

function assertView(canvas, right = LIME) {
  assertPixels(canvas, { 75: right, 125: right, 175: TRANSPARENT });
}

function assertNoView(canvas, right = LIME) {
  assertPixels(canvas, { 25: BLUE, 75: BLUE, 125: right, 175: right });
}
