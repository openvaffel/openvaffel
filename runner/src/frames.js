// Check windows only (the load check and the screenshot window). They are
// hidden, and browsers run no animation frames for a hidden page, so a dead
// render loop would leave no trace. Frames are driven here instead, on a timer.
// A frame asked for while the page is still loading (once it has a body:
// nothing is drawn before that) runs as soon as the current script ends,
// before the next one: the worst order a real window can take, so a loop that
// needs a later file fails here every time, not by luck.
(() => {
  let queue = new Map(), now = new Map(), next = 0, early = false, running = false;
  const said = new Set();
  const say = m => { if (!said.has(m)) { said.add(m); console.error(m); } };
  const run = () => {
    now = queue; queue = new Map(); running = true;
    const t = performance.now();
    let failed = false;
    for (const [id, cb] of now) {
      if (!now.has(id)) continue; // cancelled by an earlier frame in this run
      try { cb(t); } catch (e) {
        failed = true;
        // Said directly: rethrown from here, WebKit would hide it as "Script error".
        const m = e && e.stack && String(e.stack).match(/([\w.-]+\.js):(\d+)/);
        const at = e && e.sourceURL ? e.sourceURL.split("/").pop() + ":" + e.line : m ? m[1] + ":" + m[2] : "";
        say("A frame failed: " + (e && e.message || e) + (at ? " (" + at + ")" : ""));
      }
    }
    now = new Map(); running = false; early = false;
    if (failed && !queue.size) say("The animation stopped: a frame failed and nothing asked for the next one, so the app no longer moves or redraws.");
  };
  window.requestAnimationFrame = cb => {
    if (typeof cb !== "function") throw new TypeError("requestAnimationFrame needs a function");
    queue.set(++next, cb);
    // Frames asked for while frames run wait for the timer.
    if (document.readyState === "loading" && document.body && !early && !running) { early = true; queueMicrotask(run); }
    return next;
  };
  window.cancelAnimationFrame = id => { queue.delete(id); now.delete(id); };
  setInterval(run, 16);
})();
