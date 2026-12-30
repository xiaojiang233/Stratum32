// DOM button mask, MK_* flag, WM_*BUTTONDOWN, high word of wParam.
const buttons = [
  [1, 1, 0x201, 0],
  [2, 2, 0x204, 0],
  [4, 16, 0x207, 0],
  [8, 32, 0x20b, 1],
  [16, 64, 0x20b, 2],
] as const;

const pack = (lo: number, hi: number) => ((lo & 65535) | (hi << 16)) >>> 0;

export function connectPointer(
  canvas: HTMLCanvasElement,
  active: () => boolean,
  send: (id: number, wp: number, lp: number) => void,
  motion: (dx: number, dy: number) => void,
) {
  const lock = document.querySelector<HTMLButtonElement>('#mouse-lock')!;
  const cursor = document.querySelector<HTMLElement>('#locked-cursor')!;
  const locked = () => document.pointerLockElement === canvas;
  let x = 0, y = 0, held = 0;
  let positioned = false;
  let captured: number | undefined;
  let lastPress: { bit: number; x: number; y: number; time: number } | undefined;

  function geometry() {
    const r = canvas.getBoundingClientRect();
    const scale = Math.min(r.width / canvas.width, r.height / canvas.height);
    return {
      scale,
      left: r.left + (r.width - scale * canvas.width) / 2,
      top: r.top + (r.height - scale * canvas.height) / 2,
    };
  }

  function draw() {
    if (!locked()) return;
    x = Math.min(canvas.width - 1, Math.max(0, x));
    y = Math.min(canvas.height - 1, Math.max(0, y));
    const { scale, left, top } = geometry();
    const stage = canvas.parentElement!.getBoundingClientRect();
    cursor.style.left = left - stage.left + x * scale - 2 + 'px';
    cursor.style.top = top - stage.top + y * scale - 2 + 'px';
  }

  function flags(e?: MouseEvent) {
    let state = (e?.shiftKey ? 4 : 0) | (e?.ctrlKey ? 8 : 0);
    for (const [bit, mk] of buttons) if (held & bit) state |= mk;
    return state;
  }

  function release() {
    lastPress = undefined;
    if (captured !== undefined && canvas.hasPointerCapture(captured))
      canvas.releasePointerCapture(captured);
    captured = undefined;
    for (const [bit, , down, high] of buttons) {
      if (!(held & bit)) continue;
      held &= ~bit;
      send(down + 1, pack(flags(), high), pack(x, y));
    }
  }

  function unlock() {
    if (locked()) document.exitPointerLock();
  }
  function enable(on: boolean) {
    lock.disabled = !on || !canvas.requestPointerLock;
    if (!on) {
      unlock();
      release();
      positioned = false;
    }
  }
  function lockFailed() {
    lock.title = 'Mouse lock unavailable. Click to retry';
    lock.setAttribute('aria-label', lock.title);
  }
  lock.onclick = async () => {
    if (locked()) return unlock();
    canvas.focus({ preventScroll: true });
    try {
      await canvas.requestPointerLock();
    } catch {
      lockFailed();
    }
  };
  document.addEventListener('pointerlockerror', lockFailed);
  document.addEventListener('pointerlockchange', () => {
    release();
    const on = locked();
    lock.setAttribute('aria-pressed', String(on));
    lock.setAttribute('aria-label', on ? 'Release mouse (Esc)' : 'Lock mouse');
    lock.title = on ? 'Press Esc to release mouse' : 'Lock mouse (Esc to release)';
    cursor.hidden = !on;
    if (!on) return;
    if (!active()) return unlock();
    canvas.focus({ preventScroll: true });
    if (!positioned) {
      x = canvas.width / 2;
      y = canvas.height / 2;
      positioned = true;
    }
    draw();
    send(0x200, 0, pack(x, y));
  });
  new ResizeObserver(draw).observe(canvas);
  canvas.addEventListener('blur', () => { release(); unlock(); });
  window.addEventListener('blur', () => { release(); unlock(); });

  function locate(e: MouseEvent, move: boolean) {
    const { scale, left, top } = geometry();
    if (!scale) return false;
    if (locked()) {
      if (move) {
        x += e.movementX / scale;
        y += e.movementY / scale;
        draw();
      }
    } else {
      const px = (e.clientX - left) / scale;
      const py = (e.clientY - top) / scale;
      if (captured === undefined && (px < 0 || py < 0 || px >= canvas.width || py >= canvas.height))
        return false;
      x = Math.floor(px);
      y = Math.floor(py);
    }
    positioned = true;
    return true;
  }

  function pointer(e: MouseEvent) {
    const p = e instanceof PointerEvent && e.type.startsWith('pointer') ? e : undefined;
    if (!active() || (p ? locked() || !p.isPrimary : !locked())) return;
    if (captured !== undefined && p?.pointerId !== captured) return;
    const move = e.type.endsWith('move');
    // Chromium may send a large recentering motion just before the
    // pointerlockchange event. Do not apply that warp to the guest.
    if (locked() && (cursor.hidden || (move && !e.movementX && !e.movementY))) return;
    if (!locate(e, move)) return;
    if (!move && e.type.endsWith('down')) {
      canvas.focus({ preventScroll: true });
      if (p) {
        canvas.setPointerCapture(p.pointerId);
        captured = p.pointerId;
      }
    }
    const lp = pack(x, y);
    // Pointer Events report extra button transitions during a chord as moves.
    const changed = held ^ e.buttons;
    if (p?.pointerType === 'touch' && p.type === 'pointerdown') send(0x200, flags(e), lp);
    for (const [bit, , down, high] of buttons) {
      if (!(changed & bit)) continue;
      held ^= bit;
      let id = down + 1;
      if (held & bit) {
        const double = lastPress?.bit === bit && e.timeStamp - lastPress.time <= 500 &&
          Math.abs(lastPress.x - x) <= 2 && Math.abs(lastPress.y - y) <= 2;
        // The guest class decides whether to promote the second press.
        id = down + (double ? 2 : 0);
        lastPress = double ? undefined : { bit, x, y, time: e.timeStamp };
      }
      send(id, pack(flags(e), high), lp);
    }
    if (move) {
      if (e.movementX || e.movementY) motion(e.movementX, e.movementY);
      send(0x200, flags(e), lp);
    }
    if (!held) captured = undefined;
  }
  for (const type of ['pointerdown', 'pointerup', 'pointermove', 'mousedown', 'mouseup', 'mousemove'] as const)
    canvas.addEventListener(type, pointer);
  for (const type of ['pointercancel', 'lostpointercapture'] as const)
    canvas.addEventListener(type, e => { if (e.pointerId === captured) release(); });
  canvas.addEventListener('pointerleave', e => {
    if (active() && cursor.hidden && !locked() && e.isPrimary && captured === undefined) send(0x200, 0, 0xffffffff);
  });
  for (const type of ['contextmenu', 'auxclick', 'dragstart'] as const)
    canvas.addEventListener(type, e => { if (active()) e.preventDefault(); });

  let wheelX = 0, wheelY = 0;
  canvas.addEventListener('wheel', e => {
    if (!active() || !locate(e, false)) return;
    e.preventDefault();
    // Three lines or ~100 CSS pixels per detent. Preserve fractional trackpad input.
    const unit = e.deltaMode === 1 ? 40 : e.deltaMode === 2 ? 120 : 1.2;
    wheelX += e.deltaX * unit;
    wheelY -= e.deltaY * unit;
    const dx = Math.trunc(wheelX), dy = Math.trunc(wheelY);
    wheelX -= dx;
    wheelY -= dy;
    if (dy) send(0x20a, pack(flags(e), dy), pack(x, y));
    if (dx) send(0x20e, pack(flags(e), dx), pack(x, y));
  }, { passive: false });
  function warp(point: number) {
    if (!locked()) return;
    x = point & 65535;
    y = point >>> 16;
    draw();
  }
  return { enable, unlock, locked, warp };
}
