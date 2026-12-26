// Fills the page with boxes that paint through every kind of clip, effect and nested space.
document.head.insertAdjacentHTML(
    "beforeend",
    `<style>
    body { margin: 0; }
    #page { position: relative; width: 780px; height: 580px; overflow: hidden; font: 16px/20px SerenitySans; }
    #page > .box { width: 120px; height: 90px; }
    .box { position: absolute; z-index: 0; }
    .fill { width: 110px; height: 80px; background: linear-gradient(45deg, red, blue); }
    .stripes { background: repeating-linear-gradient(90deg, orange 0 10px, green 10px 20px); }
    .scroller { width: 110px; height: 80px; overflow: scroll; scrollbar-width: none; contain: paint; }
    .sticky { position: sticky; top: 5px; height: 20px; background: yellow; }
</style>`
);
document.body.insertAdjacentHTML(
    "beforeend",
    `<svg width="0" height="0" style="position: absolute">
    <filter id="filter"><feFlood flood-color="lime" x="25%" y="25%" width="50%" height="50%" result="flood"/>
        <feMerge><feMergeNode in="SourceGraphic"/><feMergeNode in="flood"/></feMerge></filter>
    <mask id="mask"><circle cx="50" cy="40" r="30" fill="white"/></mask>
    <clipPath id="clip"><rect x="10" y="20" width="60" height="40" transform="rotate(10)"/></clipPath>
</svg>
<div id="page">
    <div class="box"><div style="border: 3px dashed; border-radius: 12px; box-shadow: 4px 4px 3px gray; width: 90px">
        <span style="text-shadow: 2px 2px gray; text-decoration: underline wavy red">Moved text</span></div></div>
    <div class="box"><div class="fill" style="overflow: hidden; border-radius: 20px"><div class="fill stripes" style="margin: 15px"></div></div></div>
    <div class="box"><div class="fill" style="clip-path: circle(34.7px at 50px 40px)"></div></div>
    <div class="box"><div class="fill" style="mask-image: linear-gradient(black, transparent)"></div></div>
    <div class="box"><div class="fill" style="filter: url(#filter)"></div></div>
    <div class="box"><div class="fill stripes"><div class="fill" style="background: none; backdrop-filter: invert(1); width: 50px"></div></div></div>
    <div class="box"><div class="scroller"><div class="sticky">Stuck</div><div class="fill stripes" style="height: 300px"><div style="contain: paint"><div style="overflow: hidden; border-radius: 15px; width: 60px; height: 100px; background: blue"><div class="fill" style="background: red"></div></div></div></div></div></div>
    <div class="box"><svg width="110" height="80" viewBox="0 0 50 40"><linearGradient id="gradient"><stop stop-color="red"/><stop offset="1" stop-color="cyan"/></linearGradient>
        <g transform="translate(5 5) rotate(10)" mask="url(#mask)"><rect width="40" height="30" fill="url(#gradient)" stroke="black"/></g><text x="5" y="35" font-size="10">SVG</text></svg></div>
    <div class="box"><div class="fill" style="padding: 7px 0 0 9px; width: 100px; height: 70px"><div class="box fill stripes" style="left: 20px; top: 30px; width: 60px; height: 40px"><div class="box" style="left: 5px; top: 5px; background: white">Nested</div></div></div></div>
    <div class="box" style="perspective: 200px"><div class="fill" style="transform: rotateY(40deg)"></div></div>
    <div class="box"><div class="fill" style="background: radial-gradient(circle at 30px 30px, white, black 60px)"></div></div>
    <div class="box"><div class="fill" style="background: conic-gradient(from 45deg at 40px 40px, red, lime, blue, red)"></div></div>
    <div class="box stays"><div class="fill" style="mask: url(#mask)"></div></div>
    <div class="box stays"><div class="fill" style="clip-path: url(#clip)"></div></div>
    <div class="box"><div class="fill" style="border: 10px solid; border-image: linear-gradient(red, blue) 10; box-sizing: border-box; outline: 3px dotted green"></div></div>
    <div class="box"><div class="fill" style="background: url('data:image/svg+xml,<svg xmlns=%22http://www.w3.org/2000/svg%22 width=%2220%22 height=%2220%22><circle cx=%2210%22 cy=%2210%22 r=%228%22/></svg>')"></div></div>
</div>`
);
const boxes = [...document.querySelectorAll("#page > .box")];

function placeBoxes(offset) {
    boxes.forEach((box, index) => {
        // FIXME: Move all of the boxes once the ink overflow of a box with an SVG mask or clip path is recalculated when it
        //        moves, which debug builds assert.
        const offsetOfBox = box.classList.contains("stays") ? 0 : offset;
        box.style.left = `${offsetOfBox + 15 + (index % 5) * 150.25}px`;
        box.style.top = `${offsetOfBox + 12 + Math.floor(index / 5) * 140.5}px`;
    });
}

for (const scroller of document.querySelectorAll(".scroller")) scroller.scrollTop = 40;
