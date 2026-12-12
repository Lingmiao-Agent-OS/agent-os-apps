function restoreCloudcliSession({origin, path, token, marker, managed, resume}) {
  if (window.top !== window || location.origin !== origin ||
      !location.pathname.startsWith(path) || sessionStorage.getItem(marker)) return;

  if (managed) {
    if (!resume && localStorage.getItem('lingmiao-managed') === 'paused') return;
    localStorage.setItem('lingmiao-managed','1');
  }
  localStorage.setItem('auth-token', token);
  sessionStorage.setItem(marker, '1');
}
