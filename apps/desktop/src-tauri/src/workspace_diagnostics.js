// Main-frame observer. No IPC, storage, body reads, extra requests or console text.
(() => {
  if (window.top !== window || Object.hasOwn(window, '__lmTakeDiagnostics')) return;
  const rows = [];
  let dropped = 0, seq = 0;
  const number = value => Number.isFinite(value) ? Math.min(3600000, Math.max(0, Math.round(value))) : 0;
  function emit(step, fields = {}) {
    if (rows.length >= 48) { rows.shift(); dropped++; }
    rows.push({ at: Date.now(), step, ...fields });
  }
  Object.defineProperty(window, '__lmTakeDiagnostics', {value: () => {
    const batch = rows.splice(0);
    if (dropped) batch.push({at:Date.now(),step:'dropped',count:number(dropped)});
    dropped=0;
    return batch;
  }});
  function errorClass(error) {
    try {
      const name = error?.name;
      if (['TypeError','RangeError','ReferenceError','SyntaxError','TimeoutError','AbortError','ChunkLoadError','QuotaExceededError','SecurityError'].includes(name)) return name;
    } catch { /* an untrusted exception can even throw on property access */ }
    return 'Error';
  }
  window.addEventListener('error', e => {
    if (e.target !== window) {
      if (['SCRIPT','LINK'].includes(e.target?.tagName)) emit('asset');
      return;
    }
    emit('exception',{code:errorClass(e.error),line:number(e.lineno),column:number(e.colno)});
  }, true);
  window.addEventListener('unhandledrejection', e => emit('rejection',{code:errorClass(e.reason)}));
  const originalError = console.error;
  console.error = function(...args) {
    emit('console',{code:errorClass(args[0])});
    return Reflect.apply(originalError, this, args);
  };
  let loading;
  window.addEventListener('cloudcli:history', event => {
    const stage = event.detail?.stage;
    if (!['loading','committed','empty','failed','decoded','invalid'].includes(stage)) return;
    if (stage === 'decoded' || stage === 'invalid') {
      emit(stage,{ms:number(event.detail.ms),count:number(event.detail.count)});
      return;
    }
    if (stage === 'loading') loading = performance.now();
    const ms = loading === undefined ? 0 : number(performance.now() - loading);
    emit(stage,{ms});
    if (stage !== 'loading') loading = undefined;
  });
  function routeOf(input) {
    try {
      const url = new URL(typeof input === 'string' ? input : input?.url ?? input, location.href);
      if (url.origin !== location.origin) return;
      const path = url.pathname;
      if (/\/api\/providers\/sessions\/[^/]+\/messages\/?$/.test(path)) return 'history';
      if (path.includes('/api/auth/')) return 'auth';
      if (path.includes('/api/projects')) return 'projects';
      if (path.includes('/api/providers/sessions')) return 'sessions';
      if (path.includes('/api/')) return 'api';
    } catch { /* normal fetch will handle invalid URLs */ }
  }
  function track(route) {
    const started = performance.now(), request = seq = (seq % 1000000) + 1;
    const elapsed = () => number(performance.now()-started);
    if (route === 'history') emit('request',{route,request});
    const timer = setTimeout(() => emit('pending',{route,request,ms:elapsed()}),10000);
    return (status, code, readHeader) => {
      clearTimeout(timer);
      const ms = elapsed();
      const item = {route,request,status:number(status),ms};
      if (code) item.code=code;
      if (route === 'history' && readHeader) {
        try {
          const summary = /^(\d{1,10}),(-?\d{1,8}),(\d{1,8}),(\d{1,8}),(none|access|missing|read)$/.exec(readHeader('X-CloudCLI-History') || '');
          if (summary) {
            item.trace = Number(summary[1]);
            if (Number(summary[2])>=0) item.count = number(Number(summary[2]));
            item.files = number(Number(summary[3]));
            item.malformed = number(Number(summary[4]));
            if (summary[5]!=='none') item.code=summary[5];
          }
          const timing = readHeader('Server-Timing') || '';
          for (const key of ['history','stream','parse']) {
            const match = timing.match(new RegExp('(?:^|, *)lm-'+ key + ';dur=([0-9.]+)'));
            if (match) item[key] = number(Number(match[1]));
          }
        } catch { /* optional server timing */ }
      }
      if (route === 'history' || code || status >= 400 || ms >= 2000) emit('response',item);
    };
  }
  const fetchOriginal = window.fetch;
  if (fetchOriginal) window.fetch = async function(...args) {
    const route = routeOf(args[0]);
    if (!route) return Reflect.apply(fetchOriginal,this,args);
    const finish = track(route);
    let response;
    try { response = await Reflect.apply(fetchOriginal,this,args); }
    catch (error) { finish(0, errorClass(error)); throw error; }
    finish(response.status, null, name => response.headers.get(name));
    return response;
  };
  // Preserve XHR events, including the distinction between abort, timeout and failure.
  if (window.XMLHttpRequest) {
    const proto = XMLHttpRequest.prototype, originalOpen = proto.open, originalSend = proto.send;
    const types = new WeakMap();
    proto.open = function(...args) {
      const result = Reflect.apply(originalOpen,this,args);
      types.set(this,routeOf(args[1]));
      return result;
    };
    proto.send = function(...args) {
      const route = types.get(this);
      if (!route) return Reflect.apply(originalSend,this,args);
      const finish = track(route);
      const events = ['load','abort','error','timeout'];
      const done = e => {
        for (const event of events) this.removeEventListener(event,done);
        const code = {abort:'AbortError',timeout:'TimeoutError',error:'Error'}[e.type];
        finish(this.status,code,name => this.getResponseHeader(name));
      };
      for (const event of events) this.addEventListener(event,done);
      try { return Reflect.apply(originalSend,this,args); }
      catch (error) { done({type:'error'}); throw error; }
    };
  }
})();
