// The cases of table-legacy-markup-interop.html and table-legacy-markup-interop-quirks-mode.html, which lay them out in
// standards mode and in quirks mode.
document.write(`
<style>
    body {
        margin: 0;
    }
    .case {
        margin-bottom: 10px;
        width: 600px;
        display: flow-root;
    }
</style>
<div id="cases">
<!-- 1: width=100% cellpadding cellspacing border -->
<div class="case"><table class="m" width="100%" cellpadding="4" cellspacing="2" border="1"><tr>
    <td class="m" width="100"><div style="height: 20px"></div></td>
    <td class="m"><div style="height: 30px"></div></td>
</tr></table></div>

<!-- 2: td width and height attributes -->
<div class="case"><table class="m" cellpadding="0" cellspacing="0"><tr>
    <td class="m" width="150" height="60"><div style="height: 10px"></div></td>
    <td class="m" width="50"><div style="height: 10px"></div></td>
</tr></table></div>

<!-- 3: table height attribute with td height attributes -->
<div class="case"><table class="m" height="300" cellpadding="0" cellspacing="0" width="200"><tr class="m">
    <td height="50"><div style="height: 10px"></div></td></tr><tr class="m"><td><div style="height: 10px"></div></td></tr><tr class="m"><td height="20"><div style="height: 10px"></div></td>
</tr></table></div>

<!-- 4: spacer images -->
<div class="case"><table class="m" cellpadding="0" cellspacing="0" border="0"><tr>
    <td class="m"><img class="m" src="data:image/gif;base64,R0lGODlhAQABAAAAACH5BAEKAAEALAAAAAABAAEAAAICTAEAOw==" width="120" height="1" style="display: block"></td>
    <td class="m"><img class="m" src="data:image/gif;base64,R0lGODlhAQABAAAAACH5BAEKAAEALAAAAAABAAEAAAICTAEAOw==" width="1" height="40" style="display: block"></td>
</tr></table></div>

<!-- 5: align=center table -->
<div class="case"><div style="width: 500px"><table class="m" align="center" width="200" cellspacing="0"><tr><td class="m"><div style="height: 20px"></div></td></tr></table></div></div>

<!-- 6: align=right table followed by block content -->
<div class="case"><div style="width: 500px"><table class="m" align="right" width="150" cellspacing="0"><tr><td class="m"><div style="height: 40px"></div></td></tr></table><div class="m" style="height: 20px"></div></div></div>

<!-- 7: center element around a table -->
<div class="case"><div style="width: 400px"><center><table class="m" width="50%" cellspacing="0"><tr><td class="m"><div style="height: 20px"></div></td></tr></table></center></div></div>

<!-- 8: valign attributes -->
<div class="case"><table class="m" cellspacing="0" cellpadding="0"><tr>
    <td class="m" valign="top"><div class="m" style="width: 20px; height: 20px"></div></td>
    <td class="m" valign="middle"><div class="m" style="width: 20px; height: 20px"></div></td>
    <td class="m" valign="bottom"><div class="m" style="width: 20px; height: 20px"></div></td>
    <td class="m"><div class="m" style="width: 20px; height: 20px"></div></td>
    <td class="m"><div style="width: 20px; height: 100px"></div></td>
</tr></table></div>

<!-- 9: align attribute on td with a block child -->
<div class="case"><table class="m" width="300" cellspacing="0" cellpadding="0"><tr>
    <td class="m" align="center"><div class="m" style="width: 50px; height: 20px"></div></td>
    <td class="m" align="right"><div class="m" style="width: 50px; height: 20px"></div></td>
</tr></table></div>

<!-- 10: three levels of nested layout tables -->
<div class="case"><table class="m" width="500" cellspacing="0" cellpadding="0"><tr>
    <td class="m" width="120"><div style="height: 10px"></div></td>
    <td class="m"><table class="m" width="100%" cellspacing="0" cellpadding="0"><tr>
        <td class="m"><table class="m" width="100%" cellspacing="0" cellpadding="0"><tr><td class="m"><div style="height: 40px"></div></td><td class="m" width="30%"><div style="height: 10px"></div></td></tr></table></td>
        <td class="m" width="80"><div style="height: 10px"></div></td>
    </tr></table></td>
</tr></table></div>

<!-- 11: table width attribute with percentage td widths -->
<div class="case"><table class="m" width="400" cellspacing="0" cellpadding="0"><tr>
    <td class="m" width="25%"><div style="height: 10px"></div></td>
    <td class="m" width="25%"><div style="height: 10px"></div></td>
    <td class="m"><div style="height: 10px"></div></td>
</tr></table></div>

<!-- 12: border attribute with cellspacing 0 -->
<div class="case"><table class="m" border="3" cellspacing="0" cellpadding="0"><tr>
    <td class="m"><div style="width: 40px; height: 20px"></div></td>
    <td class="m"><div style="width: 40px; height: 20px"></div></td>
</tr></table></div>

<!-- 13: iframe with width and height attributes in a cell -->
<div class="case"><table class="m" cellspacing="0" cellpadding="0"><tr>
    <td class="m"><iframe class="m" width="200" height="80" style="border: 0; display: block" src="about:blank"></iframe></td>
    <td class="m"><div style="width: 30px; height: 10px"></div></td>
</tr></table></div>

<!-- 14: percentage-width iframe in a cell -->
<div class="case"><table class="m" width="400" cellspacing="0" cellpadding="0"><tr>
    <td class="m"><iframe class="m" style="width: 100%; height: 50px; border: 0; display: block" src="about:blank"></iframe></td>
    <td class="m" width="100"><div style="height: 10px"></div></td>
</tr></table></div>

<!-- 15: rowspan larger than the number of rows -->
<div class="case"><table class="m" cellspacing="0" cellpadding="0"><tr>
    <td class="m" rowspan="5"><div style="width: 30px; height: 90px"></div></td><td class="m"><div style="width: 30px; height: 20px"></div></td>
</tr><tr><td class="m"><div style="width: 30px; height: 20px"></div></td></tr></table></div>

<!-- 16: colspan larger than the number of columns -->
<div class="case"><table class="m" cellspacing="0" cellpadding="0"><tr>
    <td class="m" colspan="10"><div style="width: 200px; height: 20px"></div></td>
</tr><tr><td class="m"><div style="width: 30px; height: 20px"></div></td><td class="m"><div style="width: 30px; height: 20px"></div></td></tr></table></div>

<!-- 17: rows with differing cell counts -->
<div class="case"><table class="m" cellspacing="0" cellpadding="0"><tr>
    <td class="m"><div style="width: 30px; height: 20px"></div></td>
</tr><tr><td class="m"><div style="width: 30px; height: 20px"></div></td><td class="m"><div style="width: 70px; height: 20px"></div></td><td class="m"><div style="width: 10px; height: 20px"></div></td></tr></table></div>

<!-- 18: empty cells and empty rows -->
<div class="case"><table class="m" width="300" cellspacing="2" cellpadding="3" border="1"><tr>
    <td class="m"></td><td class="m"><div style="height: 20px"></div></td>
</tr><tr class="m"></tr><tr><td class="m"></td><td class="m"></td></tr></table></div>

<!-- 19: th elements with padding and a caption -->
<div class="case"><table class="m" width="300" cellspacing="0"><caption class="m"><div style="height: 15px"></div></caption><tr>
    <th class="m" style="padding: 5px"><div style="height: 10px"></div></th><th class="m" style="padding: 5px"><div style="height: 20px"></div></th>
</tr><tr><td class="m"><div style="height: 10px"></div></td><td class="m"><div style="height: 10px"></div></td></tr></table></div>

<!-- 20: table with display: block -->
<div class="case"><table class="m" style="display: block; width: 300px" cellspacing="0"><tr><td class="m"><div style="width: 50px; height: 20px"></div></td><td class="m"><div style="width: 70px; height: 20px"></div></td></tr></table></div>

<!-- 21: td with display: block -->
<div class="case"><table class="m" width="300" cellspacing="0"><tr><td class="m" style="display: block"><div style="height: 20px"></div></td><td class="m" style="display: block"><div style="height: 30px"></div></td></tr></table></div>

<!-- 22: tr with display: block -->
<div class="case"><table class="m" width="300" cellspacing="0"><tr class="m" style="display: block"><td class="m"><div style="width: 50px; height: 20px"></div></td><td class="m"><div style="width: 50px; height: 20px"></div></td></tr></table></div>

<!-- 23: table-layout fixed with first row colspan -->
<div class="case"><table class="m" style="table-layout: fixed" width="400" cellspacing="0" cellpadding="0"><tr>
    <td class="m" colspan="2" width="100"><div style="height: 10px"></div></td><td class="m"><div style="height: 10px"></div></td>
</tr><tr><td class="m" width="300"><div style="height: 10px"></div></td><td class="m"><div style="height: 10px"></div></td><td class="m"><div style="height: 10px"></div></td></tr></table></div>

<!-- 24: table-layout fixed without width -->
<div class="case"><table class="m" style="table-layout: fixed" cellspacing="0" cellpadding="0"><tr>
    <td class="m" width="100"><div style="height: 10px"></div></td><td class="m"><div style="width: 80px; height: 10px"></div></td>
</tr></table></div>

<!-- 25: hidden rows and columns -->
<div class="case"><table class="m" cellspacing="0" cellpadding="0"><colgroup><col><col style="visibility: collapse"><col></colgroup><tr>
    <td class="m"><div style="width: 30px; height: 20px"></div></td><td class="m"><div style="width: 40px; height: 20px"></div></td><td class="m"><div style="width: 50px; height: 20px"></div></td>
</tr><tr style="visibility: collapse"><td class="m"><div style="width: 30px; height: 40px"></div></td><td></td><td></td></tr><tr style="display: none"><td><div style="height: 50px"></div></td></tr></table></div>

<!-- 26: table width larger than its container -->
<div class="case"><div style="width: 200px"><table class="m" width="350" cellspacing="0"><tr><td class="m"><div style="height: 20px"></div></td></tr></table></div></div>

<!-- 27: unbreakable content wider than a percentage-width table -->
<div class="case"><div style="width: 300px"><table class="m" width="50%" cellspacing="0" cellpadding="0"><tr><td class="m"><div style="width: 250px; height: 20px"></div></td></tr></table></div></div>

<!-- 28: td nowrap with inline-blocks -->
<div class="case"><table class="m" width="200" cellspacing="0" cellpadding="0"><tr>
    <td class="m" nowrap style="font-size: 0"><div style="display: inline-block; width: 120px; height: 20px"></div><div style="display: inline-block; width: 120px; height: 20px"></div></td>
    <td class="m"><div style="height: 10px"></div></td>
</tr></table></div>

<!-- 29: inline-blocks wrapping in a narrow cell -->
<div class="case"><table class="m" width="200" cellspacing="0" cellpadding="0"><tr>
    <td class="m" style="font-size: 0"><div style="display: inline-block; width: 80px; height: 20px"></div><div style="display: inline-block; width: 80px; height: 20px"></div><div style="display: inline-block; width: 80px; height: 20px"></div></td>
    <td class="m" width="50"><div style="height: 10px"></div></td>
</tr></table></div>

<!-- 30: cellpadding with explicit padding on td overriding it -->
<div class="case"><table class="m" cellpadding="10" cellspacing="0"><tr>
    <td class="m"><div style="width: 30px; height: 20px"></div></td><td class="m" style="padding: 2px"><div style="width: 30px; height: 20px"></div></td>
</tr></table></div>

<!-- 31: table inside a float with width percentage -->
<div class="case"><div style="width: 400px"><div class="m" style="float: left; width: 50%"><table class="m" width="100%" cellspacing="0"><tr><td class="m"><div style="height: 30px"></div></td></tr></table></div><div class="m" style="height: 10px"></div></div></div>

<!-- 32: fieldset containing a table -->
<div class="case"><fieldset class="m" style="width: 300px; margin: 0; padding: 5px; border: 2px solid"><table class="m" width="100%" cellspacing="0"><tr><td class="m"><div style="height: 20px"></div></td></tr></table></fieldset></div>

<!-- 33: table in a form with input size and percentage width -->
<div class="case"><form style="margin: 0"><table class="m" width="400" cellspacing="0" cellpadding="2"><tr>
    <td class="m" width="30%"><div style="height: 10px"></div></td><td class="m"><input class="m" style="width: 95%; height: 24px; box-sizing: border-box; border: 1px solid; padding: 0; margin: 0; display: block; font-size: 0; appearance: none"></td>
</tr></table></form></div>

<!-- 34: select with percentage width in an auto table cell -->
<div class="case"><table class="m" cellspacing="0" cellpadding="0"><tr>
    <td class="m"><div style="width: 200px; height: 10px"></div></td></tr><tr><td class="m"><select class="m" style="width: 100%; height: 22px; box-sizing: border-box; border: 1px solid; padding: 0; margin: 0; display: block; font-size: 0; appearance: none"></select></td>
</tr></table></div>

<!-- 35: button with width 100% inside a fixed-width cell -->
<div class="case"><table class="m" cellspacing="0" cellpadding="0"><tr>
    <td class="m" width="120"><button class="m" style="width: 100%; height: 30px; box-sizing: border-box; border: 1px solid; padding: 0; margin: 0; display: block; font-size: 0; appearance: none"></button></td>
</tr></table></div>

<!-- 36: checkboxes sized explicitly in cells -->
<div class="case"><table class="m" cellspacing="0" cellpadding="0"><tr>
    <td class="m"><input class="m" type="checkbox" style="width: 16px; height: 16px; margin: 0; display: block; appearance: none; border: 1px solid; box-sizing: border-box"></td>
    <td class="m"><input class="m" type="radio" style="width: 18px; height: 18px; margin: 0; display: block; appearance: none; border: 1px solid; box-sizing: border-box"></td>
</tr></table></div>

<!-- 37: textarea with rows and cols overridden by CSS -->
<div class="case"><table class="m" width="300" cellspacing="0" cellpadding="0"><tr>
    <td class="m"><textarea class="m" rows="5" cols="80" style="width: 100%; height: 70px; box-sizing: border-box; border: 1px solid; padding: 0; margin: 0; display: block; resize: none"></textarea></td>
</tr></table></div>

<!-- 38: progress and meter with explicit sizes -->
<div class="case"><table class="m" cellspacing="0" cellpadding="0"><tr>
    <td class="m"><progress class="m" value="5" max="10" style="width: 100px; height: 12px; display: block; margin: 0"></progress></td>
    <td class="m"><meter class="m" value="0.5" style="width: 60px; height: 12px; display: block; margin: 0"></meter></td>
</tr></table></div>

<!-- 39: video and canvas with intrinsic sizes in cells -->
<div class="case"><table class="m" cellspacing="0" cellpadding="0"><tr>
    <td class="m"><canvas class="m" width="90" height="45" style="display: block"></canvas></td>
    <td class="m"><canvas class="m" style="width: 100%; display: block" width="60" height="30"></canvas></td>
    <td class="m"><div style="width: 50px; height: 10px"></div></td>
</tr></table></div>

<!-- 40: svg with only a viewBox in a fixed-width cell -->
<div class="case"><table class="m" width="300" cellspacing="0" cellpadding="0"><tr>
    <td class="m" width="100"><svg class="m" viewBox="0 0 4 1" style="display: block"></svg></td><td class="m"><div style="height: 10px"></div></td>
</tr></table></div>

<!-- 41: object-fit image with percentage size in a fixed-size cell -->
<div class="case"><table class="m" cellspacing="0" cellpadding="0"><tr>
    <td class="m" style="width: 100px; height: 100px"><img class="m" style="width: 100%; height: 100%; object-fit: cover; display: block" src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='200' height='100'/%3E"></td>
</tr></table></div>

<!-- 42: aspect-ratio iframe in an auto-width cell of a fixed-width table -->
<div class="case"><table class="m" width="400" cellspacing="0" cellpadding="0"><tr>
    <td class="m"><iframe class="m" style="width: 100%; aspect-ratio: 16 / 9; border: 0; display: block" src="about:blank"></iframe></td>
    <td class="m" width="80"><div style="height: 10px"></div></td>
</tr></table></div>

<!-- 43: sticky first column in a horizontally scrolling container -->
<div class="case"><div style="width: 200px; overflow: auto"><table class="m" cellspacing="0" cellpadding="0"><tr>
    <td class="m" style="position: sticky; left: 0"><div style="width: 60px; height: 20px"></div></td><td class="m"><div style="width: 300px; height: 20px"></div></td>
</tr></table></div></div>

<!-- 44: table inside a flex column with align-items: center -->
<div class="case"><div style="display: flex; flex-direction: column; align-items: center; width: 400px"><table class="m" cellspacing="0" cellpadding="0"><tr><td class="m"><div style="width: 80px; height: 20px"></div></td></tr></table></div></div>

<!-- 45: table with margin auto inside a grid cell with justify-items center -->
<div class="case"><div style="display: grid; grid-template-columns: 300px; justify-items: center"><table class="m" cellspacing="0" cellpadding="0"><tr><td class="m"><div style="width: 90px; height: 20px"></div></td></tr></table></div></div>

<!-- 46: two tables side by side as inline-tables with percentage widths -->
<div class="case"><div style="width: 400px; font-size: 0"><table class="m" style="display: inline-table; width: 50%" cellspacing="0"><tr><td class="m"><div style="height: 20px"></div></td></tr></table><table class="m" style="display: inline-table; width: 50%" cellspacing="0"><tr><td class="m"><div style="height: 30px"></div></td></tr></table></div></div>

<!-- 47: table with transform -->
<div class="case"><table class="m" cellspacing="0" cellpadding="0" style="transform: translateX(50px)"><tr><td class="m"><div style="width: 80px; height: 20px"></div></td></tr></table></div>

<!-- 48: table with relatively positioned cells -->
<div class="case"><table class="m" cellspacing="0" cellpadding="0"><tr><td class="m" style="position: relative; top: 10px; left: 5px"><div style="width: 40px; height: 20px"></div></td><td class="m"><div style="width: 40px; height: 20px"></div></td></tr></table></div>

<!-- 49: min-width and max-width on cells -->
<div class="case"><table class="m" width="400" cellspacing="0" cellpadding="0"><tr>
    <td class="m" style="min-width: 150px"><div style="height: 10px"></div></td>
    <td class="m" style="max-width: 50px"><div style="width: 30px; height: 10px"></div></td>
    <td class="m"><div style="height: 10px"></div></td>
</tr></table></div>

<!-- 50: box-sizing border-box cell width -->
<div class="case"><table class="m" cellspacing="0"><tr>
    <td class="m" style="box-sizing: border-box; width: 100px; padding: 10px; border: 5px solid"><div style="height: 10px"></div></td>
    <td class="m" style="width: 100px; padding: 10px; border: 5px solid"><div style="height: 10px"></div></td>
</tr></table></div>

<!-- 51: center element around a percentage-width table next to a right float -->
<div class="case"><div style="width: 400px"><div style="float: right; width: 100px; height: 50px"></div><center><table class="m" width="50%" cellspacing="0"><tr><td><div style="height: 20px"></div></td></tr></table></center></div></div>

<!-- 52: table with auto margins next to a left float -->
<div class="case"><div style="width: 400px"><div style="float: left; width: 100px; height: 50px"></div><table class="m" style="margin: 0 auto; width: 200px" cellspacing="0"><tr><td><div style="height: 20px"></div></td></tr></table></div></div>

<!-- 53: align=center table next to a left float -->
<div class="case"><div style="width: 400px"><div style="float: left; width: 100px; height: 50px"></div><table class="m" align="center" width="200" cellspacing="0"><tr><td><div style="height: 20px"></div></td></tr></table></div></div>

<!-- 54: div align=right around a table next to a right float -->
<div class="case"><div style="width: 400px" align="right"><div style="float: right; width: 100px; height: 50px"></div><table class="m" width="150" cellspacing="0"><tr><td><div style="height: 20px"></div></td></tr></table></div></div>

<!-- 55: table with margin-left: auto next to a left float -->
<div class="case"><div style="width: 400px"><div style="float: left; width: 100px; height: 50px"></div><table class="m" style="margin-left: auto" width="200" cellspacing="0"><tr><td><div style="height: 20px"></div></td></tr></table></div></div>

<!-- 56: 100% width table next to a right float -->
<div class="case"><div style="width: 400px"><div style="float: right; width: 100px; height: 50px"></div><table class="m" width="100%" cellspacing="0"><tr><td><div style="height: 20px"></div></td></tr></table></div></div>
`);

function printTableRects() {
    const cases = document.querySelectorAll(".case");
    cases.forEach((c, index) => {
        const origin = c.getBoundingClientRect();
        const parts = [];
        for (const element of c.querySelectorAll(".m")) {
            const rect = element.getBoundingClientRect();
            parts.push(
                `${Math.round(rect.left - origin.left)},${Math.round(rect.top - origin.top)} ${Math.round(rect.width)}x${Math.round(rect.height)}`
            );
        }
        println(`${index + 1}: ${parts.join(" | ")}`);
    });
    document.getElementById("cases").remove();
}
