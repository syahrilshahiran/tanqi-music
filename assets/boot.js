// The app is dark-only: the `dark` class on <html> is always set, before first
// paint, so the `:root.dark` rules apply.
(function () {
  document.documentElement.classList.add("dark");
  // `silver` is the light skin, layered on top of `dark` (which carries the
  // device layout and type); the choice is remembered across launches.
  const root = document.documentElement;
  const KEY = "tanqi-theme";
  try {
    root.classList.toggle("silver", localStorage.getItem(KEY) === "silver");
  } catch (_) {}
  window.tqTheme = () => (root.classList.contains("silver") ? "silver" : "dark");
  window.tqSetTheme = (name) => {
    root.classList.toggle("silver", name === "silver");
    try {
      localStorage.setItem(KEY, name);
    } catch (_) {}
  };
  // Called by Shell (src/ui/mod.rs) with whether a track is loaded. While the
  // player bar is up, `.player-open` makes modal scrims stop short of it (see
  // assets/css/00-base.css).
  // Library drill-down (artist / album pages): opening one starts at its top,
  // and going back returns to where the list was. The scroll position is
  // taken on press, just before the click changes the page.
  let pressedY = 0;
  // The same for the Library page as a whole, for coming back to it from another page.
  let leftY = 0;
  const press = () => {
    pressedY = window.scrollY;
    if (document.querySelector(".library__header, .library__back")) leftY = pressedY;
  };
  document.addEventListener("pointerdown", press, true);
  document.addEventListener("keydown", press, true);
  // The focus ring on buttons (see zz-minimal.css) is for people moving with the keyboard, and so are the arrows in keys.js. `:focus-visible` alone
  // would also ring a button that was clicked, as soon as another key (Space to pause) is pressed.
  document.addEventListener("keydown", (e) => { if (e.key === "Tab") root.dataset.keys = ""; }, true);
  document.addEventListener("pointerdown", () => { delete root.dataset.keys; }, true);
  // "/" or Ctrl+F (Cmd+F) goes to the Library's filter, from whichever page is open. Escape there clears it,
  // and once it is empty leaves it.
  const findField = () => document.querySelector(".library__find .library__search");
  const goToFilter = (tries) => {
    const field = findField();
    if (field) {
      field.focus();
      field.select();
      return;
    }
    // One step at a time, like the phone's Back: out of an album, or over to the Library.
    const back = document.querySelector(".library__back");
    const library = document.querySelector(".navbar__link, .tabbar__tab");
    if (back) back.click();
    else if (library && !/--active/.test(library.className)) library.click();
    if (tries > 0) setTimeout(() => goToFilter(tries - 1), 50);
  };
  document.addEventListener("keydown", (e) => {
    const el = e.target;
    if (e.key === "Escape" && el === findField()) {
      e.preventDefault();
      e.stopImmediatePropagation();
      if (!el.value) return el.blur();
      el.value = "";
      el.dispatchEvent(new Event("input", { bubbles: true }));
      return;
    }
    const ctrl = e.ctrlKey || e.metaKey;
    const find = ctrl ? e.key.toLowerCase() === "f" && !e.shiftKey : e.key === "/";
    if (!find || e.altKey || e.repeat) return;
    if (!ctrl && el.closest && el.closest("input:not([type=range]):not([type=checkbox]), textarea, select, [contenteditable]")) return;
    // Not from under an open window, and not in the mini player, which has no Library.
    if (document.querySelector(".modal-scrim") || !document.querySelector(".navbar")) return;
    e.preventDefault();
    goToFilter(20);
  }, true);
  let savedY = {};
  let depth = 0;
  window.tqLibForget = () => { savedY = {}; depth = 0; leftY = 0; };
  window.tqLibReturn = () => { const y = leftY; if (y) requestAnimationFrame(() => window.scrollTo(0, y)); };
  window.tqLibNav = (next) => {
    if (next > depth) {
      savedY[depth] = pressedY;
      window.scrollTo(0, 0);
    } else if (next < depth) {
      const y = savedY[next] || 0;
      requestAnimationFrame(() => window.scrollTo(0, y));
    }
    depth = next;
  };
  // The phone's Back button (android/MainActivity.kt asks this first; `false` means leave the app).
  // One step per press: an open sheet or panel, then the full-screen player, then a Library page,
  // then back to the Library tab. On the Library's top level it returns false.
  window.tqBack = () => {
    const click = (el) => { if (el) { el.click(); return true; } return false; };
    const scrims = document.querySelectorAll(".modal-scrim");
    const last = scrims[scrims.length - 1];
    // The lyrics reader ignores taps behind it: use its X.
    if (last) return click(last.querySelector(':scope > .lyrics-modal__panel .lyrics-modal__header [aria-label="Close"]') || last);
    if (click(document.querySelector(".library__drawer-scrim, .drawer-scrim"))) return true;
    if (document.querySelector(".player-bar--open")) return click(document.querySelector(".player-bar__expand"));
    if (click(document.querySelector(".library__back"))) return true;
    const tabs = [...document.querySelectorAll(".tabbar__tab")];
    if (tabs.length && !tabs[0].classList.contains("tabbar__tab--active")) return click(tabs[0]);
    return false;
  };
  window.tqPlayerOpen = (open) => document.documentElement.classList.toggle("player-open", !!open);
})();
