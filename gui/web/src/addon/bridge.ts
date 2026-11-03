/* Inside an add-on's frame there is no Tauri: every call goes to the host
 * page, which relays it to the add-on's own process and posts the answer back. */
let seq = 0;
const waiting = new Map<number, { ok: (v: unknown) => void; fail: (e: unknown) => void }>();

window.addEventListener("message", (e) => {
  const d = e.data;
  if (!d || d.__chill !== "reply") return;
  const w = waiting.get(d.id);
  if (!w) return;
  waiting.delete(d.id);
  if ("error" in d) w.fail(d.error);
  else w.ok(d.result);
});

/** Ask this add-on's own process. */
export function call<T = unknown>(method: string, params?: unknown): Promise<T> {
  const id = ++seq;
  return new Promise<T>((ok, fail) => {
    waiting.set(id, { ok: ok as (v: unknown) => void, fail });
    window.parent.postMessage({ __chill: "call", id, method, params: params ?? null }, "*");
    setTimeout(() => {
      if (waiting.delete(id)) fail("The add-on did not answer.");
    }, 10000);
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
