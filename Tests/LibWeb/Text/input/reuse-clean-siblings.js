// Scenarios for reusing the layouts of clean block-level siblings of a changed box. Each one sets up the stage, lays it
// out, changes it and lays it out again, then prints which boxes the layout reused and whether the result matches
// laying the whole tree out from scratch.
const reuseScenarios = [
    [
        "growing the first box",
        `<div id=a class=b></div><div id=b2 class=b></div><div id=b3 class=b>x</div>`,
        () => ($("a").style.height = "30px"),
    ],
    [
        "shrinking the first box to nothing",
        `<div id=a class=b></div><div id=b2 class=b></div><div id=b3 class=b>x</div>`,
        () => ($("a").style.height = "0"),
    ],
    [
        "removing the first box",
        `<div id=a class=b></div><div id=b2 class=b></div><div id=b3 class=b>x</div>`,
        () => $("a").remove(),
    ],
    [
        "a change that keeps the height",
        `<div id=a class=b>x</div><div id=b2 class=b></div>`,
        () => ($("a").textContent = "y"),
    ],
    [
        "a changed margin before the next box",
        `<div id=a class=b style="margin-bottom: 10px"></div><div id=b2 class=b style="margin-top: 20px"></div><div id=b3 class=b></div>`,
        () => ($("a").style.marginBottom = "40px"),
    ],
    [
        "an empty box that margins collapse through",
        `<div id=a class=b></div><div id=e style="margin: 5px 0"></div><div id=b3 class=b style="margin-top: 8px"></div>`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "negative margins",
        `<div id=a class=b></div><div id=b2 class=b style="margin-top: -5px"></div><div id=b3 class=b style="margin: -3px 0 7px"></div><div id=b4 class=b></div>`,
        () => ($("a").style.height = "25px"),
    ],
    [
        "a float before the changed box",
        `<div style="float: left; width: 50px; height: 50px"></div><div id=a class=b></div><div id=p>text text text text text text text text</div>`,
        () => ($("a").style.height = "60px"),
    ],
    [
        "a collapsed top margin moves siblings past a float",
        `<div style="padding-top: 1px"><div style="float: left; width: 40px; height: 31px"></div>
         <div><div id=a class=b style="margin-top: 16px"></div><div id=b2 style="margin-bottom: 5px"><span id=text>two</span></div>
         <div id=b3>three</div><div id=b4>four</div></div></div>`,
        () => ($("a").style.marginTop = "30px"),
        undefined,
        () => `text left ${$("text").offsetLeft - stage.offsetLeft}`,
    ],
    [
        "a float after the moved boxes",
        `<div id=a class=b></div><div id=b2 class=b></div><div style="float: left; width: 10px; height: 10px"></div><div id=b4>text</div>`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "a box with clearance",
        `<div id=a class=b></div><div id=c class=b style="clear: both"></div><div id=b3 class=b></div>`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "a percentage height",
        `<div style="height: 100px"><div id=a class=b></div><div id=pc style="height: 50%"></div><div id=b3 class=b></div></div>`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "a relatively positioned box",
        `<div id=a class=b></div><div id=r class=b style="position: relative; top: 10px"></div><div id=b3 class=b></div>`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "a percentage block inset",
        `<div style="height: 100px"><div id=a class=b></div><div id=r class=b style="position: relative; top: 10%"></div><div id=b3 class=b></div></div>`,
        () => ($("a").style.height = "20px"),
        undefined,
        () => `r top ${$("r").getBoundingClientRect().top - stage.getBoundingClientRect().top}`,
    ],
    [
        "an abspos box after the changed box",
        `<div id=a class=b></div><div style="position: absolute; width: 5px; height: 5px"></div><div id=b3 class=b></div>`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "an abspos box held by the moved box",
        `<div id=a class=b></div><div id=h class=b style="position: relative"><div style="position: absolute; top: 2px; width: 5px; height: 5px"></div></div><div id=b3 class=b></div>`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "an abspos box positioned by the container",
        `<div style="position: relative"><div id=a class=b></div><div id=h class=b><div style="position: absolute; top: 2px; width: 5px; height: 5px"></div></div><div id=b3 class=b></div></div>`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "an abspos box after a moved box",
        `<div id=a class=b></div><div id=b2 class=b></div><div id=ab style="position: absolute; width: 5px; height: 5px"></div><div id=b3 class=b></div>`,
        () => ($("a").style.height = "20px"),
        undefined,
        () => `ab top ${$("ab").offsetTop - stage.offsetTop}`,
    ],
    [
        "a column spanner after a changed box",
        `<div style="columns: 2"><div id=a class=b></div><div id=sp class=b style="column-span: all"></div><div id=b3 class=b></div><div id=b4 class=b></div></div>`,
        () => ($("a").style.height = "20px"),
        undefined,
        () => `sp top ${$("sp").offsetTop - stage.offsetTop}`,
    ],
    [
        "a new first list item",
        `<ul id=l style="margin: 0"><li>one</li><li>two</li><li>three</li></ul>`,
        () => $("l").prepend(Object.assign(document.createElement("li"), { textContent: "zero" })),
    ],
    [
        "a new first ordered list item",
        `<ol id=l style="margin: 0"><li>one</li><li>two</li><li>three</li></ol>`,
        () => $("l").prepend(Object.assign(document.createElement("li"), { textContent: "zero" })),
    ],
    [
        "a list item whose first box gets a line",
        `<ul style="margin: 0"><li><div id=a></div><div id=t>text</div></li></ul><div id=b3 class=b></div>`,
        () => ($("a").textContent = "x"),
    ],
    [
        "anonymous boxes around text",
        `<div id=a class=b></div>text<div id=b3 class=b></div>more`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "a vertical-rl container",
        `<div style="writing-mode: vertical-rl; height: 50px"><div id=a style="width: 10px"></div><div id=b2 style="width: 10px">x</div><div id=b3 style="width: 5px"></div></div>`,
        () => ($("a").style.width = "30px"),
    ],
    [
        "a right-to-left container",
        `<div dir=rtl><div id=a class=b></div><div id=b2 class=b style="width: 50px"></div><div id=b3 class=b style="width: 20px">x</div></div>`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "a table between the boxes",
        `<div id=a class=b></div><table id=t><tr><td>cell</td></tr></table><div id=b3 class=b></div>`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "a table with collapsed borders between the boxes",
        `<div id=a class=b></div><table id=t style="border-collapse: collapse; border: 3px solid"><tr><td style="border: 5px solid">cell</td></tr></table><div id=b3 class=b></div>`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "a list item whose empty first box grows",
        `<ul style="margin: 0"><li><div id=a></div><div id=t>text</div></li></ul><div id=b3 class=b></div>`,
        () => ($("a").style.height = "5px"),
    ],
    [
        "a multi-column container",
        `<div style="columns: 2"><div id=a class=b></div><div id=b2 class=b></div><div id=b3 class=b></div></div>`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "a box with a formatting context of its own and a float in it",
        `<div id=a class=b></div><div id=f style="display: flow-root"><div style="float: left; width: 10px; height: 10px"></div>x</div><div id=b3 class=b></div>`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "margins that stop collapsing through a box",
        `<div id=o><div id=a style="height: 0"></div><div id=b2 style="margin-top: 30px">x</div><div id=b3 class=b></div></div><div id=b4 class=b></div>`,
        () => ($("a").style.height = "10px"),
    ],
    [
        "a container that gets narrower",
        `<div id=w style="width: 100px"><div id=a class=b></div><div id=b2>some text that wraps</div></div>`,
        () => ($("w").style.width = "50px"),
    ],
    [
        "a container whose text-align changes",
        `<div id=w style="width: 100px"><div id=a class=b></div><div id=b2>some text</div></div>`,
        () => ($("w").style.textAlign = "center"),
    ],
    [
        "a sticky box",
        `<div id=a class=b></div><div id=s class=b style="position: sticky; top: 0"></div><div id=b3 class=b></div>`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "a change deep inside a sibling",
        `<div id=a class=b></div><div id=o><div id=x class=b></div><div id=y class=b></div><div id=z class=b>x</div></div><div id=b3 class=b></div>`,
        () => ($("x").style.height = "20px"),
    ],
    [
        "two changes in one layout",
        `<div id=a class=b></div><div id=b2 class=b></div><div id=c class=b></div><div id=b4 class=b></div>`,
        () => {
            $("a").style.height = "20px";
            $("c").style.height = "30px";
        },
    ],
    [
        "a scrolled scroll container",
        `<div id=a class=b></div><div id=sc style="overflow: auto; height: 20px"><div style="height: 100px"></div></div><div id=b3 class=b></div>`,
        () => ($("a").style.height = "20px"),
        () => ($("sc").scrollTop = 30),
        () => `scrollTop ${$("sc").scrollTop}`,
    ],
    [
        "an anchor",
        `<div id=a class=b></div><div id=an class=b style="anchor-name: --reuse-anchor"></div><div style="position: absolute; position-anchor: --reuse-anchor; top: anchor(bottom); width: 5px; height: 5px"></div><div id=b4 class=b></div>`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "a table cell with a percentage height inside",
        `<table style="height: 100px"><tr><td style="height: 100px"><div id=a class=b></div><div id=pc style="height: 50%"></div><div id=b3 class=b></div></td></tr></table>`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "a line-clamp container",
        `<div style="line-clamp: 3"><div id=a class=b>x</div><div id=b2>y</div><div id=b3>z</div></div>`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "a clip-path that starts naming an SVG clip path",
        `<div id=a class=b></div><div id=cp class=b style="clip-path: inset(1px)"></div><div id=b3 class=b></div><svg width=0 height=0><clipPath id=reuse-clip><rect width=5 height=5></rect></clipPath></svg>`,
        () => {
            $("a").style.height = "20px";
            $("cp").style.clipPath = "url(#reuse-clip)";
        },
    ],
    [
        "a box that becomes an anchor",
        `<div id=a class=b></div><div id=an class=b></div><div style="position: absolute; position-anchor: --reuse-new-anchor; top: anchor(bottom); width: 5px; height: 5px"></div><div id=b4 class=b></div>`,
        () => {
            $("a").style.height = "20px";
            $("an").style.anchorName = "--reuse-new-anchor";
        },
    ],
    [
        "a changed relative offset",
        `<div id=a class=b></div><div id=r class=b style="position: relative; top: 1px"></div><div id=b3 class=b></div>`,
        () => {
            $("a").style.height = "20px";
            $("r").style.top = "5px";
        },
    ],
    // A box whose fragment stays the same while its container changes size and changes back keeps its fragment, while
    // the insets and margins its box was committed with change.
    [
        "a percentage inline inset in a container that gets wider and narrower again",
        `<div id=a class=b></div><div id=r class=b style="position: relative; left: 10%; width: 50px"></div><div id=b3 class=b></div>`,
        () => ($("a").style.height = "20px"),
        () => {
            stage.style.width = "300px";
            stage.offsetHeight;
            stage.style.width = "";
            stage.offsetHeight;
        },
        () => `r left ${$("r").getBoundingClientRect().left - stage.getBoundingClientRect().left}`,
    ],
    [
        "a percentage block inset in a container that gets taller and shorter again",
        `<div id=o style="height: 100px"><div id=a class=b></div><div id=r class=b style="position: relative; top: 10%"></div><div id=b3 class=b></div></div>`,
        () => ($("a").style.height = "20px"),
        () => {
            $("o").style.height = "200px";
            stage.offsetHeight;
            $("o").style.height = "100px";
            stage.offsetHeight;
        },
        () => `r top ${$("r").getBoundingClientRect().top - $("o").getBoundingClientRect().top}`,
    ],
    [
        "a box that cleared a float that goes away, with a float on the other side",
        `<div id=a class=b></div><div style="float: right; width: 10px; height: 30px"></div><div id=f style="float: left; width: 10px; height: 40px"></div><div id=c style="clear: left"><div style="margin-top: 20px"></div></div><div id=b3 class=b></div>`,
        () => $("f").remove(),
        undefined,
        () => `b3 top ${$("b3").offsetTop - stage.offsetTop}`,
    ],
    [
        "a float before a container whose clearing box was placed again",
        `<div id=a class=b></div><div id=x><div id=d class=b></div><div id=c class=b style="clear: left"></div></div><div id=b3 class=b></div>`,
        () =>
            $("x").before(
                Object.assign(document.createElement("div"), { style: "float: left; width: 10px; height: 50px" })
            ),
        () => {
            $("d").style.height = "20px";
            stage.offsetHeight;
        },
        () => `c top ${$("c").offsetTop - stage.offsetTop}`,
    ],
    [
        "a moved box removed as its container narrows",
        `<div id=w style="width: 100px"><div id=a class=b></div><div id=b2 class=b></div><div id=b3 class=b></div></div>`,
        () => {
            $("a").style.height = "20px";
            $("b2").remove();
            $("w").style.width = "50px";
        },
    ],
    [
        "three boxes removed between moved boxes",
        `<div id=a class=b></div><div id=r1 class=b></div><div id=r2 class=b></div><div id=r3 class=b></div><div id=b5 class=b></div><div id=b6 class=b>x</div>`,
        () => {
            $("a").style.height = "20px";
            ["r1", "r2", "r3"].forEach(id => $(id).remove());
        },
    ],
    [
        "a box inserted between moved boxes",
        `<div id=a class=b></div><div id=b2 class=b></div><div id=b3 class=b>x</div>`,
        () => {
            $("a").style.height = "20px";
            $("b3").before(Object.assign(document.createElement("div"), { id: "n", className: "b" }));
        },
    ],
    [
        "a moved box that goes to the end",
        `<div id=a class=b></div><div id=m class=b>m</div><div id=b3 class=b></div><div id=b4 class=b>x</div>`,
        () => {
            $("a").style.height = "20px";
            $("stage").append($("m"));
        },
    ],
    [
        "moved boxes that differ in margins, heights and lines",
        `<div id=a class=b></div><div id=m1 style="margin: 3px 0 7px">one</div><div id=m2 style="margin-left: 9px">two<br>lines</div><div id=m3 style="padding: 2px; margin-top: -4px">three</div><div id=m4 style="height: 13px"></div><div id=m5>one</div>`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "a container whose align-content changes",
        `<div id=w style="height: 100px"><div id=a class=b></div><div id=b2 class=b></div><div id=b3 class=b>x</div></div>`,
        () => ($("w").style.alignContent = "center"),
        undefined,
        () => `b3 top ${$("b3").offsetTop - stage.offsetTop}`,
    ],
    [
        "a container that gets block-end padding, with a stretched box",
        `<div id=w style="height: 100px"><div id=a class=b></div><div id=s style="height: stretch; margin-bottom: 10px"></div></div>`,
        () => ($("w").style.paddingBottom = "1px"),
        undefined,
        () => `s height ${$("s").offsetHeight}`,
    ],
    [
        "a container that gets a block-end border, with a stretched box",
        `<div id=w style="height: 100px"><div id=a class=b></div><div id=s style="height: calc-size(stretch, size); margin-bottom: 10px"></div></div>`,
        () => ($("w").style.borderBottom = "1px solid"),
        undefined,
        () => `s height ${$("s").offsetHeight}`,
    ],
    // Stretch-fit sizing reads whether the container has block-start and block-end border or padding, which its
    // children's layout inputs do not hold.
    [
        "a container that gets block-end padding, with plain boxes",
        `<div id=w style="height: 100px"><div id=a class=b></div><div id=b2 class=b></div></div>`,
        () => ($("w").style.paddingBottom = "1px"),
    ],
    [
        "a box moved past an eighth of the largest coordinate",
        `<div id=a class=b style="height: 4194200px"></div><div id=b2 class=b></div><div id=b3 class=b></div>`,
        () => ($("a").style.height = "4194300px"),
        undefined,
        () => `b2 top ${$("b2").offsetTop - stage.offsetTop}`,
    ],
    // The largest coordinate is a little short of 33554432px. Placing a box there clamps sums along the way.
    [
        "a box with a margin and a relative offset that moves near the largest coordinate",
        `<div id=a class=b></div><div id=s1></div><div id=s2></div><div id=r class=b style="margin-top: 30px; position: relative; top: -30px"></div><div id=b5 class=b></div>`,
        () => {
            $("s1").style.height = "16777200px";
            $("s2").style.height = "16777210px";
        },
        undefined,
        () => `r top ${$("r").offsetTop - stage.offsetTop}`,
    ],
    [
        "a box whose block end reaches the largest coordinate, moved back",
        `<div id=a class=b></div><div id=s1 style="height: 16777200px"></div><div id=s2 style="height: 16777210px"></div><div id=e style="height: 30px"></div><div id=b5 class=b></div>`,
        () => ($("s1").style.height = "16777100px"),
        undefined,
        () => `b5 top ${$("b5").offsetTop - stage.offsetTop}`,
    ],
    // A box that clears floats tests clearance at its border edge, which a negative margin pulls above where the
    // contents of its container start.
    [
        "a float added above a clearing box pulled up by a negative margin",
        `<div id=a class=b></div><div id=sp style="height: 100px"></div><div id=k style="padding-top: 1px"><div id=c style="clear: left; margin-top: -50px; padding-top: 80px">x</div></div><div id=b3 class=b></div>`,
        () =>
            $("sp").before(
                Object.assign(document.createElement("div"), { style: "float: left; width: 10px; height: 80px" })
            ),
        undefined,
        () => `c top ${$("c").offsetTop - stage.offsetTop}`,
    ],
    [
        "a float added above a box clearing both sides, pulled up by a negative margin",
        `<div id=a class=b></div><div id=sp style="height: 100px"></div><div id=k style="padding-top: 1px"><div id=c style="clear: both; margin-top: -50px; padding-top: 80px">x</div></div><div id=b3 class=b></div>`,
        () =>
            $("sp").before(
                Object.assign(document.createElement("div"), { style: "float: right; width: 10px; height: 80px" })
            ),
        undefined,
        () => `c top ${$("c").offsetTop - stage.offsetTop}`,
    ],
    [
        "a float added above a clearing grandchild pulled up by a negative margin",
        `<div id=a class=b></div><div id=sp style="height: 100px"></div><div id=k style="padding-top: 1px"><div><div id=c style="clear: left; margin-top: -50px; padding-top: 80px">x</div></div></div><div id=b3 class=b></div>`,
        () =>
            $("sp").before(
                Object.assign(document.createElement("div"), { style: "float: left; width: 10px; height: 80px" })
            ),
        undefined,
        () => `c top ${$("c").offsetTop - stage.offsetTop}`,
    ],
    [
        "a float added above a box with a negative margin whose first child clears",
        `<div id=a class=b></div><div id=sp style="height: 100px"></div><div id=k style="padding-top: 1px; margin-top: -50px"><div id=c style="clear: left; padding-top: 80px">x</div></div><div id=b3 class=b></div>`,
        () =>
            $("sp").before(
                Object.assign(document.createElement("div"), { style: "float: left; width: 10px; height: 80px" })
            ),
        undefined,
        () => `c top ${$("c").offsetTop - stage.offsetTop}`,
    ],
    [
        "a float added above a clearing first child whose negative margin joins its container's",
        `<div id=a class=b></div><div id=sp style="height: 60px"></div><div id=k><div id=c style="clear: left; margin-top: -60px; border-top: 1px solid">x</div></div><div id=b3 class=b></div>`,
        () =>
            $("sp").before(
                Object.assign(document.createElement("div"), { style: "float: left; width: 10px; height: 25px" })
            ),
        undefined,
        () => `c top ${$("c").offsetTop - stage.offsetTop}`,
    ],
    [
        "a float added above a first child clearing both sides whose negative margin joins its container's",
        `<div id=a class=b></div><div id=sp style="height: 60px"></div><div id=k><div id=c style="clear: both; margin-top: -60px; border-top: 1px solid">x</div></div><div id=b3 class=b></div>`,
        () =>
            $("sp").before(
                Object.assign(document.createElement("div"), { style: "float: right; width: 10px; height: 25px" })
            ),
        undefined,
        () => `c top ${$("c").offsetTop - stage.offsetTop}`,
    ],
];

