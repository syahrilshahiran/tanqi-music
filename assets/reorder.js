// Reordering a list by hand: drag a row (by its grip on a touch screen, where dragging the row itself
// scrolls), or press the up / down arrow keys on a grip. Used by the queue and by playlist pages, through
// `use_reorder` in src/ui/reorder.rs. The markup: `data-reorder="name"` on the list, whose children are the
// rows; `data-grip` on each row's grip; `data-no-drag` on the buttons a drag must not start from.
// Rows are only shifted with transforms while dragging, since the page's elements belong to Rust; dropping
// one reports the move and Rust redraws the list in its new order.
(function () {
  const START_PX = 5; // a press that moves less than this is still a click
  const EDGE_PX = 36; // this close to the top or bottom of what is visible, it scrolls
  const rowsOf = (list) => [...list.children];

  const handlers = {}; // list name -> what to call with (from, to)
  window.tqReorder = {
    on(name, fn) { handlers[name] = fn; },
    off(name, fn) { if (handlers[name] === fn) delete handlers[name]; },
  };

  // What scrolls the list: itself (the queue) or the page (a playlist).
  const scrollerOf = (list) =>
    /auto|scroll/.test(getComputedStyle(list).overflowY) ? list : document.scrollingElement;
  // The part of the screen the rows can be seen in.
  function viewOf(d) {
    if (d.scroller === d.list) return d.list.getBoundingClientRect();
    const edge = (sel, side, none) => {
      const el = document.querySelector(sel);
      const b = el && el.getBoundingClientRect();
      return b && b.height ? b[side] : none;
    };
    return {
      top: Math.max(0, edge(".navbar", "bottom", 0)),
      bottom: Math.min(edge(".tabbar", "top", innerHeight), edge(".player-bar", "top", innerHeight)),
    };
  }

  let drag = null;
  let settling = false; // a move was sent and the list has not been redrawn yet
  let swallowClick = false;

  // Sends the move and calls `done` once the list shows it (or it is clear that nothing will change).
  function send(list, from, to, done) {
    settling = true;
    let timer = 0;
    const finish = () => {
      clearTimeout(timer);
      seen.disconnect();
      settling = false;
      done();
    };
    const seen = new MutationObserver(finish);
    seen.observe(list, { childList: true });
    timer = setTimeout(finish, 1000);
    const report = handlers[list.dataset.reorder];
    if (report) report(from, to);
    else finish();
  }

  function lift(d) {
    const top = d.list.getBoundingClientRect().top;
    d.rows = rowsOf(d.list);
    d.from = d.to = d.rows.indexOf(d.row);
    d.boxes = d.rows.map((r) => {
      const b = r.getBoundingClientRect();
      return { top: b.top - top, height: b.height, shift: 0 };
    });
    d.lifted = true;
    d.list.dataset.dragging = "";
    d.row.dataset.lifted = "";
    document.documentElement.dataset.reordering = "";
    d.raf = requestAnimationFrame(scrollAtEdge);
  }

  function place() {
    const d = drag;
    const me = d.boxes[d.from];
    const end = d.boxes[d.boxes.length - 1];
    let dy = d.y - d.startY + d.scroller.scrollTop - d.startScroll;
    dy = Math.max(d.boxes[0].top - me.top, Math.min(end.top + end.height - me.top - me.height, dy));
    d.row.style.transform = `translateY(${dy}px)`;
    d.to = d.from;
    d.boxes.forEach((b, i) => {
      if (i === d.from) return;
      const middle = b.top + b.height / 2;
      let shift = 0;
      if (i > d.from && me.top + dy + me.height > middle) { shift = -me.height; d.to++; }
      if (i < d.from && me.top + dy < middle) { shift = me.height; d.to--; }
      if (shift === b.shift) return;
      b.shift = shift;
      d.rows[i].style.transform = shift ? `translateY(${shift}px)` : "";
    });
  }

  function scrollAtEdge() {
    const d = drag;
    if (!d || !d.lifted) return;
    const b = viewOf(d);
    const over = d.y < b.top + EDGE_PX ? d.y - b.top - EDGE_PX : d.y > b.bottom - EDGE_PX ? d.y - b.bottom + EDGE_PX : 0;
    if (over) {
      const before = d.scroller.scrollTop;
      d.scroller.scrollTop += Math.max(-14, Math.min(14, over / 3));
      if (d.scroller.scrollTop !== before) place();
    }
    d.raf = requestAnimationFrame(scrollAtEdge);
  }

  function end(drop) {
    const d = drag;
    drag = null;
    if (!d || !d.lifted) return;
    cancelAnimationFrame(d.raf);
    delete document.documentElement.dataset.reordering;
    swallowClick = true; // letting go over the row is not a press on it
    setTimeout(() => { swallowClick = false; }, 100);
    const clear = () => {
      delete d.list.dataset.dragging;
      delete d.row.dataset.lifted;
      d.rows.forEach((r) => { r.style.transform = ""; });
    };
    // The list may have changed under the drag; then the positions mean nothing any more.
    const now = rowsOf(d.list);
    const same = now.length === d.rows.length && now.every((r, i) => r === d.rows[i]);
    if (drop && same && d.to !== d.from) send(d.list, d.from, d.to, clear);
    else clear();
  }

  document.addEventListener("pointerdown", (e) => {
    if (drag || settling || e.button !== 0 || !e.isPrimary || !e.target.closest) return;
    const row = e.target.closest("[data-reorder] > *");
    if (!row || e.target.closest("[data-no-drag]")) return;
    if (e.pointerType === "touch" && !e.target.closest("[data-grip]")) return;
    const list = row.parentElement;
    if (list.children.length < 2) return;
    const scroller = scrollerOf(list);
    drag = { id: e.pointerId, row, list, startY: e.clientY, y: e.clientY, scroller, startScroll: scroller.scrollTop, lifted: false };
  }, true);

  document.addEventListener("pointermove", (e) => {
    if (!drag || e.pointerId !== drag.id) return;
    // Released where we could not see it (outside the window).
    if (e.pointerType === "mouse" && !(e.buttons & 1)) return end(false);
    drag.y = e.clientY;
    if (!drag.lifted) {
      if (Math.abs(drag.y - drag.startY) < START_PX) return;
      if (!drag.row.isConnected) { drag = null; return; }
      lift(drag);
    }
    place();
  }, true);

  document.addEventListener("pointerup", (e) => { if (drag && e.pointerId === drag.id) end(true); }, true);
  document.addEventListener("pointercancel", (e) => { if (drag && e.pointerId === drag.id) end(false); }, true);
  window.addEventListener("blur", () => end(false));
  document.addEventListener("click", (e) => {
    if (!swallowClick) return;
    swallowClick = false;
    e.preventDefault();
    e.stopPropagation();
  }, true);

  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && drag && drag.lifted) {
      e.preventDefault();
      e.stopImmediatePropagation(); // nor close the panel the list is in
      return end(false);
    }
    const step = e.key === "ArrowUp" ? -1 : e.key === "ArrowDown" ? 1 : 0;
    const grip = step && e.target.closest && e.target.closest("[data-grip]");
    if (!grip) return;
    e.preventDefault(); // no scrolling
    if (drag || settling) return;
    const list = grip.closest("[data-reorder]");
    const from = rowsOf(list).indexOf(grip.closest("[data-reorder] > *"));
    const to = from + step;
    if (to < 0 || to >= rowsOf(list).length) return;
    // The moved row is drawn afresh, so the focus has to follow it.
    send(list, from, to, () => {
      const row = rowsOf(list)[to];
      const next = row && row.querySelector("[data-grip]");
      if (next) next.focus();
    });
  }, true);
})();
