// Panels and menus that open over the page (queue, lyrics, EQ, dropdowns, "Add to playlist"): one open at a time,
// closed by Escape or by a press outside. Used through `use_dismiss` (src/ui/components/dismiss.rs).
// Loaded after reorder.js and boot.js, whose own uses of Escape (cancel a drag, clear the filter) come first.
(function () {
  // What is open, oldest first. A menu inside a panel is a later entry than its panel.
  let open = [];
  const rootOf = (entry) => document.getElementById(entry.id);
  // `byUser` false: it is already closed, only the wait for it has to end.
  const finish = (entry, byUser) => {
    open = open.filter((o) => o !== entry);
    entry.done(byUser);
  };
  // Forget whatever left the page while open.
  const prune = () => open.filter((o) => !rootOf(o)).forEach((o) => finish(o, false));
  const closeOutside = (el) =>
    open.filter((o) => !rootOf(o).contains(el)).reverse().forEach((o) => finish(o, true));

  window.tqDismiss = {
    open(id, done) {
      window.tqDismiss.close(id);
      prune();
      closeOutside(document.getElementById(id));
      open.push({ id, done, opener: document.activeElement, scrims: [...document.querySelectorAll(".modal-scrim")] });
    },
    close(id) {
      open.filter((o) => o.id === id).forEach((o) => finish(o, false));
    },
    // Whether `el` is in something open (keys.js keeps Tab inside a window otherwise).
    holds: (el) => open.some((o) => rootOf(o) && rootOf(o).contains(el)),
  };

  document.addEventListener("pointerdown", (e) => {
    prune();
    closeOutside(e.target);
  }, true);

  document.addEventListener("keydown", (e) => {
    if (e.key !== "Escape") return;
    prune();
    const top = open[open.length - 1];
    if (!top) return;
    const root = rootOf(top);
    // A window opened since is on top of it, and closes first.
    const above = [...document.querySelectorAll(".modal-scrim")]
      .some((s) => !top.scrims.includes(s) && !s.contains(root) && !root.contains(s));
    if (above) return;
    e.preventDefault();
    e.stopImmediatePropagation(); // one thing per press: not also the window underneath
    // Focus inside would vanish with the panel; put it back on the button that opened it.
    if (root.contains(document.activeElement) && top.opener && top.opener.isConnected) top.opener.focus();
    finish(top, true);
  }, true);
})();
