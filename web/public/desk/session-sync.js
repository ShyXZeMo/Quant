"use strict";
// All three pages share the HttpOnly session. Only send invalidation events,
// never workspace contents, account identifiers or the cookie.
const QuantSession = (() => {
  // Old desktop builds cached the three unversioned HTML entries. Refresh
  // those URLs from the new launch page before users follow their old links.
  const version = new URL(document.currentScript.src).searchParams.get("v");
  if (version && new URL(location.href).searchParams.get("v") === version) {
    for (const url of ["/", "/research/", "/lab/"]) {
      fetch(url, { cache: "reload" }).then(response => response.text()).catch(() => {});
    }
  }

  const topic = "quantxzemo.session";
  const channel = typeof BroadcastChannel === "undefined" ? null : new BroadcastChannel(topic);
  const conceal = () => document.documentElement.style.setProperty("display", "none", "important");
  let leaving = false;

  function announce() {
    if (channel) {
      channel.postMessage("changed");
    } else {
      try {
        localStorage.setItem(topic, Date.now() + "-" + Math.random());
      } catch {
        // Storage can be blocked. API requests still validate the workspace.
      }
    }
  }

  function refresh() {
    if (leaving) return;
    leaving = true;
    conceal();
    window.dispatchEvent(new Event("qx:leaving-session"));
    location.reload();
  }

  if (channel) channel.onmessage = refresh;
  else window.addEventListener("storage", event => {
    if (event.key === topic) refresh();
  });

  // Hide a cached document before freezing it. A browser restoring that
  // document must check the current cookie before rendering private content.
  window.addEventListener("pagehide", event => {
    if (event.persisted) conceal();
  });
  window.addEventListener("pageshow", event => {
    if (event.persisted) {
      leaving = false;
      refresh();
    }
  });
  return {announce, refresh};
})();
