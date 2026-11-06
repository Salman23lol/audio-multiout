/* Inside an add-on's frame there is no Tauri: every call goes to the host
 * page, which relays it to the add-on's own process and posts the answer back. */
let seq = 0;
const waiting = new Map<number, { ok: (v: unknown) => void; fail: (e: Error) => void }>();

window.addEventListener("message", (e) => {
  const d = e.data;
  if (!d || d.__chill !== "reply") return;
  const w = waiting.get(d.id);
  if (!w) return;
  waiting.delete(d.id);
  if ("error" in d) w.fail(toError(d.error));
  else w.ok(d.result);
});

/** Readable text for anything thrown: no "[object Object]", no "Error: " prefix. */
export function errText(e: unknown): string {
  let m: unknown = e;
  if (e && typeof e === "object") {
    const o = e as Record<string, unknown>;
    m = o.message ?? o.error ?? o.msg;
    if (m && typeof m === "object") m = (m as Record<string, unknown>).message;
    if (m == null) { try { m = JSON.stringify(e); } catch { m = ""; } }
  }
  const t = String(m ?? "").replace(/^(\w*Error):\s*/, "").trim();
  return t && t !== "{}" ? t : "Something went wrong.";
}
class CallError extends Error {
  override name = "Error";
  override toString() { return this.message; } // so existing String(e) callers read cleanly
}
function toError(e: unknown): Error { return e instanceof CallError ? e : new CallError(errText(e)); }
/** Ask this add-on's own process. */
export function call<T = unknown>(method: string, params?: unknown): Promise<T> {
  const id = ++seq;
  return new Promise<T>((ok, fail) => {
    waiting.set(id, { ok: ok as (v: unknown) => void, fail: fail as (e: Error) => void });
    window.parent.postMessage({ __chill: "call", id, method, params: params ?? null }, "*");
    // Most answers are instant; a few wait for a person (a key press, a file).
    const slow = ["record", "browseProgram", "importKeys", "installDriver"].includes(method);
    setTimeout(() => {
      if (waiting.delete(id)) fail(toError("The add-on did not answer."));
    }, slow ? 125000 : 10000);
  });
}

/** Show a toast in the host window. */
export function toast(text: string, tone: "good" | "bad" | "info" = "info") {
  window.parent.postMessage({ __chill: "toast", text, tone }, "*");
}

/* Look: the host tells the frame its mode and font, and again when they change. */
window.addEventListener("message", (e) => {
  const d = e.data;
  if (!d || d.__chill !== "look") return;
  document.documentElement.dataset.mode = d.mode;
  document.documentElement.dataset.font = d.font;
});
window.parent.postMessage({ __chill: "hello" }, "*");

/** The host's own confirm dialog. */
let asks = 0;
const asking = new Map<number, (v: boolean) => void>();
window.addEventListener("message", (e) => {
  const d = e.data;
  if (d && d.__chill === "answer" && asking.has(d.id)) { asking.get(d.id)!(Boolean(d.ok)); asking.delete(d.id); }
});
export function confirm(q: { title: string; body?: string; ok?: string; danger?: boolean }): Promise<boolean> {
  const id = ++asks;
  return new Promise((ok) => { asking.set(id, ok); window.parent.postMessage({ __chill: "ask", id, ...q }, "*"); });
}

/** Events the add-on sends on its own (live data). Returns the unsubscribe. */
export function onEvent(fn: (name: string, data: unknown) => void): () => void {
  const h = (e: MessageEvent) => {
    const d = e.data;
    if (d && d.__chill === "event") fn(String(d.name), d.data);
  };
  window.addEventListener("message", h);
  return () => window.removeEventListener("message", h);
}


/** Copy text through the host window: a framed page is not allowed to write the clipboard itself. */
let copies = 0;
const copying = new Map<number, (ok: boolean) => void>();
window.addEventListener("message", (e) => {
  const d = e.data;
  if (d && d.__chill === "copied" && copying.has(d.id)) { copying.get(d.id)!(Boolean(d.ok)); copying.delete(d.id); }
});
export function copyText(text: string): Promise<boolean> {
  const id = ++copies;
  return new Promise((ok) => {
    copying.set(id, ok);
    window.parent.postMessage({ __chill: "copy", id, text }, "*");
    setTimeout(() => { if (copying.delete(id)) ok(false); }, 3000);
  });
}