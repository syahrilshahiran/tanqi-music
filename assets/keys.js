// Moving around with the keyboard. Three things, all found by markup, so no page has code of its own for them:
//
// - Lists of songs: `data-rows` on the list, `data-row` on each row and `data-row-main` on the part that plays it.
//   A list is one Tab stop. Up / Down go from row to row, Left / Right along the row's buttons, Enter presses.
// - Tabs: `data-tabs` around the buttons. One Tab stop as well; Left / Right switch.
// - Windows (`.modal-scrim`): focus moves in when one opens, Tab stays inside, and closing gives it back.
//
// The arrows only do this for someone moving with the keyboard (`data-keys` on <html>, see boot.js). After a mouse
// click they seek and scroll as ever. Loaded before engine.js, whose Left / Right would otherwise seek too.
(function () {
  const root = document.documentElement;
  const usingKeys = () => "keys" in root.dataset;
  const all = (sel, el = document) => [...el.querySelectorAll(sel)];
  const usable = (el) => !el.disabled && el.getClientRects().length > 0 && getComputedStyle(el).visibility === "visible";
  const nothingFocused = () => !document.activeElement || document.activeElement === document.body;
  // `tabindex` is never set from Rust on these elements, so a redraw leaves it as it is here.
  const setTab = (el, n) => { if (el.getAttribute("tabindex") !== String(n)) el.setAttribute("tabindex", n); };

  // --- Lists of songs ---
  const POPUP = ".add-to-playlist__menu"; // opens inside a row, but is not part of it
  const rowsOf = (list) => all("[data-row]", list);
  const itemsOf = (row) => all("[data-row-main], button", row).filter((el) => !el.closest(POPUP));
  const mainOf = (row) => row.querySelector("[data-row-main]");
  const itemAt = (el) => {
    const item = el && el.closest && !el.closest(POPUP) && el.closest("[data-row-main], button");
    return item && item.closest("[data-rows] [data-row]") ? item : null;
  };
  const lastRow = new WeakMap(); // list -> the row Tab comes back to
  let here = null; // the focused item and its place, to find it again when the list is redrawn

  function focusItem(item) {
    if (!item.hasAttribute("tabindex")) setTab(item, -1);
    item.focus({ preventScroll: true });
    // The row, not the item: its scroll margin keeps it clear of the bars at the top and bottom.
    item.closest("[data-row]").scrollIntoView({ block: "nearest" });
  }
  // The same place in another row, or its main part where that button is missing or switched off.
  function focusRow(row, column) {
    const item = itemsOf(row)[column];
    focusItem(item && usable(item) ? item : mainOf(row));
  }

  document.addEventListener("focusin", (e) => {
    const item = itemAt(e.target);
    if (item) {
      const row = item.closest("[data-row]");
      const list = row.closest("[data-rows]");
      lastRow.set(list, row);
      here = { list, row, item, index: rowsOf(list).indexOf(row), column: itemsOf(row).indexOf(item) };
    } else if (!(here && here.row.contains(e.target))) {
      here = null; // a menu opened from the row still counts as being there
    }
  });

  document.addEventListener("pointerdown", (e) => {
    const row = e.target.closest && e.target.closest("[data-rows] [data-row]");
    if (!row) return;
    lastRow.set(row.closest("[data-rows]"), row);
    // A click on a song plays it without taking the focus, which would keep the row's buttons showing.
    const main = e.target.closest("[data-row-main]");
    if (main && main.tagName !== "BUTTON") main.removeAttribute("tabindex");
  }, true);

  // Just before Tab moves: leave one stop in every list, or none in the list being left.
  function setStops() {
    const inside = itemAt(document.activeElement);
    for (const list of all("[data-rows]")) {
      const rows = rowsOf(list);
      rows.forEach((row) => itemsOf(row).forEach((el) => setTab(el, -1)));
      if (!rows.length || (inside && list.contains(inside))) continue;
      const last = lastRow.get(list);
      setTab(mainOf(last && list.contains(last) ? last : rows[0]), 0);
    }
    for (const tab of all("[data-tabs] button")) setTab(tab, tab.getAttribute("aria-selected") === "true" ? 0 : -1);
  }

  // --- Windows ---
  let windows = []; // open ones, oldest first, each with what had the focus before
  const panelOf = (scrim) => scrim.firstElementChild || scrim;
  // The panel itself takes the focus: no button is one Enter away from being pressed by accident,
  // and no text field brings up a phone's keyboard.
  function enter(scrim) {
    const panel = panelOf(scrim);
    if (!panel.hasAttribute("role")) panel.setAttribute("role", "dialog");
    setTab(panel, -1);
    panel.focus({ preventScroll: true });
  }

  function keepInside(e) {
    const top = windows[windows.length - 1];
    const now = document.activeElement;
    // A panel opened from the player bar over the window is the user's to move in.
    if (!top || (!top.scrim.contains(now) && window.tqDismiss.holds(now))) return;
    const stops = all("button, a[href], input, select, textarea, summary, [tabindex]", top.scrim)
      .filter((el) => el.tabIndex >= 0 && usable(el));
    const side = e.shiftKey ? Node.DOCUMENT_POSITION_PRECEDING : Node.DOCUMENT_POSITION_FOLLOWING;
    if (top.scrim.contains(now) && stops.some((el) => now.compareDocumentPosition(el) & side)) return;
    e.preventDefault();
    const next = stops[e.shiftKey ? stops.length - 1 : 0];
    if (next) next.focus();
    else enter(top.scrim);
  }

  // Elements came or went: a window opened or closed, or a list was redrawn without the focused button.
  function pageChanged() {
    const scrims = all(".modal-scrim");
    const opened = scrims.filter((s) => !windows.some((o) => o.scrim === s));
    const closed = windows.filter((o) => !o.scrim.isConnected).reverse();
    const lost = nothingFocused();
    const back = (closed.find((o) => o.opener && o.opener.isConnected && usable(o.opener)) || {}).opener;
    windows = windows.filter((o) => o.scrim.isConnected);
    // One window can replace another (a song's actions, then Track info): the first one's opener is kept.
    opened.forEach((scrim) => windows.push({ scrim, opener: lost ? back : document.activeElement }));
    const top = windows[windows.length - 1];
    if (opened.length) {
      if (!top.scrim.contains(document.activeElement)) enter(top.scrim);
      return;
    }
    if (lost && back && (!top || top.scrim.contains(back))) return back.focus({ preventScroll: true });
    if (lost && top) return enter(top.scrim);
    if (!here) return;
    if (!here.list.isConnected) {
      here = null;
      return;
    }
    const rows = rowsOf(here.list);
    if (here.row.isConnected) here.index = rows.indexOf(here.row);
    if (!lost || !usingKeys() || !rows.length) return;
    if (here.item.isConnected && usable(here.item)) focusItem(here.item);
    else focusRow(rows[Math.min(here.index, rows.length - 1)], here.column);
  }
  new MutationObserver(pageChanged).observe(root, { childList: true, subtree: true });

  // --- The keys ---
  // True when the key was used here.
  function moveInTabs(e, el) {
    const group = el.closest("[data-tabs]");
    const step = { ArrowLeft: -1, ArrowRight: 1 }[e.key];
    if (!group || !step) return false;
    const tabs = all("button", group);
    const next = tabs[(tabs.indexOf(el.closest("button")) + step + tabs.length) % tabs.length];
    next.focus();
    next.click();
    return true;
  }

  function moveInRows(e, el) {
    const item = itemAt(el);
    if (!item) return false;
    const row = item.closest("[data-row]");
    if (e.key === "Enter") {
      if (item.tagName === "BUTTON") return false; // presses itself
      if (!e.repeat) item.click();
      return true;
    }
    const along = { ArrowLeft: -1, ArrowRight: 1 }[e.key];
    if (along) {
      const items = itemsOf(row).filter(usable);
      const next = items[items.indexOf(item) + along];
      if (next) focusItem(next);
      return true; // at either end too: seeking there would be a surprise
    }
    const down = { ArrowUp: -1, ArrowDown: 1 }[e.key];
    if (!down || item.closest("[data-grip]")) return false; // on a grip they move the song (reorder.js)
    const rows = rowsOf(row.closest("[data-rows]"));
    const next = rows[rows.indexOf(row) + down];
    if (next) focusRow(next, itemsOf(row).indexOf(item));
    return true;
  }

  // Down in the Library's filter goes to the first song found, so "/" and Down is the short way there.
  function leaveFilter(e, el) {
    if (e.key !== "ArrowDown" || !el.matches(".library__find .library__search")) return false;
    const row = document.querySelector("[data-rows] [data-row]");
    if (!row) return false;
    root.dataset.keys = "";
    focusItem(mainOf(row));
    return true;
  }

  document.addEventListener("keydown", (e) => {
    if (e.ctrlKey || e.altKey || e.metaKey || e.isComposing || !e.target.closest) return;
    if (e.key === "Tab") {
      setStops();
      keepInside(e);
      return;
    }
    if (e.shiftKey) return;
    if (!leaveFilter(e, e.target) && !(usingKeys() && (moveInTabs(e, e.target) || moveInRows(e, e.target)))) return;
    e.preventDefault();
    e.stopImmediatePropagation();
  }, true);
})();