// Scenarios that need a quirks-mode document.
const quirksReuseScenarios = [
    [
        "a percentage height in a formatting context of its own, against a basis above an auto height",
        `<div id=o style="height: 400px"><div id=r style="overflow: hidden"><div id=a class=b>x</div><div id=c style="display: flow-root; height: 50%"></div></div></div>`,
        () => ($("o").style.height = "600px"),
        () => {
            $("a").textContent = "y";
            stage.offsetHeight;
        },
        () => `c height ${$("c").offsetHeight}`,
    ],
    [
        "quirky margins in a table cell",
        `<table><tr><td><p id=p1>one</p><div id=a class=b></div><p id=p3>three</p><p id=p4>four</p></td></tr></table>`,
        () => ($("a").style.height = "20px"),
    ],
];

// Scenarios whose clean boxes were laid out ahead of the walk over them, on other threads, before the change.
const parallelReuseScenarios = [
    [
        "a box with an SVG clip path",
        `<div id=a class=b></div><div id=cp class=b style="clip-path: url(#reuse-clip)"><div>x</div></div><div id=b3 class=b><div>y</div></div><svg width=0 height=0><clipPath id=reuse-clip><rect width=5 height=5></rect></clipPath></svg>`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "a relatively positioned box with anchor insets",
        `<div id=a class=b></div><div id=an class=b style="anchor-name: --reuse-parallel-anchor"></div><div id=r class=b style="position: relative; top: anchor(--reuse-parallel-anchor bottom, 3px)"><div>x</div></div><div id=b4 class=b><div>y</div></div>`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "a box whose layout made ahead has the host hear of a container length",
        `<div id=a class=b></div><div id=q style="container-type: inline-size"><svg width="5cqw" height=10><rect width="5" height="5"></rect></svg></div><div id=b3 class=b><div>y</div></div>`,
        () => ($("a").style.height = "20px"),
    ],
    [
        "a clearing first child whose negative margin joins its container's, below a float",
        `<div id=a class=b></div><div style="float: left; width: 10px; height: 25px"></div><div id=sp style="height: 60px"></div><div id=k><div id=c style="clear: left; margin-top: -60px; border-top: 1px solid"><div>x</div></div></div><div id=b3 class=b><div>y</div></div>`,
        () => ($("a").style.height = "20px"),
        undefined,
        () => `c top ${$("c").offsetTop - stage.offsetTop}`,
    ],
    [
        "a clearing first child whose negative margin joins its container's, beside a float that grows",
        `<div id=a class=b></div><div id=f style="float: left; width: 10px; height: 25px"></div><div id=sp style="height: 60px"></div><div id=k><div id=c style="clear: left; margin-top: -60px; border-top: 1px solid"><div>x</div></div></div><div id=b3 class=b><div>y</div></div>`,
        () => ($("f").style.height = "40px"),
        undefined,
        () => `c top ${$("c").offsetTop - stage.offsetTop}`,
    ],
    [
        "an empty child and an independent flow between two siblings",
        `<div id=a class=b></div><div id=first><div>x</div></div><div style="height: 0"><div></div></div><div style="display: flow-root"><div>y</div></div><div id=last><div>z</div></div>`,
        () => ($("a").style.height = "20px"),
        undefined,
        () => `last top ${$("last").offsetTop - stage.offsetTop}`,
    ],
    [
        "a positioned child that adds overflow and has a fixed descendant",
        `<div id=a class=b></div><div id=row style="position: relative; width: 70px; height: 20px"><div style="position: absolute; top: 50%; left: 80%; width: 30px; height: 40px" id=child><div id=fixed style="position: fixed; top: 3px"></div></div></div><div class=b><div>x</div></div>`,
        () => ($("a").style.height = "20px"),
        undefined,
        () =>
            `child top ${$("child").getBoundingClientRect().top}, fixed top ${$("fixed").getBoundingClientRect().top}, scroll size ${$("row").scrollWidth}x${$("row").scrollHeight}`,
    ],
];

