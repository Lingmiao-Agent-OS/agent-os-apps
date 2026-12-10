function restoreCloudcliSession({origin, path, token, marker}) {
  if (window.top !== window || location.origin !== origin ||
      !location.pathname.startsWith(path) || sessionStorage.getItem(marker)) return;

  localStorage.setItem('auth-token', token);
  sessionStorage.setItem(marker, '1');
}
