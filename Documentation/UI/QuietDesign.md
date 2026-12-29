# Ladybird "Quiet" UI Design Guidelines

This document describes how Ladybird's browser UI looks, moves and reads, so that new UI
work stays consistent with what already exists. It covers the browser chrome (tab strip,
toolbar, sidebar), its menus and panels, and Ladybird's own pages (`about:` pages).

The reference design lives on the "Quiet" design canvas. When this document and the canvas
disagree, fix whichever one is wrong in the same change.

Contents:

1. [Principles](#1-principles)
2. [Platforms](#2-platforms)
3. [Layout and metrics](#3-layout-and-metrics)
4. [Typography](#4-typography)
5. [Color](#5-color)
6. [Shape and elevation](#6-shape-and-elevation)
7. [Icons and the logomark](#7-icons-and-the-logomark)
8. [Components](#8-components)
9. [Surfaces](#9-surfaces)
10. [Motion](#10-motion)
11. [Interaction and keyboard](#11-interaction-and-keyboard)
12. [Writing](#12-writing)
13. [Accessibility](#13-accessibility)

---

## 1. Principles

**Quiet chrome, loud content.** The page is what people came for. The chrome is neutral
grey and white, and color appears only where it means something.

**Respect attention.** Don't put text on screen that people will learn to ignore. No
explanatory captions on everyday surfaces, no "tips", no labels that repeat what an icon or
a heading already says. Text that appears once (the welcome page, a crash restore prompt)
can explain more; text that appears every day must earn its place.

**Accent means "you are here".** The system accent color is used for focus, selection and
progress, and nothing else. A bookmarked star is not accent-colored; a filled star is enough.

**One way to do a thing.** Information lives in one place. Content blocking lives in site
settings, not in a separate shield. Downloads have one button. If a new feature duplicates
an existing entry point, merge them instead.

**Nothing moves on its own.** Animation answers something the person did or a real state
change. Nothing animates on hover, nothing loops for decoration, and everything respects
reduced motion.

**Stable layout.** Switching tabs, loading a page or opening a menu never shifts other
elements. Favicons stay put when a tab becomes active; buttons swap icons in place.

**Never rely on color alone.** Every color signal has a second carrier: a shape, a glyph,
text or position.

---

## 2. Platforms

Ladybird follows each platform where the platform has a strong convention, and keeps its
own identity everywhere else.

| | macOS | Windows | Linux |
|---|---|---|---|
| Window controls | Traffic lights, top left | Minimize, maximize, close on the right, 46 px wide each | Follow the desktop: right by default, left if configured, with the icon theme's symbolic icons in our own circles |
| Ladybird button | After the traffic lights | First item, 13 px from the left edge | First item on the side without window controls |
| UI font | SF Pro (`system-ui`) | Segoe UI Variable | The desktop's UI font (Adwaita Sans, Noto Sans, …) |
| Accent | System accent color | Windows accent color | Desktop accent where offered, otherwise blue |
| More contrast | Accessibility › Increase contrast | Contrast themes | The desktop's high-contrast theme |
| Materials | Opaque chrome, no vibrancy behind tabs | Opaque chrome | Opaque chrome |
| Ladybird menu | Ladybird button | Ladybird button | Ladybird button |

---

## 3. Layout and metrics

All sizes are in logical pixels.

### Window

| Element | Size | Notes |
|---|---|---|
| Traffic lights inset | 12 px from the top, 12 px from the left (centered 18 px down; if the system draws larger lights, keep the center) | The same on both sides. Never change one without the other. |
| Tab strip | 35 px | Window-level items (traffic lights, Ladybird button, Linux close button) sit on one line 18 px from the top. The Ladybird button and the all-tabs button run from 5 to 31 px: their tops are level with the active tab's top, with 4 px below. Tab contents and the new tab button are centered on the tab row, 20 px from the top, the exact middle of the active tab. |
| Toolbar | 40 px | Below horizontal tabs or across the full window with tabs on the side. |
| Drag space | 44 px | Always kept free after the + button (before the window controls on Windows). |
| Bookmarks bar | 30 px | Optional, below the toolbar. Set to show on hover, it slides down over the page while the pointer is over the toolbar, the sidebar or the bar itself. |
| Window corner radius | 10 px (macOS), 6 px (client-side decorations elsewhere) | Custom corners become square when maximized or full screen. Native window frames follow the platform. |

### Tabs

| Element | Size | Notes |
|---|---|---|
| Inactive tab | No fill at rest | Content laid out in the same 30 px row as the active tab |
| Hovered tab | 30 px tall | The active tab's exact outline (full slot width, 8 px top radius, flush with the toolbar) in the `hover` fill, without the feet. Drawn under the active tab, so a neighboring foot overlaps it cleanly. |
| Active tab | 30 px tall | 8 px top radius plus an 8 px inverted "foot" on each side where it joins the toolbar. 5 px of strip shows above it. |
| End insets | Favicon 7 px from the left edge; × glyph 11 px from the right edge | Rule: each end item is as far from the tab's side as it is from the tab's top (the 16 px favicon sits 7 px down, the 8 px × glyph 11 px down). Padding: active 0 6 px 0 7 px; inactive 3 px inset + 0 3 px 0 4 px, so favicons and × never move when a tab becomes active. |
| Favicon to title | 8 px | |
| Close button | 18 px hover square, 7 px × (14 px glyph box); click area extends to the full tab height | The × is always visible on every tab except pinned tabs, in `muted`. On tabs that are neither active nor hovered it is dimmed as a whole, to 75% opacity in light and 55% in dark and private, and it is at full opacity on the active tab, on a hovered tab and with increased contrast. Its hover square appears on hover. Indicators like the speaker, the microphone and the camera sit to its left. |
| Minimum tab width preset | Small (default), Medium, Large | Small uses the tab widths below. Medium lets tabs shrink to 112 px. Large keeps tabs at their uncrowded width of 232 px. Both wider presets are capped at the strip's available width. |
| Tab width | 20 to 232 px | Tabs shrink until only the favicon is left, giving up their padding below 32 px, then the strip scrolls. A tab with a speaker, a microphone or a camera stops shrinking where its favicon still fits beside them and its ×: 75 px with a speaker, 72 px with the microphone or the camera, 89 px with a speaker and the microphone, 90 px with the microphone and the camera, 91 px with a speaker and the camera, and 107 px with all three. The other tabs share what is left. The active tab stops shrinking at 56 px, where its favicon and × still fit side by side. Any other tab too narrow for its favicon beside its × shows only the favicon. |
| Pinned tab | 44 px wide | Favicon only, always first. While the tab plays audio or uses the microphone or the camera, those indicators take the favicon's place. With the camera and the speaker, the tab grows to 46 px to fit them, and with all three to 62 px. |
| New tab (+) | 26 px button, 14 px glyph | Follows the last tab directly, 8 px after it (just clear of the active tab's foot), centered on the tab row; with few tabs it does not move to the end of the strip. Click area at least 32 px. |
| Separators | 1 × 16 px | Between inactive tabs only, hidden next to hovered or active tabs |

### Toolbar

| Element | Size | Notes |
|---|---|---|
| Toolbar buttons | 32 × 28 px | 6 px radius, 18 px icons, 2 px apart. Leave 8 px before Back and after the last icon at the window edges. |
| Address field | 28 px tall | 7 px radius, no border, 8 px after the last navigation button |
| Icons inside the field | 16 px | Site settings (left), star (right). The left icon's 16 px box sits 10 px from the field's left edge and the text starts 36 px in, in every state but the "Not secure" pill, which the text follows. |
| Extensions button | 32 × 28 px | 18 px diagonal puzzle piece after pinned extensions |
| Downloads button | 32 × 28 px | Follows the extension buttons while there are downloads. The first button after the field is 6 px from it. |

### Ladybird button

| Property | Value |
|---|---|
| Size | 28 × 26 px, 6 px radius, the same as the all-tabs button |
| Content | 20 px logomark, centered. No chevron. |
| Rest | No fill and no outline |
| Hover | The hover fill of the other buttons on the chrome. White 12% in a private window. |
| Menu open | The pressed fill of the other buttons on the chrome. White 16% in a private window. |
| Clear space | 24 px from the traffic lights to the Ladybird button. Leave 6 px before All Tabs when shown, then 24 px from the last button to the first tab's straight left edge. |
| All-tabs button | Hidden by default. Enable "Show tab search button" in Settings → Appearance. Use a 28 × 26 px button with a 16 px card-stack glyph. Search Tabs works with the button hidden. |
| Purpose | Opens the Ladybird menu. It sits in the same place, right after the traffic lights, in every tab layout. |

### Sidebar (vertical tabs)

| Element | Size |
|---|---|
| Sidebar width | 236 px |
| Tab rows | 30 px tall, 6 px radius. Selected rows and rail tiles use `#E2E2E6` in light mode, `#46464A` in dark mode and `#483E5A` in private windows. The × on each row is dimmed at rest and at full opacity on the hovered and selected rows, as on a horizontal tab. |
| Collapsed rail | 52 px. Tiles are 36 × 32 with the favicon centered. Badges sit on the favicon's corners, 18 px round on a toolbar-colored backing with a hairline ring: × top left (on hover only), speaker bottom right (while playing or muted), microphone bottom left and camera top right (while in use). The × and the speaker are buttons, and opposite corners keep them apart. The microphone and the camera are not buttons. The microphone sits 2 px from the speaker and touches the × while that shows on hover. The camera sits 2 px from the × and touches the speaker. |
| Header | Traffic lights, Ladybird button, optional All Tabs button, then empty space, then the hide-sidebar toggle at the sidebar's right edge. With the sidebar collapsed, the toolbar starts the same way: traffic lights, Ladybird button, optional All Tabs, show-sidebar toggle. |
| Background | Use the `toolbar` fill throughout the sidebar and rail, with a 1 px `divider` against the page. |
| Sidebar on the right | With only the tabs in it, All Tabs and the toggle move to the right, before any window controls. The Ladybird button stays on the left. Rail badges keep their corners. Drag tabs toward the page to detach them. |
| Everything in the sidebar | A third tab layout: no toolbar row; the page runs to the top of the window. The sidebar holds, top to bottom: the top row (traffic lights, Ladybird button, then back, forward and reload at the right end, 26 × 28 each so they fit), the full-width address field below it, inset 8 px on the sides and bottom (domain only while idle; the full URL when focused), pinned tabs, the tab list and new tab, and a bottom bar with the sidebar toggle and optional All Tabs and Bookmarks on the left and extensions, Downloads, Feedback and updates on the right. This is the one layout where All tabs and the toggle leave the top row. The page meets the sidebar at the `divider` line. On the right, the top row keeps its order, with the minimize, maximize and close buttons after it on Windows and Linux. macOS can only show the traffic lights on the left, so the window goes without them, except in full screen. The bottom bar is mirrored, with the toggle in the window's bottom right corner, and the suggestions surface, popovers and footer menus open to the left, over the page. Focus alone never grows the field: it grows into the suggestions surface (see Suggestions) once there are rows to show, and Esc, Return or a click outside shrink it back. Collapsing the sidebar hides it completely (see Hidden sidebar): this layout has no rail and never a toolbar row. On Windows and Linux, nothing holds the minimize, maximize and close buttons here, so they stay out of sight: when the pointer comes within 10 px of the window's top edge above where they go, they slide down over the page's top right corner in the `toolbar` color, with the `divider` line along their two edges on the page. The corner stays square. They slide away 300 ms after the pointer leaves them, with 16 px of leeway. A drag that ends up in the corner doesn't reveal them. |
| Hidden sidebar | With everything in the sidebar, the collapsed sidebar leaves nothing in the window but the page. The page fills the window, and the window controls leave with the sidebar, the traffic lights included. Within 8 px of the sidebar's edge of the window, or up to 24 px outside it, the pointer brings the sidebar back over the page, which stays in place. So does focusing the address field, or opening anything that hangs from the sidebar. A press at the edge or a drag that ends up there doesn't, unless it carries something to drop. The sidebar slides away 200 ms after it is last in use, unless another delay is configured for vertical tabs to collapse after a hover, with 16 px of leeway for the pointer. It is in use while the pointer is over it, it has the keyboard focus, or a menu or popover of the window is open. A pointer that returns to the sidebar while it slides away brings it back, unless the user hid it. On the new tab page it always shows, over the page like anywhere else. |

### Popovers and pages

| Element | Value |
|---|---|
| Menus | 10 px radius, 6 px padding, 13 px text |
| Panels (site settings, downloads, zoom, …) | 12 px radius, 14 px padding |
| Popover offset | 4 px below the control it belongs to, aligned to its edge |
| Settings sidebar | Fixed at 232 px. Center a column up to 600 px wide in the remaining space. |
| Page content column | Centered; 560 to 640 px for forms, 860 px for lists |

---

## 4. Typography

Use the platform UI font. Never ship a custom UI font.

| Size | Use |
|---|---|
| 11 px | Keycaps, tiny badges |
| 12 px | Tab titles, secondary text, captions, small links |
| 13 px | Default UI text: menus, address field, sidebar rows, buttons, body text on pages |
| 15 px | Section headings inside panels and pages |
| 22 px | Page titles (Settings section names, History, Bookmarks, error pages, welcome) |
| 40 px | The "Ladybird" wordmark on About only |

Weights: 400 for almost everything, including active tab titles. 500 for primary button labels. 600
for headings and the one emphasized element of a panel. Never use weight to show selection.

Numbers that change in place (zoom, counts, sizes, times) use tabular figures.

---

## 5. Color

### Chrome tokens

| Token | Use | Light | Dark | Increased contrast (light) |
|---|---|---|---|---|
| `strip` | Tab strip | `#DCDCE0` | `#141416` | `#CFCFD4` |
| `toolbar` | Toolbar, active horizontal tab, sidebar and rail | `#FFFFFF` | `#2E2E31` | `#FFFFFF` |
| `field` | Address field | Black 8% | White 8% | White + 1 px `#6E6E73` border |
| `text` | Titles, URL domain | `#1D1D1F` | `#F2F2F5` | `#000000` |
| `muted` | Tab titles in inactive windows, URL path, secondary text | `#5D5D64` | `#ACACB4` | `#3A3A40` |
| `icon` | Toolbar icons | `#3A3A40` | `#DCDCE1` | `#1D1D1F` |
| `disabled` | Disabled controls | `#B3B3B9` | `#5B5B61` | `#8E8E93` |
| `hover` | Hover fills | Black 6% | White 6% | Black 10% |
| `separator` | Between inactive tabs | `#BCBCC2` | `#3D3D42` | `#8E8E93` |
| `divider` | Chrome to page edge | `#D2D2D6` | `#0A0A0C` | `#6E6E73` |
| `warning` | Crashed tab icon | `#B25D00` | `#F2A33A` | `#8A4700` |
| `warning-fill` | Not secure, lookalike pills | `#FDE0B8` | `#4F3416` | `#FBD29C` |
| `warning-ink` | Text and icon on `warning-fill` | `#6E3300` | `#FFC46E` | `#5A2900` |

### Popover and page tokens

| Token | Use | Light | Dark |
|---|---|---|---|
| `pop` | Menus, panels | `#FBFBFC` | `#333336` |
| `page` | Ladybird pages, blank tab | `#FFFFFF` | `#1C1C1E` |
| `settings-page` | Settings background | `#FAFAFC` | `#1C1C1F` |
| `settings-sidebar` | Settings navigation | `#EFEFF2` | `#232326` |
| `settings-group` | Settings and Welcome groups | `#FFFFFF` | `#27272B` |
| `body` | Body text in panels | `#3A3A40` | `#DCDCE1` |
| `sep` | Dividers in panels | `#DCDCE0` | `#3D3D42` |
| `sep-soft` | Row dividers, list groups | `#ECECEF` | `#333337` |
| `ctl` | Secondary button and control fill | Black 6% | White 10% |
| `press` | Pressed or open state | Black 9% | White 14% |
| `edge` | Hairline ring on floating surfaces | Black 10% | White 12% |
| `link` | Text links and link buttons | `#0A66D0` | `#6AA8FF` |
| `track-off` | Switch track, off | `#BCBCC2` | `#48484E` |

### Accent

The accent follows the operating system: blue, purple, pink, red, orange, yellow, green
or graphite. Each has a light and a dark variant that clears 3:1 on the toolbar. Accent is
used for:

- the focus ring
- selected list rows (suggestions, menus while navigating with keys)
- selected cards (outline plus a light tint)
- progress (loading ring, download ring and bar)
- switches that are on, checked checkboxes, primary buttons

Nothing else is accent-colored. Specifically not: bookmarked stars, active tabs, links in
chrome, icons. Actions written as text in the chrome and on Ladybird pages ("Clear finished",
"Reset permissions", "Add filter list…") are text buttons. Blue `link` text is only for
links inside a sentence ("See everything", "Show report"), so the eye never mistakes an
action for focus or progress.

Selection values for the default blue accent:

| | Light | Dark |
|---|---|---|
| Selected row | `#0A66D0`, white text | `#2463B8`, white text |
| Selected card | Tint `rgba(10,102,208,0.08)` + inset 1.5 px `#0A66D0` | Tint `rgba(61,139,255,0.16)` + inset 1.5 px `#3D8BFF` |
| Focus ring | `0 0 0 1px #0A7AFF, 0 0 0 3px rgba(10,122,255,0.16)` | `0 0 0 1px rgba(64,140,255,0.75), 0 0 0 3px rgba(64,140,255,0.16)` |

### Profiles

Each profile has a color. It is the only brand color in the chrome, and it appears only on
the Ladybird button.

| Profile | Mark (light) | Mark (dark) |
|---|---|---|
| Personal (default) | `#4B22AD` | `#A684FF` |
| Work (example) | `#0B5E5B` | `#3FB8B0` |
| Private window | `#D8C8FF` (mask glyph) | `#D8C8FF` |

The marks are deep in light mode and toned down in dark mode. Thin lines need at least
~5:1 against their fill to look sharp, and very bright thin lines on dark backgrounds bloom
for people with astigmatism. Profile colors added later must meet the same bar.

### Private windows

Private windows have their own violet-dark chrome in both light and dark appearance, so a
private window never looks like a normal one. Pages inside keep following the system
appearance. The Lavender color theme stays clear of it: its base color (`#7563D4`) is a
bluer, lighter lavender, and its dark surfaces carry less tint than other themes'.

| Token | Private |
|---|---|
| `strip` | `#110A20` |
| `toolbar` | `#2F2347` |
| `text` | `#F3F0FA` |
| `muted` | `#B3AAC4` |
| `icon` | `#E2DCEF` |
| `disabled` | `#5E566E` |
| `field` | White 9% |
| `hover` | White 7% (toolbar and sidebar) |
| `strip-hover` | White 6% (background tabs, the + button and the All tabs button on the strip) |
| `separator` | `#4A3D63` |
| `divider` | `#0F0A19` |

Hover strength follows the surface a control sits on, not the kind of control. The Ladybird
button keeps its own hover and press fills in a private window.

The Ladybird button shows a filled domino mask (20 px, eye holes cut out) instead of the logomark. The window is titled
"Ladybird (Private)" in the Window menu, app switcher and taskbar. There is no "Private"
text badge in the toolbar.

### Status colors

| State | Light | Dark |
|---|---|---|
| No matches (find bar field) | Fill `#FDE8E8`, text `#B3261E` | Fill `#3A2225`, text `#FF9A8F` |
| Update ready dot | `#208A3A` with a 2 px ring in the strip color | same |
| Success icon | `#208A3A` | `#30B14F` |

### Contrast rules

- In increased contrast, selected tabs in all layouts use the `toolbar` fill and a 1 px `divider` outline.
- Body text: at least 4.5:1. Chrome text should aim for 7:1.
- Icons and thin marks: at least 3:1, and around 5:1 for anything with fine detail.
- Every pair in the token tables is checked in light, dark, private and increased contrast.
  New colors must be checked in all four.

---

## 6. Shape and elevation

### Radii

| Radius | Use |
|---|---|
| 3 px | Favicon placeholders |
| 4 to 5 px | Keycaps, small chips, buttons inside the field |
| 6 px | Toolbar buttons, Ladybird button, inactive tabs, list rows, menu items |
| 7 px | Push buttons, address field, text fields |
| 8 px | Active tab top corners, large buttons, cards |
| 10 px | Menus, selection cards, list groups |
| 12 px | Panels and popovers |

### Elevation

Every floating surface has a 1 px hairline ring (`edge`). Shadows are added by level:

| Level | Use | Light | Dark |
|---|---|---|---|
| Edge | Inline bars that sit on the page | Ring only | Ring only |
| Lift | Something being dragged (tab, bookmark row) | `0 1px 2px rgba(0,0,0,.18), 0 6px 16px rgba(0,0,0,.12)` | `0 1px 2px rgba(0,0,0,.36), 0 6px 16px rgba(0,0,0,.30)` |
| Popover | Menus, panels, suggestions, find bar, banners | `0 14px 36px rgba(0,0,0,.16)` | `0 14px 36px rgba(0,0,0,.45)` |
| Dialog | Anything that blocks the page | `0 18px 40px rgba(0,0,0,.22)` | `0 18px 40px rgba(0,0,0,.55)` |

---

## 7. Icons and the logomark

### UI icons

- Drawn on a 16 px grid with a 1.5 px stroke, round caps and round joins. Outline only,
  except the bookmarked star and the private window's domino mask.
- Rendered at 16 px inside the address field, menus and panels, at 18 px in toolbar buttons,
  and at 14 px on tabs.
- Every icon from 14 to 18 px keeps the same 1.5 px line, whatever its size: 1.33 on the
  16 px grid at 18 px, 1.5 at 16 px and 1.71 at 14 px. The Ladybird button and the native
  window controls are drawn on their own terms.
- Icon color is the `icon` token in the toolbar and `body` in panels. Never accent-colored.
- Icon colors are always opaque. Never draw an icon with a translucent stroke: where its lines overlap, the color adds up and the crossings show as brighter spots. To dim an icon (disabled, inactive window), apply opacity to the whole icon at once.
- Render icons from the vector at the screen's device pixel ratio, positioned on whole pixels. Never scale a pre-rendered bitmap.
- On 1× screens, small chrome icons (close, new tab, speaker, muted, sidebar, downloads) use a pixel-snapped drawing: 1 px lines on half-pixel coordinates so straight edges are crisp, and a 1.25 line for diagonal-only glyphs like ×. At 2× and above, use the regular drawing. See the "Icons at 1×" board.
- New icons are drawn in this style, never taken from another icon family. The window controls on
  Linux are the exception: they use the desktop's icon theme, and our own glyphs only where it
  lacks any of the four icons.

### The logomark

- The mark is a 2:3 Lissajous figure (x = sin 2t, y = sin 3t), scaled 179 : 145, drawn as
  one continuous line on a 22 × 18.4 grid.
- The artwork has a gradient along its strands, in a dark version for light surfaces and a
  bright one for dark surfaces. No shadow on the mark inside the window.
- The mark appears in the window only on the Ladybird button. Ladybird pages may show it
  large (About, welcome).

### App icon

- A soft lavender-grey tile (`#F5F2FB` to `#E9E5F2`, top to bottom) with a hairline edge,
  and the artwork at about 68% of the tile width.
- No shine, no shadow on the mark.
- The strands are slightly heavier than the artwork's, and heavier still at 32 px and
  smaller, so they don't fade.
- macOS: Apple's rounded-square grid, built in Icon Composer so the system's Dark, Clear
  and Tinted icon styles apply automatically.
- Windows: the same rounded-square tile as on macOS.
- Linux: the tile with a thin, slightly darker bottom edge (GNOME style).
- Private windows: a violet-dark tile (`#2F2347` to `#1D1430`) with the bright artwork.
- The icon inside the window in the dark theme, as in the update notice: a dark tile
  (`#2C2A33` to `#1D1C22`) with the bright artwork.

---

## 8. Components

### Buttons

| Kind | Look | Use |
|---|---|---|
| Primary | Accent fill, white text, weight 500 | The one main action in a panel, dialog or page |
| Secondary | `ctl` fill, text color | Every other action |
| Text button | No fill, `text` color, weight 500, underline on hover | Low-weight actions in panel headers and footers ("Clear finished", "All site settings") |
| Toolbar button | No fill at rest; `hover` fill on hover; `press` while pressed | Icon-only controls in the chrome |

- Push buttons are 28 px tall with a 7 px radius and 13 px text. Page-level actions (error
  pages, welcome) may use 32 px with an 8 px radius.
- At most one primary button per surface. Primary goes last (rightmost).
- Button labels are verbs: "Restore tabs", "Start browsing", "Send report".

### Menus

- 6 px item radius, keyboard shortcut right-aligned in `muted`.
- The highlighted item uses the selected-row colors.

### Panels

- Header: 15 px or 13 px weight 600 title, optional link button on the right.
- Footer: link buttons, left and right.
- Drill-in views (site settings → "Blocked on this page") replace the panel content in
  place with a back chevron in the header. They don't open a second panel.

### Selection controls

| Control | Spec |
|---|---|
| Switch | 32 × 18 px, 14 px knob. On: accent. Off: `track-off`. |
| Checkbox | 16 px, 4 px radius. Checked: accent fill with a white ✓. Unchecked: 1.5 px inset ring in `#6E6E75` (dark `#9A9AA2`). |
| Segmented control | 2 px track padding, 24 px segments with a 5 px radius. Selected segment: white fill (dark `#48484E`) |
| Selection cards | Used for choices with a picture (tab layout, search engine on the welcome page). Unselected: 1 px `sep` ring. Selected: accent outline and tint (see [Color](#5-color)). Don't add bold text or extra checkmarks on top. |
| Lists with a choice | Grouped list (10 px radius, `sep` ring, `sep-soft` row dividers). The selected row gets the light accent tint and a trailing accent ✓. |

### Text fields

- 28 px tall, 7 px radius, `ctl` fill (or `page` fill inside a panel) with no border.
- Placeholders say what to type, not instructions ("Search history", not "Type here to
  search your history").

### Pills and chips

- Warning and permission chips are 22 px tall, 5 px radius, 12 px weight 500 text.
- Warning pills ("Not secure", "Not wikipedia.org") use `warning-fill` with `warning-ink`
  text and icon.
- Show the zoom percentage before the star only when zoom differs from 100%.
  Use an 18 px pill at least 46 px wide with 11.5 px tabular figures and a
  full-height hit area.
- The location and microphone chips are neutral chips with a 16 px icon before their words.

### Focus

- One focus ring everywhere (see [Color](#5-color)), drawn outside the control.
- Only for keyboard focus. Never shown after a mouse click, except on the address field, which
  shows it whenever it has focus.

---

## 9. Surfaces

### Tabs

| State | Look |
|---|---|
| Active | Horizontal tabs join the toolbar; title in full `text` color, weight 400 |
| Dragging | Stays in the strip with a Lift shadow, flat (no tilt), slides sideways only |
| Loading | Accent ring (20 px, 1.5 px line) around the favicon, reaching only 2 px past the favicon slot so the title keeps about 6 px of room and nothing moves. The favicon shrinks to 10 px inside the ring so square icons never touch it. |
| Playing audio / muted | 20 px speaker button left of the close slot, shown while the tab was heard in the last 3.5 s; click to mute. Muted keeps the struck speaker. In sidebar rows (13 px titles) the speaker is a 16 px glyph in a 22 px button, in the `icon` color, so it matches the × in weight. In the collapsed sidebar rail, its badge has a 13 px glyph and overlaps the favicon's corner by about 7 px. |
| Using the microphone | A 14 px microphone glyph left of the speaker, or in the speaker's slot without it, in the speaker's color, shown while the page holds a capture stream and for 3 s after, whether or not the stream carries sound. It is not a button: a click on it goes to the tab, and its tooltip says "Using your microphone". In sidebar rows it is a 16 px glyph like the speaker. A tab too narrow for the speaker beside the microphone and the camera shows only those two, so it never hides which tabs use them. |
| Using the camera | A 14 px camera glyph left of the microphone, or where the microphone would be without it, shown while the page holds a camera capture stream and for 3 s after. Its glyph runs nearly to the sides of its box, so it stands 4 px from the microphone, or 2 px from the speaker without one, to leave the same 7 px between their shapes as between the microphone's and the speaker's. Otherwise like the microphone, with the tooltip "Using your camera". |
| Needs attention | A 7 px accent dot on the favicon's corner; clears on visit |
| Pinned | The indicators that take the favicon's place are centered and spaced as in a tab (14 + 4 + 14 + 20 px). A sidebar tile too narrow for them all leaves the speaker out. |
| Crashed | Warning glyph replaces the favicon |

### Address field

| State | Look |
|---|---|
| Idle | Registrable domain in `text`, the rest in `muted`. |
| Hover | Black 11% in light mode, white 11% in dark mode and white 12% in private windows. |
| Focused | White in light mode, `#3A3A3E` in dark mode and `#3B2E55` in private windows. Select the full URL and show the focus ring, also after a mouse click. |
| Typing | Inline completion only from addresses the person typed before |
| Not secure | "Not secure" warning pill replaces the site settings icon |
| Lookalike domain | "Not wikipedia.org" warning pill, and the odd character highlighted in `warning-fill` |
| Bookmarked | Filled star in the `icon` color |
| Permission requested | The permission's icon replaces the site settings icon, on the accent tint |
| Zoomed | Zoom chip before the star |
| Using location / microphone | "Using your location" chip before the zoom chip, and "Using your microphone" chip before that. Each says its words for 4 s after it appears, on its own timer, then shrinks to its 30 px icon. While the field has no room for a chip's words, it shows only its icon, keeping its tooltip and accessible name; resizing never restarts the timers. The field asks for room for the icons only, so a chip's words never widen the window. A click opens site settings. |
| Blank tab | Empty and focused, placeholder "Search or enter address", no site settings icon or star |

### Suggestions

- The field and its suggestions are one surface, in every tab layout. There is no separate
  popover: the field grows downward, and the text row stays exactly where it was, at the
  same left edge and with the same corner radius (7 px), so the text and caret never move.
  With the field in the toolbar, the surface keeps the field's width; in the sidebar it
  grows to 600 px over the page.
- While open, the surface has the field's focused fill and Popover elevation, and the focus
  ring runs around the whole surface, in place of its hairline edge. The ring never fades
  or jumps when the surface opens or closes.
- While editing, the site settings icon in the text row is replaced, in place, by the icon of
  what Return will do: the selected row's favicon or globe, or a magnifier for a search.
- A `sep-soft` divider, inset 8 px, separates the text row from the suggestions. Rows are
  34 px. The list has 6 px of padding top and bottom and 3 px at the sides, so the selected
  row's fill sits 3 px from the surface edge, with a 4 px radius that nests in the
  surface's 7 px corner. Inside a row, the icon sits 7 px from the row's left edge and the
  title 33 px, which puts them on the same columns as the text row's icon (10 px) and text
  (36 px).
- The surface only opens when there are rows to show, and shrinks back to the field when
  there are none. It is never shown empty.
- The top row is selected (selected-row colors), so Return acts on it.
- Search suggestions first, then history and bookmark matches, separated by a divider.
- "Switch to tab" is the only trailing hint; no "Return" keycaps, no "Search the web" labels.
- With no search engine set, the top row reads "Choose a search engine…" (with the typed
  text as context) and there are no search suggestions.

### Site settings

- Opened from the icon at the left of the field, which shows its pressed fill for as long as the
  panel is open. The "Not secure" pill in its place does the same.
- Header: favicon, domain, "Certificate" link.
- Permissions (location, camera, microphone, notifications) with Ask / Allow / Block menus.
- "Content blocking" switch, then "Blocked on this page" with a count, which drills in to
  the list of blocked requests grouped by filter list. "Report a broken site" and "Filter
  lists" sit at the bottom of the drill-in.
- "Cookies and site data" drill-in.
- Footer: "Reset permissions", "All site settings".
- A page that is not from a website (Ladybird's own pages, files, a new tab) shows the same
  icon, and the panel shows only the page's icon and title, one line saying it has no site
  settings, and "All site settings".

### Downloads

- The Downloads button shows an accent ring for progress. It stays until the list is
  cleared or the window closes. A failed download puts a warning dot on it.
- Rows: file type tile, name, progress bar while active, then status ("12.4 of 19.3 MB · 8
  seconds left", "4.2 MB", "Failed · The connection was interrupted"). Actions are icon
  buttons: pause, cancel, show in Finder/Explorer/Files, retry.
- Downloads are also in the Ladybird menu. The Ladybird button itself never shows download
  state.

### Feedback (alpha and nightly builds)

- A Feedback button at the right end of the toolbar, after the star and Downloads: 32 × 28,
  speech bubble with an exclamation mark, tooltip "Send feedback". Shown in alpha and nightly builds only,
  can be hidden in Settings → Feedback, and removed for release.
- A small amber dot (`#D9800F` light, `#F2A33A` dark, 7 px with a 2 px toolbar-colored ring)
  appears on it while crash reports are waiting. Not the icon color (it fuses with the glyph),
  not the accent, not green (green means an update is ready), no count.
- Clicking it opens a panel directly below it, right-aligned to it:
  1. Report a problem with this site (the site report flow, prefilled with the address):
     only on a website
  2. Report a bug: opens GitHub's new-issue page in a new tab, prefilled with version, OS
     and build where possible, and with whether the sandbox or GPU painting is off
  3. Crash reports, "2 to review": only while reports are waiting; opens the review page.
     The same amber dot as on the button sits just before "2 to review", so the label
     stays aligned with the rows above it

### Crash reports

- Nothing is ever sent without the person choosing to. Settings → Feedback → Crash reports:
  - Ask me (default): reports are kept on this computer until reviewed.
  - Never send: nothing is kept at all; no dot, no list, no files on disk.
- Crash reports live only in Settings → Feedback, not also under Privacy. Below the choice,
  while reports are waiting: "17 reports waiting" with a Review reports button.
- If the Feedback button is hidden and the mode is Ask me, reports are still kept, and
  Settings → Feedback is the only place they surface. No other reminder appears.
- After the alpha, the Feedback button and its switch go away; the Feedback section stays,
  with the crash reports setting, so it doesn't move between versions.
- A helper process that crashes and recovers on its own (GPU, network) shows no UI. The
  report is saved locally and waits behind the Feedback button.
- A crash the person saw (a tab's content) gets "Send crash report" next to Reload on the
  crashed-tab page. Left unanswered, its report waits in the list like any other.
- A tab crash's website is saved on this computer next to its report, never inside it, and
  never from a private window. Credentials and the fragment are dropped, and clearing history
  deletes it. It is only sent if the person ticks "Include website address". A group with more
  than one lists them under "Include website addresses", each with its own checkbox, off by
  default.
- Never a popup, and never anything at startup about earlier sessions.
- If repeated crashes make Ladybird change behavior (for example, falling back to software
  rendering), say so once, in the Feedback panel.
- Unsent reports delete themselves after 30 days. At most 100 wait at once; the oldest go first.
- The review page (about:crashes) is a list, not one report at a time:
  - Title "Crash reports" with a muted "17 not sent"; Delete all and Send all at the top right.
  - Each report is its own card (12 px radius, `tile` fill, 8 px apart), never rows in one
    shared box: they are separate things to send or delete, not parts of a whole.
  - One row per crash, named in plain words ("Graphics process", "Page on example.com", or
    "Page on 2 websites" when a group spans sites) with when it happened. Identical crashes
    (same process, signature and stack) collapse into one row; a report with no stack keeps a
    row of its own:
    "Graphics process · 14 times · last 2 hours ago".
  - Rows have Delete and Send. Clicking a row expands it in place: optional "What were you
    doing?" note, "Include website address" (off by default) when one was saved, a one-line summary of what's included with Show report, Delete and Send.
  - Show report on a group of identical crashes shows the latest, under "Showing the latest of 14.
    The others are the same crash."
  - With a single report, the list has one row, already expanded.
  - No button has default focus; sending is always a deliberate click.
  - Sent or deleted rows disappear. An empty list says "No crash reports waiting".
  - A "Crash report settings" link at the bottom goes to Settings → Feedback.

### Notification bars

Every window shows its notification bars directly below the toolbar (or at the top of the
page area in the sidebar layouts), one below the other in a fixed order:

- 32 px plus a `divider` line below, in the `toolbar` color.
- The `warning` icon (16 px) and one sentence in `text`, cut short with an ellipsis when the
  window is too narrow for it. Then any text buttons, and a close button if the bar can be
  closed. No amber fill.

### Sandbox off

When Ladybird runs with `--disable-sandbox`, every window shows a notification bar: "The
sandbox is off. Websites are less isolated from your computer."

- No close button and no action button. It can't be dismissed, because the state can't be
  changed from inside the browser, and it should be in every screenshot that ends up in a
  bug report.
- Bug reports and crash reports include "sandbox: off" in their prefilled details.
- Nothing else changes: no badge on the Ladybird button, no tint, nothing in the address
  field (which describes the site, not the browser).

### Painting on the CPU

When GPU painting is off, whether because of `--force-cpu-painting`, because no GPU could be
used or because painting on it failed, every window shows a notification bar, below the
sandbox one when both show: "Pages are painted on the CPU, which can be slow."

- A "Report a bug" text button, which opens a new bug report, and a close button.
- Closing it in one window closes it in every window until the browser is started again.
  Nothing remembers it, so a browser that keeps painting on the CPU keeps saying so.

### Ladybird menu

- 280 px wide, 26 px rows. Groups, in order:
  1. Profile row (current profile, opens the profile submenu)
  2. New Tab, New Window, New Private Window, Reopen Closed Tab
  3. History ▸, Bookmarks ▸, Downloads
  4. Zoom (− 100% +), Find in Page…
  5. Settings, Inspect ▸, Help ▸ (Send Feedback ▸, About Ladybird), then Quit on Linux
     and Windows only. macOS has Quit in the app menu, so the Ladybird menu leaves it out.
     Send Feedback holds the rows of the Feedback panel: Report Website Issue…, Report a
     Bug…, and Crash Reports (2 to Review) while reports are waiting.
- One right edge: shortcuts are right-aligned, submenu chevrons and the zoom control end at
  the same 10 px inset as the shortcuts.
- Zoom: `ctl`-filled − and + buttons, 28×22; the percentage between them is a borderless
  button that resets to 100%, in tabular figures.
- The Debug menu appears only when Settings → Advanced → "Show Debug menu" is on.
- Never put a group of one item in its own section.

### Find in page

- A bar anchored to the top right of the page, 40 px, Popover elevation.
- Field with the match count ("3 of 12"), previous, next, match case, close.
- No matches: the field gets the "no matches" fill, the count reads "No matches" in the
  status color, and previous/next are disabled. No shake.

### New tabs

New tabs are blank (`about:newtab` styled in the `page` color, so dark mode never flashes
white). The tab is titled "New Tab", and the address field never shows "about:newtab".

### Ladybird pages

- Content sits in a centered column. Settings centers its column in the space to the right
  of its sidebar.
- About: the logomark, "Ladybird" in 40 px with the release badge, one tagline, and a card
  with version, build and platform plus a Copy button. Nothing else.
- Welcome (`about:welcome`): the logomark at 56 px, the title, then one centered column, in this order: search engine (optional,
  nothing preselected, engines in alphabetical order; shown by name only in a three-column
  grid, never with logos or letter tiles, which
  would mean shipping other companies' trademarks or contacting their servers before anyone
  has chosen), Layout (all three layouts), Color, content blocking, update checks,
  default browser where available, then "Start browsing" (enabled when settings load).
- Error pages: icon, title, one line of detail, buttons, centered like every other
  single-message page ("Report sent"). Security errors may use two lines, because the
  second line protects people.

### Settings

- Sections in order are Appearance, Search, Startup and browsing, Memory, Privacy and
  security, Permissions, Content blocking, Feedback, Advanced. Open on Appearance.
  Link to `about:extensions` below the sections.
- The sidebar scrolls independently. At 760 px or narrower, use a section picker.
  At 520 px or narrower, stack controls below their labels.
- "Appearance" controls the browser theme. When "Websites" is set to System,
  sites follow the OS independently of the browser theme.
- Accent color is a row of round swatches. The first is System (a multicolor wheel, as in
  macOS), selected by default: the browser follows the OS accent until someone picks a
  color. Names live in tooltips and accessible names, never under the swatches. The
  welcome page shows the same row under "Color", right after Layout, and picking a swatch
  there recolors the real window around the page at once.
- Layout is three picture cards: Tabs on top, Tabs on the side, Everything in the sidebar.
  Update the previews with the theme, accent, sidebar position and website color
  scheme. With Tabs on the side, show "Sidebar position" below the cards.
  Everything in the sidebar stays on the left and always shows on hover when collapsed, so
  "Expand vertical tabs on hover" is hidden with it too. Welcome uses the same previews.
- Website languages is under Startup and browsing. Memory holds the tab
  unloading and process settings.
- Permissions: one row per permission (camera, microphone, location, notifications, …),
  each with its default and an "Exceptions…" button. Never one long list of sites.
- Advanced groups DNS settings above the Developer list, which includes
  "Maximum disk cache size" and "Show Debug menu".
- The sidebar shows the selected section with the `hover` fill.
- Settings and Welcome share groups with a 10 px radius, a 1 px `sep` border
  and inset `sep-soft` dividers. Rows are at least 52 px high with 16 px side
  padding. Use 13 px labels and 12 px `muted` descriptions.
- Setting names say what they do: "Show Debug menu", not "Advanced Debug Menu" or "Enable
  debug menu".

---

## 10. Motion

### Durations

| Name | Duration | Use |
|---|---|---|
| instant | 0 ms | Hover out, anything that must feel immediate |
| fast | 100 ms | Hover in, focus, menus, active tab |
| base | 160 ms | Tabs opening, closing, reordering |
| slow | 220 ms | Sidebar, anything that moves far |
| spin | 900 ms | One turn of the loading ring |

### Easing

| Name | Value | Use |
|---|---|---|
| enter | `cubic-bezier(0.2, 0, 0, 1)` | Things appearing or responding |
| exit | `cubic-bezier(0.4, 0, 1, 1)` | Things leaving |
| move | `cubic-bezier(0.3, 0, 0.2, 1)` | Things changing position |
| linear | `linear` | Spinners and progress only |

### Rules

- Never animate on hover beyond a fill fading in.
- Nothing loops except progress indicators.
- Menus open with a 0.97 → 1 scale and fade from their anchor; they close with a fade
  only (80 ms).
- With reduced motion, everything becomes an instant swap or a plain fade.

### Toolbar icon motion

| Control | Motion |
|---|---|
| Back / forward | The chevron nudges 2 px in its direction and springs back, 180 ms |
| Reload → stop | The arrow turns half a turn and, over the second half, cross-fades into the ✕, 340 ms. When the load ends, the ✕ simply fades back. |
| Site settings icon | The two slider knobs slide past each other while the panel is open, 240 ms |
| Star | The fill pops in (100 → 112 → 100%) when bookmarking; removing just fades the fill |
| Downloads | The arrow drops in from 4 px above when the button appears; bobs 2 px once when a download finishes |
| Feedback | The waiting-reports dot scales in (0 → 100%, base, enter) when the first report is saved. Later reports while the dot is showing change nothing, and the icon itself never moves, so a crash loop can't animate the toolbar. |
| New tab (+) | No motion. The new tab appearing is the feedback. |
| Ladybird button | No motion. Only its fill changes on hover, press and while the menu is open. |

### Sidebar collapse with tabs on the side

- Expanding and collapsing, over `slow` (220 ms) with `move`: the sidebar widens or narrows, and
  the page and its toolbar stay beside it. The page fills the rest of the window all the way,
  resizing on every frame, so what it centers goes straight to its place. Reversed midway, the
  sidebar goes back from where it is.
- Expanding the collapsed sidebar on hover, over `fast` (100 ms) with `enter`, and `exit` as it
  collapses again: only the sidebar moves, over the page. A pointer that returns to it on the way
  widens it again. Opening it for good from there moves only the page.
- Over the page, it stays for as long as a hidden sidebar would (see Hidden sidebar): until 200 ms
  after it is last in use, unless another delay is configured, with 16 px of leeway for the pointer.
  A press or an open menu keeps the collapsed sidebar from expanding. The new tab page doesn't
  expand it.

### Sidebar collapse with everything in the sidebar

Collapsed, the sidebar is past the window's left edge in its open layout, so nothing in it
changes, fades or resizes on the way. It only slides.

- Expanding and collapsing, over `slow` (220 ms) with `move`: the sidebar and the page slide
  together, the page's left edge on the sidebar's right one. The page fills the rest of the
  window all the way, resizing on every frame, so what it centers goes straight to its place.
- Showing the collapsed sidebar over the page, over `fast` (100 ms) with `enter`, and `exit`
  as it leaves: only the sidebar moves. It has the delay and the duration that are configured
  for expanding vertical tabs on hover. Expanding it from there moves only the page.
- The traffic lights are part of the sidebar's top row, and slide with it.
- What opens from the collapsed sidebar with the keyboard, such as All Tabs, has it there at
  once rather than sliding in behind.

The full motion catalog (tabs, sidebar, suggestions, swipe navigation, find, bookmarks,
zoom chip, drag and drop) is on the canvas's motion spec board.

---

## 11. Interaction and keyboard

### Pointer

| Situation | Behavior |
|---|---|
| Tooltips | After 500 ms of hover. Once one has shown, neighbouring tooltips appear at once for the next 1.5 s. |
| Tab close | A tab too narrow for both its favicon and its × shows only its favicon, and once selected, its × in the favicon's place. Middle-click anywhere on a tab closes it. In the collapsed sidebar rail the × stays a hover badge, so favicons aren't covered. |
| Width lock | After closing a tab by clicking, tab widths stay fixed until the pointer leaves the strip, plus 300 ms, so the next × lands under the cursor. |
| Dragging tabs | Starts after 4 px. The tab stays in the strip and slides along it until pulled 40 px away (up or down; sideways out of the sidebar in vertical mode), then comes loose as a window preview. Esc cancels. |
| Dropping | A link, URL or file dropped on the strip opens a new tab at the marker; on the bookmarks bar it becomes a bookmark; on the page, the page decides. |
| Swiping | Two-finger horizontal swipe goes back or forward. Commits past 30% of the width or on a fast flick. |
| Empty strip | Double-click does what the platform does on a title bar. It never opens a tab. |
| Scrolling the strip | Scrolls overflowing tabs. Never switches tabs. |
| Address field | First click selects all, a second click places the caret. Esc restores the address; a second Esc leaves the field. |
| Menus | Open on press; releasing over an item chooses it. Submenus open after 150 ms and stay open while moving diagonally toward them. |
| Bookmarks bar folders | Behave like a menu bar: a click opens a folder; while one is open, moving over another folder switches to it. A folder closes only on a click outside, Esc or choosing an item, never because the pointer left it. |
| Hit areas | Visible controls at least 28 px; hit areas at least 32 px. |

### Focus order

Ladybird button → tabs (one stop; arrow keys move between tabs) → back, forward, reload →
address field → page.

### Shortcuts

| Action | macOS | Windows | Linux |
|---|---|---|---|
| New tab | ⌘T | Ctrl+T | Ctrl+T |
| Close tab | ⌘W, ⌘F4 | Ctrl+W, Ctrl+F4 | Ctrl+W, Ctrl+F4 |
| Close window | ⇧⌘W | Ctrl+Shift+W | Ctrl+Shift+W |
| Reopen closed tab | ⇧⌘T | Ctrl+Shift+T | Ctrl+Shift+T |
| Open file | ⌘O | Ctrl+O | Ctrl+O |
| New window | ⌘N | Ctrl+N | Ctrl+N |
| New private window | ⇧⌘N | Ctrl+Shift+N | Ctrl+Shift+N |
| Next tab | ⌃Tab, ⌥⌘→, ⇧⌘], ⌘Page Down | Ctrl+Tab, Ctrl+Page Down | Ctrl+Tab, Ctrl+Page Down |
| Previous tab | ⌃⇧Tab, ⌥⌘←, ⇧⌘[, ⌘Page Up | Ctrl+Shift+Tab, Ctrl+Page Up | Ctrl+Shift+Tab, Ctrl+Page Up |
| Go to tab 1–8 / last tab | ⌘1–8 / ⌘9 | Ctrl+1–8 / Ctrl+9 | Ctrl+1–8 / Ctrl+9, Alt+1–8 / Alt+9 |
| Search all tabs | ⇧⌘A | Ctrl+Shift+A | Ctrl+Shift+A |
| Focus address field | ⌘L, ⌥D | Ctrl+L, Alt+D | Ctrl+L, Alt+D |
| Back | ⌘[, ⌘← | Alt+←, Backspace | Alt+← |
| Forward | ⌘], ⌘→ | Alt+→, Shift+Backspace | Alt+→ |
| Home | ⇧⌘H | Alt+Home | Alt+Home |
| Reload | ⌘R, F5 | Ctrl+R, F5 | Ctrl+R, F5 |
| Hard reload | ⇧⌘R, ⌥⌘R | Ctrl+Shift+R, Ctrl+F5 | Ctrl+Shift+R, Ctrl+F5 |
| Find | ⌘F | Ctrl+F | Ctrl+F |
| Next match | ⌘G | F3, Ctrl+G | F3 (also Ctrl+G on GNOME) |
| Previous match | ⇧⌘G | Shift+F3, Ctrl+Shift+G | Shift+F3 (also Ctrl+Shift+G on GNOME) |
| Zoom in | ⌘+, ⌘= | Ctrl++, Ctrl+= | Ctrl++, Ctrl+= |
| Zoom out | ⌘− | Ctrl+− | Ctrl+− |
| Reset zoom | ⌘0 | Ctrl+0 | Ctrl+0 |
| Bookmark page | ⌘D | Ctrl+D | Ctrl+D |
| Bookmark all tabs | ⇧⌘D | Ctrl+Shift+D | Ctrl+Shift+D |
| Bookmarks | ⌥⌘B | Ctrl+Shift+O | Ctrl+Shift+O |
| Show bookmarks bar | ⇧⌘B | Ctrl+Shift+B | Ctrl+Shift+B |
| History | ⌘Y | Ctrl+H | Ctrl+H |
| Clear browsing data | ⇧⌘⌫ | Ctrl+Shift+Delete | Ctrl+Shift+Delete |
| Downloads | ⌥⌘L | Ctrl+J | Ctrl+J |
| Show or hide sidebar | ⌥⌘S | Ctrl+Shift+S | Ctrl+Shift+S |
| Settings | ⌘, | Ctrl+, | Ctrl+, |
| Move between chrome and page | F6 | F6 | F6 |
| Undo | ⌘Z | Ctrl+Z | Ctrl+Z |
| Redo | ⇧⌘Z | Ctrl+Shift+Z, Ctrl+Y | Ctrl+Shift+Z |
| Cut / copy / paste | ⌘X / ⌘C / ⌘V | Ctrl+X / Ctrl+C / Ctrl+V | Ctrl+X / Ctrl+C / Ctrl+V |
| Paste and match style | ⌥⇧⌘V, ⇧⌘V | Ctrl+Shift+V | Ctrl+Shift+V |
| Select all | ⌘A | Ctrl+A | Ctrl+A |
| View page source | ⌥⌘U | Ctrl+U | Ctrl+U |
| Enable or disable DevTools | ⇧⌘I, ⇧⌘C, F12 | Ctrl+Shift+I, Ctrl+Shift+C, F12 | Ctrl+Shift+I, Ctrl+Shift+C, F12 |
| Open Task Manager | ⇧⌘M | Ctrl+Shift+M | Ctrl+Shift+M |
| Minimize window | ⌘M | — | — |
| Hide Ladybird | ⌘H | — | — |
| Quit | ⌘Q | — | Ctrl+Q |

Don't print shortcuts inside panels or footers. They belong in menus and tooltips.

---

## 12. Writing

**Case.**

- Buttons, headings, labels, settings and captions use sentence case: "Show bookmarks bar",
  "Report a broken site".
- Menu items use Title Case: "Open Link in New Tab".

**Voice.** Plain, calm, specific. Say what happened and what the person can do. No
exclamation marks, no apologies, no jokes in errors.

**Names.** Use one name per concept, everywhere:

| Concept | Name | Not |
|---|---|---|
| The menu button | Ladybird button / Ladybird menu | app menu, profile button, hamburger |
| Blocking ads, trackers and more | Content blocking | tracker blocking, ad blocker, shield |
| The panel from the left of the field | Site settings | site info, page info |
| Windows that keep nothing | Private window | incognito, InPrivate |
| `about:welcome` | Welcome | onboarding, first run |

**Numbers and units.** "12.4 of 19.3 MB", "8 seconds left", "125%", "3 of 12". Use a thin
middle dot (·) to join short facts on one line.

**Ellipsis.** Use "…" (one character) on menu items and buttons that need more input
before they act ("Choose a search engine…", "Clear history…").

**Security and privacy text may say more.** Certificate errors, the
full-screen notice ("example.org is now full screen · Press Esc to exit") and what a report
sends must stay, even though they add words.

---

## 13. Accessibility

- Every control has an accessible name. Icon-only buttons get an `aria-label`, and a
  tooltip with the same text plus its shortcut.
- State is exposed, not only drawn: `aria-pressed` on toggles (star), `aria-checked` on
  switches and checkboxes, `aria-selected` on suggestion rows, `aria-current` on the active
  tab and sidebar section, `aria-disabled` on unavailable actions.
- Support the platform's increased-contrast mode (see the token tables), reduced motion, and
  the system text size where the platform offers it.
