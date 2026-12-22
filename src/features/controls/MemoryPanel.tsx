import { invoke } from "@tauri-apps/api/core";
import { ChevronLeft, RefreshCw } from "lucide-react";
import { useEffect, useState } from "react";

type App = { id: string; pid: number; name: string; bytes: number };
type Result = { before: number; after: number | null };
const size = (bytes: number) => (bytes / 1048576).toFixed(1) + " MiB";

export function MemoryPanel({ back }: { back: () => void }) {
  const [scan, setScan] = useState(0);
  const [apps, setApps] = useState<App[]>([]);
  const [selected, select] = useState<App | null>(null);
  const [busy, setBusy] = useState(true);
  const [status, setStatus] = useState("Scanning…");
  const [ready, setReady] = useState(false);

  useEffect(() => {
    let live = true;
    let wait: number, expiry: number;
    select(null);
    setApps([]);
    setBusy(true);
    setReady(false);
    setStatus("Scanning…");
    invoke<App[]>("memory_candidates").then((list) => {
      if (!live) return;
      setApps(list);
      setBusy(false);
      if (!list.length) {
        setStatus("No eligible minimized apps (32 MiB minimum).");
        return;
      }
      setStatus("Checking activity…");
      wait = window.setTimeout(() => {
        setReady(true);
        setStatus("");
      }, 5100);
      expiry = window.setTimeout(() => {
        setApps([]);
        select(null);
        setStatus("Scan expired. Refresh to check again.");
      }, 59000);
    }).catch((error) => {
      if (live) {
        setBusy(false);
        setStatus(String(error));
      }
    });
    return () => {
      live = false;
      clearTimeout(wait);
      clearTimeout(expiry);
    };
  }, [scan]);

  const [result, setResult] = useState("");
  async function trim(app: App) {
    setBusy(true);
    setStatus("Trimming…");
    try {
      const { before, after } = await invoke<Result>("optimize_memory", { id: app.id });
      setResult(app.name + " working set · " + size(before) +
        (after === null ? " → unavailable" : " → " + size(after)));
    } catch (error) {
      setResult(String(error));
    } finally {
      setBusy(false);
    }
  }

  return (
    <section className="controls-bento" aria-label="Memory">
      <div className="bento-tile memory-view">
        <div className="bento-tile-head">
          <button type="button" className="btn sm" onClick={back}>
            <ChevronLeft size={13} /> Controls
          </button>
          <strong>Memory</strong>
          <button type="button" className="btn sm" aria-label="Refresh memory scan"
            disabled={busy} onClick={() => { setResult(""); setScan(n => n + 1); }}>
            <RefreshCw size={13} />
          </button>
        </div>
        <div role="status">{result || status}</div>
        {!result && !selected && !apps.length && !busy && (
          <div>Supported apps · Notepad, Paint, Notepad++, SumatraPDF</div>
        )}
        {!result && (selected ? (
          <>
            <strong>{selected.name} · PID {selected.pid} · {size(selected.bytes)}</strong>
            <div>Trim this app’s working set? Reopening it may be slower.</div>
            <div className="bento-tile-head">
              <button type="button" className="btn sm" disabled={busy} onClick={() => select(null)}>Cancel</button>
              <button type="button" className="btn sm" disabled={busy || !ready} onClick={() => void trim(selected)}>Optimize</button>
            </div>
          </>
        ) : (
          <div className="memory-list">
            {apps.map(app => (
              <button type="button" className="btn sm" key={app.id} onClick={() => select(app)}>
                <span>{app.name} · PID {app.pid}</span><span>{size(app.bytes)}</span>
              </button>
            ))}
          </div>
        ))}
      </div>
    </section>
  );
}
