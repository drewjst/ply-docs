// The shared header's theme button, on the landing page and the docs site.
// The choice is stored under one key, so it carries from page to page. Each
// page's <head> applies the stored choice before it paints; this script only
// handles the button and changes made in another tab.
'use strict';

(() => {
  const meta = document.querySelector('meta[name="color-scheme"]');
  const btn = document.getElementById('theme-toggle');
  if (!meta || !btn) return;

  function applyFromStorage() {
    try {
      meta.content = localStorage.getItem('color-scheme') ?? 'light dark';
    } catch (_) {
      meta.content = 'light dark';
    }
  }

  btn.addEventListener('click', () => {
    const systemIsDark = window.matchMedia('(prefers-color-scheme: dark)').matches;
    let stored = null;
    try { stored = localStorage.getItem('color-scheme'); } catch (_) {}

    const rendered = stored ?? (systemIsDark ? 'dark' : 'light');
    const target = rendered === 'dark' ? 'light' : 'dark';
    const systemScheme = systemIsDark ? 'dark' : 'light';

    try {
      if (target === systemScheme) {
        localStorage.removeItem('color-scheme');
        meta.content = 'light dark';
      } else {
        localStorage.setItem('color-scheme', target);
        meta.content = target;
      }
    } catch (_) {
      meta.content = target;
    }
  });

  window.addEventListener('storage', (e) => {
    if (e.key === 'color-scheme') applyFromStorage();
  });
})();
