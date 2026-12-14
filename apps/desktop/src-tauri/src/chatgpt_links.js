// Runs only in the ChatGPT top-level document. Do not forward iframe,
// automatic navigation, synthetic clicks, or window.open calls.
(() => {
  'use strict';
  if (window !== window.top || location.origin !== 'https://chatgpt.com') return;
  const internal = host => ['chatgpt.com','chat.openai.com','auth.openai.com','auth0.openai.com','accounts.google.com','appleid.apple.com','login.microsoftonline.com','login.live.com','oaiusercontent.com','oaistatic.com'].includes(host) ||
    host.endsWith('.oaiusercontent.com') || host.endsWith('.oaistatic.com');
  function openLink(event) {
    if (!event.isTrusted || !navigator.userActivation?.isActive || event.defaultPrevented || (event.button !== 0 && event.button !== 1)) return;
    const anchor = event.composedPath().find(node => node instanceof HTMLAnchorElement && node.hasAttribute('href'));
    if (!anchor || anchor.hasAttribute('download')) return;
    let url;
    try { url = new URL(anchor.href, location.href); } catch { return; }
    if (url.protocol !== 'https:' || url.username || url.password || internal(url.hostname) || url.hostname === 'localhost' || url.hostname.endsWith('.localhost')) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    location.href = 'lingmiao-external://open/?url=' + encodeURIComponent(url.href);
  }
  window.addEventListener('click', openLink, true);
  window.addEventListener('auxclick', openLink, true);
})();
