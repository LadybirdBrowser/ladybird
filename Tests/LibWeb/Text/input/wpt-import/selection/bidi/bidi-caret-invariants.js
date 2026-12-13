// Shared helpers for bidirectional caret and selection invariant tests.
// Within a single line, these invariants hold for both visual-order and
// logical-order engines. Across paragraphs whose resolved direction differs,
// requiring one arrow key to keep making progress rules out per-paragraph
// logical arrow mapping when it causes oscillation.

"use strict";

const ARROW_LEFT = "\uE012";
const ARROW_RIGHT = "\uE014";
const SHIFT = "\uE008";
const CONTROL = "\uE009";
const ALT = "\uE00A";

function wordModifier() {
  return navigator.platform.includes("Mac") ? ALT : CONTROL;
}

function oppositeDir(dir) {
  return dir === "left" ? "right" : "left";
}

function sendArrow(dir, {shift = false, word = false} = {}) {
  const key = dir === "left" ? ARROW_LEFT : ARROW_RIGHT;
  const mods = [];
  if (word) {
    mods.push(wordModifier());
  }
  if (shift) {
    mods.push(SHIFT);
  }
  let actions = new test_driver.Actions();
  for (const mod of mods) {
    actions = actions.keyDown(mod);
  }
  actions = actions.keyDown(key).keyUp(key);
  for (let i = mods.length - 1; i >= 0; i--) {
    actions = actions.keyUp(mods[i]);
  }
  return actions.send();
}

function isInsideNonEditable(host, node) {
  if (!node || !host.contains(node) || node === host) {
    return false;
  }
  const el = node.nodeType === Node.ELEMENT_NODE ? node : node.parentElement;
  return Boolean(el && host.contains(el) && !el.isContentEditable);
}

// Normalize text-node endpoints to their parent element boundary so
// (textNode, 0) matches (parent, index) and (textNode, len) matches
// (parent, index + 1).
function normalizePoint(host, node, offset) {
  if (!node || !host.contains(node)) {
    return {node: null, offset: -1};
  }
  if (node.nodeType === Node.TEXT_NODE && node.parentNode &&
      host.contains(node.parentNode)) {
    const idx = Array.prototype.indexOf.call(node.parentNode.childNodes, node);
    if (offset === 0) {
      return {node: node.parentNode, offset: idx};
    }
    if (offset === node.data.length) {
      return {node: node.parentNode, offset: idx + 1};
    }
  }
  return {node, offset};
}

function pointKey(host, node, offset) {
  const norm = normalizePoint(host, node, offset);
  if (!norm.node) {
    return "OUTSIDE";
  }
  const path = [];
  let cur = norm.node;
  while (cur && cur !== host) {
    const parent = cur.parentNode;
    if (!parent) {
      return "DETACHED";
    }
    path.push(Array.prototype.indexOf.call(parent.childNodes, cur));
    cur = parent;
  }
  path.reverse();
  return `${path.length ? path.join(".") : "host"}@${norm.offset}`;
}

function compareDomPoints(host, aNode, aOffset, bNode, bOffset) {
  const normA = normalizePoint(host, aNode, aOffset);
  const normB = normalizePoint(host, bNode, bOffset);
  if (!normA.node || !normB.node) {
    return 0;
  }
  const rA = document.createRange();
  rA.setStart(normA.node, normA.offset);
  rA.collapse(true);
  const rB = document.createRange();
  rB.setStart(normB.node, normB.offset);
  rB.collapse(true);
  return Math.sign(rA.compareBoundaryPoints(Range.START_TO_START, rB));
}

