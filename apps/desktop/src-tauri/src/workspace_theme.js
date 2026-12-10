function syncWorkspaceTheme({origin, path, desired}) {
  if (location.origin !== origin || !location.pathname.startsWith(path)) return null;

  const modes = ['dark', 'light', 'system'];
  const selector = Array.from(document.querySelectorAll('select[aria-label]')).find(select =>
    select.options.length === modes.length && modes.every(mode =>
      Array.from(select.options).some(option => option.value === mode)));
  const toggle = document.querySelector('button[role="switch"][aria-label="Toggle dark mode"]');
  if (!selector && !toggle) return null;

  const dark = document.documentElement.classList.contains('dark');
  let stored;
  try {
    stored = JSON.parse(localStorage.getItem('user-preferences') || '{}')?.theme
      ?? localStorage.getItem('theme');
  } catch {
    stored = undefined;
  }
  const mode = modes.includes(stored) ? stored : (selector?.value || 'system');
  const desiredDark = desired === 'dark' ||
    (desired === 'system' && matchMedia('(prefers-color-scheme: dark)').matches);

  // Use CloudCLI's actual controls so its preference store, native UI, and server stay in sync.
  if (desired && selector && selector.value !== desired) {
    const setValue = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set;
    setValue.call(selector, desired);
    selector.dispatchEvent(new Event('change', {bubbles: true}));
    return null;
  }
  if (desired && !selector && toggle && toggle.getAttribute('aria-checked') !== String(desiredDark)) {
    toggle.click();
    return null;
  }
  return {mode, dark};
}
