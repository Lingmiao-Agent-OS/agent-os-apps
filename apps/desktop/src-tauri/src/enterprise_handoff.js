function completeEnterpriseHandoff({origin, verifier, fingerprint, silent=false}) {
  // A remote workspace receives no native commands. The one-time verifier is
  // used only on the exact target HTTPS wait page, never in a URL or storage.
  const trustedWait = () => window.top === window && location.origin === origin &&
    origin.startsWith('https://') && location.pathname === '/api/auth/oidc/desktop/wait' &&
    !location.search && !location.hash;
  if (!trustedWait() || !/^[a-f0-9]{64}$/.test(verifier) ||
      !/^[A-F0-9]{12}$/.test(fingerprint)) return;
  const run = async () => {
    const code = document.getElementById('desktop-code');
    const status = document.getElementById('desktop-status');
    if (!code || !status) return;
    code.textContent = silent?'':fingerprint;
    if(silent){const hint=document.querySelector('main > p');if(hint)hint.textContent='正在恢复企业身份，无需在浏览器再次确认。';}
    const deadline = Date.now() + 300000;
    while (Date.now() < deadline && trustedWait()) {
      try {
        const controller = new AbortController();
        const timeout = setTimeout(() => controller.abort(), 8000);
        let response;
        try {
          response = await fetch('/api/auth/oidc/desktop/redeem', {
            method: 'POST', credentials: 'same-origin', cache: 'no-store', redirect: 'error',
            headers: {'Content-Type':'application/json','X-Agent-OS-CSRF':'1'},
            body: JSON.stringify({verifier}), signal: controller.signal,
          });
        } finally { clearTimeout(timeout); }
        if (response.status === 200 && (await response.json()).ready === true) {
          if (!trustedWait() || Date.now() >= deadline) return;
          // The broker installed a secure HttpOnly cookie. Never store its
          // credential or fall back to a previous owner JWT.
          localStorage.removeItem('auth-token');
          status.textContent = '统一登录成功，正在进入工作区…';
          location.replace('/');
          return;
        }
        if (response.status !== 202) {
          status.textContent = '认证交接失败。请通过灵妙顶部「企业登录」重新发起。';
          return;
        }
        status.textContent = silent?'正在完成统一身份交接…':'等待系统浏览器完成登录…';
      } catch {
        status.textContent = '暂时无法连接认证服务，正在检查…';
      }
      await new Promise(resolve => setTimeout(resolve, 1500));
    }
    status.textContent = '本次登录已超时。请通过灵妙顶部「企业登录」重新发起。';
  };
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', () => void run(), {once:true});
  else void run();
}