function createEditableAdapter(host) {
  return {
    getState() {
      const sel = getSelection();
      const anchorNode = sel.anchorNode;
      const focusNode = sel.focusNode;
      const anchorKey = pointKey(host, anchorNode, sel.anchorOffset);
      const focusKey = pointKey(host, focusNode, sel.focusOffset);
      const normalizedCollapsed =
        anchorKey !== "OUTSIDE" && anchorKey !== "DETACHED" &&
        anchorKey === focusKey;
      return {
        anchorNode,
        anchorOffset: sel.anchorOffset,
        focusNode,
        focusOffset: sel.focusOffset,
        isCollapsed: sel.isCollapsed || normalizedCollapsed,
        anchorInHost: Boolean(anchorNode && host.contains(anchorNode)),
        focusInHost: Boolean(focusNode && host.contains(focusNode)),
        anchorInNonEditable: Boolean(
          anchorNode && isInsideNonEditable(host, anchorNode)),
        focusInNonEditable: Boolean(
          focusNode && isInsideNonEditable(host, focusNode)),
        anchorKey,
        focusKey,
      };
    },
    validateState(state, context) {
      assert_true(state.anchorInHost,
        `${context}: anchor must stay inside editing host`);
      assert_true(state.focusInHost,
        `${context}: focus must stay inside editing host`);
      assert_false(state.anchorInNonEditable,
        `${context}: anchor must not enter contenteditable="false"`);
      assert_false(state.focusInNonEditable,
        `${context}: focus must not enter contenteditable="false"`);
    },
    compareFocusToInitialAnchor(state, initialState) {
      return compareDomPoints(
        host,
        state.focusNode, state.focusOffset,
        initialState.anchorNode, initialState.anchorOffset);
    },
  };
}

function createTextareaAdapter(textarea) {
  return {
    getState() {
      const start = textarea.selectionStart;
      const end = textarea.selectionEnd;
      const dir = textarea.selectionDirection;
      const anchor = dir === "backward" ? end : start;
      const focus = dir === "backward" ? start : end;
      return {
        start,
        end,
        dir,
        anchor,
        focus,
        isCollapsed: start === end,
        anchorKey: String(anchor),
        focusKey: String(focus),
      };
    },
    validateState(state, context) {
      const len = textarea.value.length;
      assert_true(state.anchor >= 0 && state.anchor <= len,
        `${context}: anchor offset out of bounds (${state.anchor})`);
      assert_true(state.focus >= 0 && state.focus <= len,
        `${context}: focus offset out of bounds (${state.focus})`);
    },
    compareFocusToInitialAnchor(state, initialState) {
      return Math.sign(state.focus - initialState.anchor);
    },
  };
}

// Track repeated A -> B transitions or >2 visits to the same DOM point.
// A DOM boundary offset between opposite-direction runs has two visual
// affinities (upstream/downstream), so a valid visual-order walk across an
// embedded run may visit that boundary offset twice via distinct steps
// (e.g. 3->4, 4->6, 6->5, 5->4, 4->8), but never repeats an A -> B step or
// visits any point 3 times.
// Note: because DOM Selection does not expose caret affinity, fixtures using
// this tracker must use embedded runs of >= 2 characters (all current fixtures
// use >= 3) so a single keystroke never reports the exact same DOM offset twice
// consecutively solely due to an affinity flip across a 1-character run.
function createCycleTracker(initialKey, stallMessage = "stalled before target edge") {
  const counts = new Map([[initialKey, 1]]);
  const edges = new Set();
  return {
    record(prevKey, curKey, ctx) {
      assert_not_equals(curKey, prevKey, `${ctx}: ${stallMessage}`);
      const edge = `${prevKey}->${curKey}`;
      assert_false(edges.has(edge), `${ctx}: entered cycle (repeated ${edge})`);
      edges.add(edge);
      const nextCount = (counts.get(curKey) || 0) + 1;
      assert_less_than_equal(nextCount, 2,
        `${ctx}: entered cycle (visited ${curKey} ${nextCount} times)`);
      counts.set(curKey, nextCount);
    },
  };
}

// Precondition for requestedDir === "auto": reset() places a collapsed caret
// at an outer edge of the editing host so only one horizontal arrow extends
// into the content (probing "left" vs. "right" lets both visual Shift+Arrow
// and Firefox's default logical Shift+Arrow pass without taking sides).
async function resolveGrowDir(adapter, reset, requestedDir, {word = false, label}) {
  if (requestedDir !== "auto") {
    return requestedDir;
  }
  reset();
  const s0 = adapter.getState();
  adapter.validateState(s0, `${label} probe initial`);
  for (const candidate of ["left", "right"]) {
    reset();
    await sendArrow(candidate, {shift: true, word});
    const s1 = adapter.getState();
    adapter.validateState(s1, `${label} probe Shift+${candidate}`);
    if (s1.focusKey !== s0.focusKey) {
      return candidate;
    }
  }
  assert_unreached(
    `${label}: neither Shift+Left nor Shift+Right moved focus from ${s0.focusKey}`);
}

