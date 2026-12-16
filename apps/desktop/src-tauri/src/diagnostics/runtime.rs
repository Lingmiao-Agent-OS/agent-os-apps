//! The workspace has no shell capabilities. Pull bounded batches and validate
//! on the native side before turning any field into a journal entry.
use super::*;

fn common(at: u64, component: &str, action: &str, step: &str, id: String, detail: String) -> Event {
    Event {
        at, operation_id: id, component: component.into(), action: action.into(), step: step.into(),
        detail, os: std::env::consts::OS.into(), arch: std::env::consts::ARCH.into(),
        app_version: env!("CARGO_PKG_VERSION").into(),
    }
}

fn browser_event(value: &serde_json::Value, local: bool, received: u64) -> Option<Event> {
    let step = value.get("step")?.as_str()?;
    let component = match step {
        "response" | "pending" | "request" => "network",
        "console" | "exception" | "rejection" | "asset" | "dropped" | "unresponsive"
        | "loading" | "committed" | "empty" | "failed" | "decoded" | "invalid" => "frontend",
        _ => return None,
    };
    let mut fields = Vec::new();
    if let Some(route) = value.get("route") {
        let route = route.as_str()?;
        if !matches!(route,"api"|"history"|"auth"|"projects"|"sessions") { return None; }
        fields.push(format!("route={route}"));
    }
    if let Some(code) = value.get("code") {
        let code = code.as_str()?;
        if !matches!(code, "Error"|"TypeError"|"RangeError"|"ReferenceError"|"SyntaxError"|"TimeoutError"
            |"AbortError"|"ChunkLoadError"|"QuotaExceededError"|"SecurityError"|"read"|"missing"|"access") {
            return None;
        }
        fields.push(format!("code={code}"));
    }
    for key in ["request","status","ms","count","line","column","history","stream","parse","files","malformed"] {
        if let Some(n) = value.get(key) {
            let n = n.as_u64().filter(|n| *n <= 3_600_000)?;
            fields.push(format!("{key}={n}"));
        }
    }
    let trace = value.get("trace").and_then(|n| n.as_u64()).filter(|n| *n <= u32::MAX as u64);
    let id = trace.map(|n|format!("http-{n}")).unwrap_or_default();
    let at = value.get("at").and_then(|n|n.as_u64()).unwrap_or(received)
        .clamp(received.saturating_sub(60_000), received);
    Some(common(at,component,if local {"local"} else {"remote"},step,id,fields.join(" ")))
}

pub fn record(root: &Path, local: bool, raw: &str) -> io::Result<()> {
    if raw.len() > 24 * 1024 { return Ok(()); }
    let Ok(rows) = serde_json::from_str::<Vec<serde_json::Value>>(raw) else { return Ok(()); };
    let received = now();
    let events: Vec<_> = rows.iter().take(49).filter_map(|v|browser_event(v,local,received)).collect();
    if events.is_empty() { return Ok(()); }
    let _lock = open_lock(root)?;
    retained(root, received / DAY_MS)?;
    for event in events { append_locked(root,&event)?; }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Service {
    at: u64, trace: u32, history: bool, outcome: String, ms: u64, status: u16,
    files: u32, stream: u64, parse: u64, malformed: u32, count: i64, fault: String,
}

// The service journal is a separate, single-writer file. Never copy raw lines into the ZIP.
pub(super) fn collect(root: &Path, start: u64, end: u64, out: &mut Vec<(u64,String)>) -> io::Result<()> {
    for day in start/DAY_MS..=end/DAY_MS {
        let path = root.join(format!("service-{day}.jsonl"));
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind()==io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        if !meta.is_file() || meta.len() > 1024*1024 { continue; }
        let bytes = fs::read(&path)?;
        for line in bytes.split(|c|*c==b'\n').filter(|l| l.len() <= 512) {
            let Ok(row) = serde_json::from_slice::<Service>(line) else { continue; };
            if row.at<start || row.at>end || row.at/DAY_MS!=day || row.status>599
                || !matches!(row.outcome.as_str(),"finish"|"slow"|"closed")
                || !matches!(row.fault.as_str(),"none"|"missing"|"access"|"read") { continue; }
            let mut event=common(row.at,"service",if row.history {"history"} else {"api"},
                &row.outcome,format!("http-{}",row.trace),
                format!("status={} ms={} files={} stream={} parse={} malformed={} count={} fault={}",
                    row.status,row.ms,row.files,row.stream,row.parse,row.malformed,row.count,row.fault));
            // The service may have been started by a different desktop version.
            event.app_version.clear();
            out.push((row.at,serde_json::to_string(&event).map_err(io::Error::other)?));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_untrusted_text_and_keeps_the_trace_across_zip_export() {
        let root=tempfile::tempdir().unwrap();
        let downloads=tempfile::tempdir().unwrap();
        let dir=root.path();
        record(dir,true,r#"[{"step":"exception","code":"TypeError","message":"SECRET","line":27},
            {"step":"console","code":"SECRET"},{"step":"invalid","count":"SECRET"},
            {"step":"response","trace":123,"route":"history","status":200,"ms":9,"url":"SECRET"}]"#).unwrap();
        let stamp=now();
        let row=serde_json::json!({"at":stamp,"history":true,"status":200,"trace":123,"outcome":"finish",
            "ms":8,"files":1,"parse":2,"stream":3,"count":20,"malformed":1,"fault":"none"});
        let mut bad=row.clone();
        bad["fault"]="SECRET".into();
        fs::write(dir.join(format!("service-{}.jsonl",stamp/DAY_MS)),format!("{bad}\n{row}\n{{")).unwrap();
        let all=read_range(dir,None,"week").unwrap();
        assert_eq!(all.total,3);
        assert_eq!(all.text.matches("http-123").count(),2);
        assert_eq!(read_range(dir,Some("frontend"),"hour").unwrap().total,1);
        assert_eq!(read_range(dir,Some("network"),"hour").unwrap().total,1);
        assert_eq!(read_range(dir,Some("service"),"day").unwrap().total,1);
        let zip=fs::read(export_range(dir,downloads.path(),None,"week").unwrap()).unwrap();
        assert!(String::from_utf8_lossy(&zip).contains("malformed=1"));
        assert!(!String::from_utf8_lossy(&zip).contains("SECRET"));
    }

    #[test]
    fn retention_limits_batch_and_history() {
        let dir=tempfile::tempdir().unwrap();
        let root=dir.path();
        let mut e=common(now()-6*DAY_MS,"frontend","local","committed",String::new(),String::new());
        append(root,&e).unwrap();
        e.at=now()-7*DAY_MS-1000;
        append(root,&e).unwrap();
        assert_eq!(read_range(root,None,"week").unwrap().total,1);
        assert_eq!(read_range(root,None,"day").unwrap().total,0);
        record(root,false,&format!("[{}]",[r#"{"step":"asset"}"#;100].join(","))).unwrap();
        assert_eq!(read_range(root,None,"hour").unwrap().total,49);
    }
}
