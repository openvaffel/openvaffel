// Installed apps: when the app hits an error it doesn't handle, a small chip
// says so and offers to ask for a fix (the conversation column opens with the
// error written in). Once per page load, never while a change is being built;
// drawn in its own shadow root so the app's styles can't reach it.
(() => {
  let shown = false;
  const show = (what, where) => {
    if (shown) return;
    shown = true;
    const text = "The app hit an error: " + String(what).slice(0, 300) + (where ? " (" + where + ")" : "") + ". Please fix it.";
    const put = () => {
      const host = document.createElement("div");
      host.style.cssText = "position:fixed;left:12px;bottom:12px;z-index:2147483647";
      const root = host.attachShadow({ mode: "closed" });
      root.innerHTML = `<style>
        .c{display:flex;align-items:center;gap:10px;padding:7px 8px 7px 12px;border-radius:10px;background:rgba(30,30,32,.94);color:#f4f4f5;
          font:12.5px/1.3 -apple-system,system-ui,"Segoe UI",sans-serif;box-shadow:0 6px 20px rgba(0,0,0,.3),0 0 0 .5px rgba(255,255,255,.12)}
        button{font:inherit;border:0;border-radius:7px;cursor:pointer}
        .fix{padding:4px 10px;background:#F6B93B;color:#2A1D0A;font-weight:600}
        .x{padding:2px 6px;background:none;color:#a1a1aa;font-size:15px;line-height:1}
      </style><div class="c" role="alert"><span>This app hit an error</span><button class="fix">Ask to fix</button><button class="x" aria-label="Dismiss">×</button></div>`;
      root.querySelector(".fix").onclick = () => {
        host.remove();
        window.__TAURI_INTERNALS__.invoke("app_error_fix", { text }).catch(() => {});
      };
      root.querySelector(".x").onclick = () => host.remove();
      document.documentElement.appendChild(host);
    };
    const go = () => { if (document.documentElement) put(); else addEventListener("DOMContentLoaded", put); };
    // Not while a change is being built: its files land half written.
    window.__TAURI_INTERNALS__.invoke("app_building").then(b => { if (!b) go(); }, go);
  };
  addEventListener("error", e => {
    // A missing image or file is the page's own business, not a crash; nor is
    // the browser's harmless ResizeObserver notice.
    if ((e.target && e.target !== window) || /ResizeObserver loop/.test(e.message)) return;
    show(e.message, (e.filename || "").split("/").pop() + (e.lineno ? ":" + e.lineno : ""));
  }, true);
  addEventListener("unhandledrejection", e => show(e.reason && e.reason.message || e.reason, ""));
})();