function createCheckpointTracker(mustVisit, initialState) {
  const visited = mustVisit.map(cp => Boolean(cp.match(initialState)));
  return {
    record(state) {
      for (let i = 0; i < mustVisit.length; i++) {
        if (!visited[i] && mustVisit[i].match(state)) {
          visited[i] = true;
        }
      }
    },
    assertAllVisited(label, trail) {
      for (let i = 0; i < mustVisit.length; i++) {
        assert_true(visited[i],
          `${label}: skipped required content (${mustVisit[i].label}) [${trail.join(" -> ")}]`);
      }
    },
  };
}

async function assertSweepNoTrap(
    adapter, {reset, isAtTarget, dir, maxSteps, word = false,
      mustVisit = [], label}) {
  reset();
  let cur = adapter.getState();
  adapter.validateState(cur, `${label} initial`);
  let prev = cur.focusKey;
  const tracker = createCycleTracker(prev, "stalled before target edge");
  const trail = [prev];
  const checkpoints = createCheckpointTracker(mustVisit, cur);

  for (let step = 1; step <= maxSteps; step++) {
    if (isAtTarget(cur)) {
      break;
    }
    await sendArrow(dir, {word});
    cur = adapter.getState();
    trail.push(cur.focusKey);
    const ctx = `${label} step ${step} [${trail.join(" -> ")}]`;
    adapter.validateState(cur, ctx);
    tracker.record(prev, cur.focusKey, ctx);
    checkpoints.record(cur);
    prev = cur.focusKey;
    if (isAtTarget(cur)) {
      break;
    }
  }

  assert_true(isAtTarget(cur),
    `${label}: did not reach target edge in ${maxSteps} steps [${trail.join(" -> ")}]`);
  checkpoints.assertAllVisited(label, trail);
  return trail;
}

async function assertOppositeArrowsDistinct(
    adapter, {reset, shift = false, label}) {
  reset();
  const s0 = adapter.getState();
  adapter.validateState(s0, `${label} initial`);

  await sendArrow("left", {shift});
  const sLeft = adapter.getState();
  adapter.validateState(sLeft, `${label} after left`);
  if (shift) {
    assert_equals(sLeft.anchorKey, s0.anchorKey,
      `${label}: anchor drifted after Shift+Left`);
  }

  reset();
  await sendArrow("right", {shift});
  const sRight = adapter.getState();
  adapter.validateState(sRight, `${label} after right`);
  if (shift) {
    assert_equals(sRight.anchorKey, s0.anchorKey,
      `${label}: anchor drifted after Shift+Right`);
  }

  const prefix = shift ? "Shift+" : "";
  assert_not_equals(sLeft.focusKey, s0.focusKey,
    `${label}: ${prefix}Left stalled at ${s0.focusKey}`);
  assert_not_equals(sRight.focusKey, s0.focusKey,
    `${label}: ${prefix}Right stalled at ${s0.focusKey}`);
  assert_not_equals(sLeft.focusKey, sRight.focusKey,
    `${label}: ${prefix}Left and ${prefix}Right both moved from ${s0.focusKey} to ${sLeft.focusKey}`);
}

async function assertPairReversible(
    adapter, {reset, firstDir, shift = false, label}) {
  const secondDir = oppositeDir(firstDir);
  reset();
  const s0 = adapter.getState();
  adapter.validateState(s0, `${label} initial`);

  await sendArrow(firstDir, {shift});
  const s1 = adapter.getState();
  adapter.validateState(s1, `${label} after ${firstDir}`);
  assert_not_equals(s1.focusKey, s0.focusKey,
    `${label}: first ${firstDir} press stalled at ${s0.focusKey}`);

  await sendArrow(secondDir, {shift});
  const s2 = adapter.getState();
  adapter.validateState(s2, `${label} after ${firstDir}+${secondDir}`);
  if (shift) {
    assert_equals(s2.anchorKey, s0.anchorKey,
      `${label}: anchor drifted during Shift round-trip`);
    assert_true(s2.isCollapsed,
      `${label}: Shift+${firstDir} then Shift+${secondDir} did not collapse`);
  }
  assert_equals(s2.focusKey, s0.focusKey,
    `${label}: ${firstDir} then ${secondDir} did not return to start ` +
    `(${s0.focusKey} -> ${s1.focusKey} -> ${s2.focusKey})`);
}

