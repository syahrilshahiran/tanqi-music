// Swiping a phone's drawer down puts it away (its look is in assets/css/zz-phone-drawers.css). It closes the way a tap
// would, by clicking what is behind it or its X, so the page's own code stays in charge of what is open.
(function () {
  const phone = window.matchMedia("(max-width: 959.98px)");
  const DRAWER =
    ".modal-scrim:not(.onboarding) > :not(.modal-scrim), .player-bar__queue > .queue-panel, .lyrics-panel, .player-bar__eq-panel, .library__tools--open, .add-to-playlist__menu";
  // These have a use of their own for the same movement.
  const OWN = "input, textarea, select, [data-grip], .dropdown__menu";
  let swipe = null;

  const close = (el) => {
    const scrim = el.parentElement.closest(".modal-scrim");
    // The lyrics reader ignores taps behind it, so it goes by its X.
    const x = el.matches(".lyrics-modal__panel") && el.querySelector('.lyrics-modal__header [aria-label="Close"]');
    const behind = x || (scrim && scrim.contains(el) && el.parentElement === scrim ? scrim
      : el.parentElement.querySelector(":scope > .drawer-scrim, :scope > .library__drawer-scrim"));
    if (behind) behind.click();
  };
  const scrolled = (from, drawer) => {
    for (let e = from; e; e = e.parentElement) {
      if (e.scrollTop > 0) return true;
      if (e === drawer) return false;
    }
    return false;
  };
  // Slide to `to`, then run `after`. A timer rather than `transitionend`, which never comes if nothing moved.
  const slide = (el, to, after) => {
    el.style.transition = "transform .18s ease-out";
    el.style.transform = to;
    setTimeout(() => {
      if (after) after();
      // One beat later, so a drawer that is closing doesn't flash back up first.
      setTimeout(() => { el.style.transition = ""; el.style.transform = ""; }, after ? 80 : 0);
    }, 180);
  };

  document.addEventListener("touchstart", (e) => {
    if (swipe && swipe.moving) slide(swipe.el, "translateY(0)");
    swipe = null;
    if (!phone.matches || e.touches.length !== 1 || e.target.closest(OWN)) return;
    const el = e.target.closest(DRAWER);
    if (!el || scrolled(e.target, el)) return;
    const t = e.touches[0];
    swipe = { el, x: t.clientX, y: t.clientY, dy: 0, at: e.timeStamp, moving: false };
  }, { passive: true, capture: true });

  document.addEventListener("touchmove", (e) => {
    if (!swipe) return;
    const t = e.touches[0];
    const dx = t.clientX - swipe.x;
    const dy = t.clientY - swipe.y;
    if (!swipe.moving) {
      if (Math.abs(dx) < 8 && Math.abs(dy) < 8) return;
      // Up or sideways is a scroll, for good.
      if (dy <= Math.abs(dx)) { swipe = null; return; }
      swipe.moving = true;
      swipe.el.style.transition = "none";
    }
    e.preventDefault();
    swipe.dy = Math.max(0, dy);
    swipe.el.style.transform = `translateY(${swipe.dy}px)`;
  }, { passive: false, capture: true });

  document.addEventListener("touchend", (e) => {
    const s = swipe;
    swipe = null;
    if (!s || !s.moving) return;
    const speed = s.dy / Math.max(1, e.timeStamp - s.at); // px per ms
    const enough = s.dy > Math.min(160, s.el.offsetHeight / 3) || (s.dy > 40 && speed > 0.5);
    if (enough) slide(s.el, "translateY(100%)", () => close(s.el));
    else slide(s.el, "translateY(0)");
  }, true);
  document.addEventListener("touchcancel", () => {
    if (swipe && swipe.moving) slide(swipe.el, "translateY(0)");
    swipe = null;
  }, true);
})();
