// CSS pixels throughout. A drag cannot turn back into a click on release.
const MOUSE_SLOP = 4;
const TOUCH_SLOP = 10;
const TOUCH_AIM_SLOP = 6;
const TOUCH_AIM_HOLD_MS = 140;
const DOUBLE_CLICK_MS = 350;
const DOUBLE_TAP_PX = 28;
const TRIPLE_GUARD_MS = 120;

export function zoomView([x, y], [X, Y], width, height) {
  return {
    cx: (x + X) / 2,
    cy: (y + Y) / 2,
    s: Math.max(1e-7, Math.min(1e4, 0.96 * Math.min(width / Math.abs(x - X), height / Math.abs(y - Y))))
  };
}
export function gestures(canvas, r, { pick, dblclick, cursor, leave, changing, schedule, scheduleWheel, close, touchAim }) {
  let drag, standaloneTimer;
  let lastUp = null;
  let lastDbl = null;
  const touches = new Map();
  let touchState = null;

  function pointOf(e) {
    if (
      typeof canvas.getBoundingClientRect === 'function' &&
      typeof e.clientX === 'number' &&
      typeof e.clientY === 'number'
    ) {
      const rect = canvas.getBoundingClientRect();
      if (rect && (rect.width > 0 || rect.height > 0)) {
        return [e.clientX - rect.left, e.clientY - rect.top];
      }
    }
    return [e.offsetX, e.offsetY];
  }

  function releaseCapture(pointerId) {
    try {
      if (canvas.hasPointerCapture?.(pointerId)) canvas.releasePointerCapture?.(pointerId);
    } catch {}
  }

  function finishTouchInteraction(st) {
    const wasDragging = !!r.dragging;
    r.dragging = false;
    r.setRubber?.(null);
    if (r.interacting || (wasDragging && st?.viewChanged) || st?.viewChanged) {
      r.frame();
    }
    if (st?.viewChanged) {
      if (st.multi && scheduleWheel) scheduleWheel();
      else schedule?.();
    }
  }

  function clearAimTimer(st) {
    if (st?.aimTimer != null) {
      clearTimeout(st.aimTimer);
      st.aimTimer = null;
    }
  }

  function cancelTouches() {
    if (!touches.size && !touchState) return;
    for (const id of touches.keys()) releaseCapture(id);
    touches.clear();
    const st = touchState;
    touchState = null;
    clearAimTimer(st);
    if (st?.aimMode) touchAim?.cancel?.();
    lastUp = null;
    lastDbl = null;
    finishTouchInteraction(st);
  }

  function handleTouchDown(e) {
    e.preventDefault?.();
    clearTimeout(standaloneTimer);
    if (drag) cancelDrag();
    const a = pointOf(e);
    if (touches.has(e.pointerId)) {
      touches.set(e.pointerId, { x: a[0], y: a[1] });
      return;
    }
    if (touches.size >= 2) {
      if (touchState) {
        touchState.multi = true;
        touchState.moved = true;
      }
      return;
    }
    canvas.focus?.({ preventScroll: true });
    try {
      canvas.setPointerCapture?.(e.pointerId);
    } catch {}
    touches.set(e.pointerId, { x: a[0], y: a[1] });
    if (touches.size === 1) {
      const aimMode = !!touchAim?.active?.();
      touchState = {
        start: a,
        panLast: a,
        moved: false,
        multi: false,
        viewChanged: false,
        aimMode,
        aiming: false,
        aimTimer: null
      };
      if (aimMode) {
        const st = touchState;
        st.aimTimer = setTimeout(() => {
          st.aimTimer = null;
          if (touchState !== st || !st.aimMode || st.multi || st.aiming || touches.size !== 1) return;
          if (!touchAim?.active?.()) {
            st.aimMode = false;
            return;
          }
          st.aiming = true;
          st.moved = true;
          lastUp = null;
          lastDbl = null;
          close?.();
          const cur = touches.values().next().value;
          const pt = cur ? [cur.x, cur.y] : st.start;
          touchAim.start?.(pt);
          touchAim.move?.(pt);
        }, TOUCH_AIM_HOLD_MS);
      }
    } else if (touches.size === 2) {
      if (!touchState) {
        touchState = {
          start: a,
          panLast: a,
          moved: true,
          multi: true,
          viewChanged: false,
          aimMode: false,
          aiming: false,
          aimTimer: null
        };
      } else {
        clearAimTimer(touchState);
        if (touchState.aimMode) {
          touchState.aimMode = false;
          touchState.aiming = false;
          touchAim?.cancel?.();
        }
        touchState.multi = true;
        touchState.moved = true;
      }
      lastUp = null;
      lastDbl = null;
      r.setRubber?.(null);
      close?.();
      r.dragging = true;
    }
  }

  function handleTouchMove(e) {
    if (!touches.has(e.pointerId) || !touchState) return;
    e.preventDefault?.();
    const b = pointOf(e);
    if (touches.size === 2) {
      const entries = [...touches.entries()];
      const [id0, p0] = entries[0];
      const [id1, p1] = entries[1];
      const prev0x = p0.x, prev0y = p0.y;
      const prev1x = p1.x, prev1y = p1.y;
      if (e.pointerId === id0) {
        p0.x = b[0];
        p0.y = b[1];
      } else {
        p1.x = b[0];
        p1.y = b[1];
      }
      const m0x = (prev0x + prev1x) / 2;
      const m0y = (prev0y + prev1y) / 2;
      const m1x = (p0.x + p1.x) / 2;
      const m1y = (p0.y + p1.y) / 2;
      const d0 = Math.hypot(prev1x - prev0x, prev1y - prev0y);
      const d1 = Math.hypot(p1.x - p0.x, p1.y - p0.y);
      touchState.multi = true;
      touchState.moved = true;
      lastUp = null;
      lastDbl = null;
      r.dragging = true;
      changing?.();
      let changed = false;
      if (d0 >= 1 && d1 >= 1 && Math.abs(d1 - d0) > 1e-6) {
        r.zoomAt(d1 / d0, m0x, m0y, true);
        changed = true;
      }
      const dx = m1x - m0x;
      const dy = m1y - m0y;
      if (Math.abs(dx) > 1e-6 || Math.abs(dy) > 1e-6) {
        r.panBy(dx, dy);
        changed = true;
      }
      if (changed) touchState.viewChanged = true;
      return;
    }
    const p = touches.get(e.pointerId);
    p.x = b[0];
    p.y = b[1];
    if (touchState.aimMode) {
      if (!touchAim?.active?.()) {
        clearAimTimer(touchState);
        touchState.aimMode = false;
        touchState.aiming = false;
        touchAim?.cancel?.();
        return;
      }
      if (!touchState.aiming) {
        if (Math.hypot(b[0] - touchState.start[0], b[1] - touchState.start[1]) < TOUCH_AIM_SLOP) return;
        clearAimTimer(touchState);
        touchState.aiming = true;
        touchState.moved = true;
        lastUp = null;
        lastDbl = null;
        close?.();
        touchAim.start?.(b);
      }
      touchAim.move?.(b);
      return;
    }
    if (!touchState.moved) {
      if (Math.hypot(b[0] - touchState.start[0], b[1] - touchState.start[1]) < TOUCH_SLOP) return;
      touchState.moved = true;
      lastUp = null;
      lastDbl = null;
      close?.();
    }
    const dx = b[0] - touchState.panLast[0];
    const dy = b[1] - touchState.panLast[1];
    if (Math.abs(dx) > 1e-6 || Math.abs(dy) > 1e-6) {
      r.dragging = true;
      changing?.();
      r.panBy(dx, dy);
      touchState.panLast = b;
      touchState.viewChanged = true;
    }
  }

  function handleTouchUp(e) {
    if (!touches.has(e.pointerId)) return;
    e.preventDefault?.();
    if (touches.size === 1 && touchState?.aimMode) {
      const upPt = pointOf(e);
      const st = touchState;
      touchState = null;
      clearAimTimer(st);
      releaseCapture(e.pointerId);
      touches.delete(e.pointerId);
      lastUp = null;
      lastDbl = null;
      r.dragging = false;
      if (!touchAim?.active?.()) {
        touchAim?.cancel?.();
        return;
      }
      if (st.aiming) {
        touchAim.commit?.(upPt, { aimed: true });
      } else {
        touchAim.commit?.(st.start, { aimed: false });
      }
      return;
    }
    if (touches.size === 1 && touchState?.moved) {
      handleTouchMove(e);
    }
    releaseCapture(e.pointerId);
    touches.delete(e.pointerId);
    if (touches.size === 1 && touchState) {
      const rem = touches.values().next().value;
      touchState.panLast = [rem.x, rem.y];
      touchState.multi = true;
      touchState.moved = true;
      lastUp = null;
      lastDbl = null;
      r.dragging = true;
      return;
    }
    const st = touchState;
    touchState = null;
    clearAimTimer(st);
    if (st && !st.moved && !st.multi) {
      r.dragging = false;
      if (r.interacting) r.frame();
      const a = st.start;
      const [x, y] = r.toWorld(...a);
      const box = [Math.floor(x), Math.floor(y), Math.ceil(x), Math.ceil(y)];
      const mods = {
        button: 0,
        pointerType: 'touch',
        shiftKey: !!e.shiftKey,
        ctrlKey: !!e.ctrlKey,
        altKey: !!e.altKey,
        metaKey: !!e.metaKey
      };
      if (dblclick) {
        const now = performance.now();
        if (lastDbl?.touch && now - lastDbl.time <= TRIPLE_GUARD_MS && Math.hypot(a[0] - lastDbl.a[0], a[1] - lastDbl.a[1]) <= DOUBLE_TAP_PX) {
          lastDbl = null;
          lastUp = null;
          return;
        }
        lastDbl = null;
        if (lastUp?.touch && now - lastUp.time <= DOUBLE_CLICK_MS && Math.hypot(a[0] - lastUp.a[0], a[1] - lastUp.a[1]) <= DOUBLE_TAP_PX) {
          lastUp = null;
          if (dblclick(box, a) !== false) {
            lastDbl = { time: now, a, touch: true };
            return;
          }
        } else {
          lastUp = { time: now, a, touch: true };
        }
      } else {
        lastUp = null;
        lastDbl = null;
      }
      pick?.(box, null, a, mods);
      return;
    }
    lastUp = null;
    lastDbl = null;
    finishTouchInteraction(st);
  }

  canvas.oncontextmenu = (e) => e.preventDefault();
  canvas.onpointerdown = (e) => {
    if (e.pointerType === 'touch') {
      handleTouchDown(e);
      return;
    }
    if (touches.size > 0 || drag || e.button > 2) return;
    e.preventDefault();
    clearTimeout(standaloneTimer);
    canvas.focus();
    canvas.setPointerCapture?.(e.pointerId);
    const a = pointOf(e);
    drag = {
      button: e.button,
      id: e.pointerId,
      a,
      last: a,
      moved: e.button === 1,
      shiftKey: !!e.shiftKey
    };
  };
  function motion(e) {
    if (e.pointerType === 'touch' || touches.has(e.pointerId)) {
      handleTouchMove(e);
      return;
    }
    if (touches.size > 0) return;
    const b = pointOf(e);
    cursor(r.toWorld(...b), b);
    if (!drag || drag.id !== e.pointerId) return;
    const { a, last, button } = drag;
    drag.moved ||= Math.hypot(b[0] - a[0], b[1] - a[1]) >= MOUSE_SLOP;
    if (!drag.moved) return;
    lastUp = null;
    if (button === 2) r.setRubber([...a, ...b]);
    else {
      r.dragging = true;
      changing();
      r.panBy(b[0] - last[0], b[1] - last[1]);
    }
    drag.last = b;
  }
  canvas.onpointermove = motion;
  canvas.onpointerup = (e) => {
    if (e.pointerType === 'touch' || touches.has(e.pointerId)) {
      handleTouchUp(e);
      return;
    }
    if (!drag || drag.id !== e.pointerId) return;
    motion(e);
    const { button, a, last, moved, shiftKey } = drag;
    drag = null;
    r.dragging = false;
    if (button !== 2 && r.interacting) r.frame();
    if (!moved) {
      const [x, y] = r.toWorld(...a);
      const box = [Math.floor(x), Math.floor(y), Math.ceil(x), Math.ceil(y)];
      const mods = {
        button,
        shiftKey: !!(e.shiftKey || shiftKey),
        ctrlKey: !!e.ctrlKey,
        altKey: !!e.altKey,
        metaKey: !!e.metaKey
      };
      if (button === 0 && dblclick) {
        const now = performance.now();
        if (lastDbl && !lastDbl.touch && now - lastDbl.time <= TRIPLE_GUARD_MS && Math.hypot(a[0] - lastDbl.a[0], a[1] - lastDbl.a[1]) <= MOUSE_SLOP) {
          lastDbl = null;
          lastUp = null;
          return;
        }
        lastDbl = null;
        if (lastUp && !lastUp.touch && now - lastUp.time <= DOUBLE_CLICK_MS && Math.hypot(a[0] - lastUp.a[0], a[1] - lastUp.a[1]) <= MOUSE_SLOP) {
          lastUp = null;
          if (dblclick(box, a) !== false) {
            lastDbl = { time: now, a, touch: false };
            return;
          }
        } else {
          lastUp = { time: now, a, touch: false };
        }
      } else {
        lastUp = null;
        lastDbl = null;
      }
      pick(box, button === 2 ? [e.clientX, e.clientY] : null, a, mods);
      return;
    }
    lastUp = null;
    if (button === 2) {
      if (Math.hypot(last[0] - a[0], last[1] - a[1]) >= MOUSE_SLOP) {
        const next = zoomView(r.toWorld(...a), r.toWorld(...last), canvas.clientWidth, canvas.clientHeight);
        if (r.clampScale) next.s = r.clampScale(next.s);
        r.view = next;
        r.frame();
      }
      r.setRubber(null);
    }
    schedule();
  };
  function cancelDrag() {
    if (!drag) return;
    lastUp = null;
    const movedView = drag.button !== 2;
    drag = null;
    r.dragging = false;
    r.setRubber(null);
    if (movedView) { r.frame(); schedule(); }
  }
  function cancel() {
    lastUp = null;
    lastDbl = null;
    cancelDrag();
    cancelTouches();
  }
  canvas.onpointercancel = (e) => {
    if (e?.pointerType === 'touch' || touches.has(e?.pointerId)) {
      cancelTouches();
      return;
    }
    cancel();
  };
  canvas.onlostpointercapture = (e) => {
    if (e && e.pointerId !== undefined) {
      if (touches.has(e.pointerId)) {
        touches.delete(e.pointerId);
        if (touches.size === 1 && touchState) {
          const rem = touches.values().next().value;
          touchState.panLast = [rem.x, rem.y];
          touchState.multi = true;
          touchState.moved = true;
          lastUp = null;
          lastDbl = null;
          return;
        }
        const st = touchState;
        touchState = null;
        clearAimTimer(st);
        if (st?.aimMode) touchAim?.cancel?.();
        lastUp = null;
        lastDbl = null;
        finishTouchInteraction(st);
        return;
      }
      if (drag && drag.id === e.pointerId) cancelDrag();
      return;
    }
    cancelDrag();
    cancelTouches();
  };
  canvas.onpointerleave = (e) => {
    if (e?.pointerType === 'touch') return;
    leave?.();
  };
  canvas.onblur = () => {
    cancel();
    leave?.();
  };
  canvas.onwheel = (e) => {
    e.preventDefault();
    lastUp = null;
    close?.();
    cancel();
    const [sx, sy] = pointOf(e);
    r.zoomAt(Math.exp(-e.deltaY * 0.001), sx, sy, true);
    if (scheduleWheel) scheduleWheel();
    else {
      // Standalone renderer users have no workbench view scheduler.
      clearTimeout(standaloneTimer);
      standaloneTimer = setTimeout(() => r.frame(), 90);
      schedule();
    }
  };
  return cancel;
}