function $(id) {
    return document.getElementById(id);
}

function reusedBoxes(mutate) {
    return layoutWork(mutate)
        .boxes({ event: "reuse in-flow subtree" })
        .map(box => box.replace(/^.*#/, "#"))
        .filter(box => box !== "#out")
        .join(" ");
}

function runReuseScenarios(label, scenarios = reuseScenarios) {
    for (const [name, html, mutate, setUp, describe] of scenarios) {
        stage.innerHTML = html;
        stage.offsetHeight;
        // The stage and the containers in it are laid out twice more before the change, as a page is that changes
        // now and then.
        stage.style.width = "201px";
        stage.offsetHeight;
        stage.style.width = "";
        stage.offsetHeight;
        setUp?.();
        let line = `${label} ${name}: reused [${reusedBoxes(mutate)}]`;
        if (describe) line += `, ${describe()}`;
        const result = internals.compareLayoutTreeWithFullRebuild();
        println(`${line}, ${result.matches ? "matches a full rebuild" : "DIFFERS from a full rebuild"}`);
        if (!result.matches) {
            println(result.incremental);
            println(result.full);
        }
    }
    if (scenarios !== reuseScenarios) return;
    // Reads after each of several writes, as a script moving rows one by one does.
    stage.innerHTML = `<div id=a class=b></div><div id=b2 class=b></div><div id=b3 class=b></div><div id=b4 class=b></div>`;
    for (let i = 1; i <= 5; ++i) {
        const reused = reusedBoxes(() => ($(i % 2 ? "a" : "b3").style.height = `${10 + i}px`));
        println(`${label} write ${i}: reused [${reused}], b4 top ${$("b4").offsetTop - stage.offsetTop}`);
    }

    // The line must move around the float even when we reuse the empty sibling and collapse its margins.
    stage.innerHTML = `<div style="float: left; width: 40px; height: 30px"></div>
        <div id=a style="height: 10px; margin-bottom: 8px"></div>
        <div id=empty style="margin: 12px 0 -5px"></div><div id=p><span id=line>text</span></div>`;
    stage.offsetHeight;
    for (const height of [25, 10, 23, 22]) {
        const reused = reusedBoxes(() => ($("a").style.height = `${height}px`));
        println(`${label} height ${height}: reused [${reused}], line left ${$("line").offsetLeft - stage.offsetLeft}`);
    }
}
