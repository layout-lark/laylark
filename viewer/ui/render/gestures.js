// CSS pixels throughout. A drag cannot turn back into a click on release.
export function zoomView([x, y], [X, Y], width, height) {
  return {
    cx: (x + X) / 2,
    cy: (y + Y) / 2,
    s: Math.max(1e-7, Math.min(1e4, 0.96 * Math.min(width / Math.abs(x - X), height / Math.abs(y - Y))))
  };
}
export function gestures(canvas, r, { pick, dblclick, cursor, leave, changing, schedule, scheduleWheel, close }) {
  let drag, standaloneTimer;
  let lastUp = null;
  let lastDbl = null;
  canvas.oncontextmenu = (e) => e.preventDefault();
  canvas.onpointerdown = (e) => {
    if (drag || e.button > 2) return;
    e.preventDefault();
    clearTimeout(standaloneTimer);
    canvas.focus();
    canvas.setPointerCapture(e.pointerId);
    const a = [e.offsetX, e.offsetY];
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
    const b = [e.offsetX, e.offsetY];
    cursor(r.toWorld(...b), b);
    if (!drag || drag.id !== e.pointerId) return;
    const { a, last, button } = drag;
    drag.moved ||= Math.hypot(b[0] - a[0], b[1] - a[1]) >= 4;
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
        if (lastDbl && now - lastDbl.time <= 120 && Math.hypot(a[0] - lastDbl.a[0], a[1] - lastDbl.a[1]) <= 4) {
          lastDbl = null;
          lastUp = null;
          return;
        }
        lastDbl = null;
        if (lastUp && now - lastUp.time <= 350 && Math.hypot(a[0] - lastUp.a[0], a[1] - lastUp.a[1]) <= 4) {
          lastUp = null;
          if (dblclick(box, a) !== false) {
            lastDbl = { time: now, a };
            return;
          }
        } else {
          lastUp = { time: now, a };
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
      if (Math.hypot(last[0] - a[0], last[1] - a[1]) >= 4) {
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
    cancelDrag();
  }
  canvas.onpointercancel = cancel;
  canvas.onlostpointercapture = cancelDrag;
  canvas.onpointerleave = () => {
    leave?.();
  };
  canvas.onblur = () => {
    lastUp = null;
    leave?.();
  };
  canvas.onwheel = (e) => {
    e.preventDefault();
    lastUp = null;
    close();
    cancel();
    r.zoomAt(Math.exp(-e.deltaY * 0.001), e.offsetX, e.offsetY, true);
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