async function assertShiftRoundTrip(
    adapter, {reset, isAtTarget, growDir, maxGrowSteps, word = false,
      maxShrinkSteps = maxGrowSteps, mustVisit = [], label}) {
  assert_equals(typeof isAtTarget, "function",
    `${label}: isAtTarget predicate is required`);
  const activeGrowDir = await resolveGrowDir(
    adapter, reset, growDir, {word, label});
  const shrinkDir = oppositeDir(activeGrowDir);
  reset();
  const initialState = adapter.getState();
  let cur = initialState;
  adapter.validateState(cur, `${label} initial`);
  const initialAnchor = cur.anchorKey;

  let prev = cur.focusKey;
  const growTracker = createCycleTracker(prev, "stalled while growing selection");
  const growTrail = [prev];
  const growCheckpoints = createCheckpointTracker(mustVisit, cur);
  let growCount = 0;

  for (let step = 1; step <= maxGrowSteps; step++) {
    if (isAtTarget(cur)) {
      break;
    }
    await sendArrow(activeGrowDir, {shift: true, word});
    cur = adapter.getState();
    growTrail.push(cur.focusKey);
    const ctx = `${label} grow step ${step} [${growTrail.join(" -> ")}]`;
    adapter.validateState(cur, ctx);
    assert_equals(cur.anchorKey, initialAnchor,
      `${ctx}: anchor drifted while growing`);
    growTracker.record(prev, cur.focusKey, ctx);
    assert_false(cur.isCollapsed && cur.focusKey === initialAnchor,
      `${ctx}: selection looped back to starting anchor while growing`);
    growCheckpoints.record(cur);
    prev = cur.focusKey;
    growCount = step;
  }

  assert_greater_than(growCount, 0, `${label}: did not grow selection`);
  assert_true(isAtTarget(cur),
    `${label}: did not reach target edge during grow [${growTrail.join(" -> ")}]`);
  growCheckpoints.assertAllVisited(`${label} (grow)`, growTrail);

  const growSign = adapter.compareFocusToInitialAnchor(cur, initialState);
  const shrinkTracker = createCycleTracker(prev, "stalled while shrinking selection");
  const shrinkTrail = [prev];
  const shrinkCheckpoints = createCheckpointTracker(mustVisit, cur);

  for (let step = 1; step <= maxShrinkSteps; step++) {
    await sendArrow(shrinkDir, {shift: true, word});
    cur = adapter.getState();
    shrinkTrail.push(cur.focusKey);
    const ctx = `${label} shrink step ${step} [${shrinkTrail.join(" -> ")}]`;
    adapter.validateState(cur, ctx);
    assert_equals(cur.anchorKey, initialAnchor,
      `${ctx}: anchor drifted while shrinking`);
    shrinkTracker.record(prev, cur.focusKey, ctx);
    shrinkCheckpoints.record(cur);
    prev = cur.focusKey;

    if (cur.isCollapsed && cur.focusKey === initialAnchor) {
      shrinkCheckpoints.assertAllVisited(`${label} (shrink)`, shrinkTrail);
      return {growTrail, shrinkTrail};
    }

    // In word mode, platform word-boundary rules are asymmetric between left
    // and right, so crossing past the anchor on shrink is intentionally allowed.
    if (word && growSign !== 0 &&
        adapter.compareFocusToInitialAnchor(cur, initialState) * growSign <= 0) {
      return {growTrail, shrinkTrail};
    }
  }

  assert_true(cur.isCollapsed && cur.focusKey === initialAnchor,
    `${label}: did not shrink back to anchor ${initialAnchor} ` +
    `(grow: [${growTrail.join(" -> ")}], shrink: [${shrinkTrail.join(" -> ")}])`);
  return {growTrail, shrinkTrail};
}
