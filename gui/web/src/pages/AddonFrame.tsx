import { useEffect, useRef, useState } from "react";
import { Puzzle } from "lucide-react";
import { api, errText, on } from "../lib/api";
import { usePrefs } from "../lib/prefs";
import { useStore } from "../lib/store";
import { useAddons } from "../lib/addons";
import { Button, Card, Empty } from "../ui/kit";
import { ask } from "../ui/Dialog";

/** An add-on's own page, framed, with its requests relayed to its process. */
export function AddonFrame({ id, back }: { id: string; back: () => void }) {
  const ref = useRef<HTMLIFrameElement>(null);
  const { toast } = useStore();
  const { mode, font, dark } = usePrefs();
  const { addons } = useAddons();
  const a = addons.find((x) => x.id === id);
  const [failed, setFailed] = useState(false);
  const [nonce, setNonce] = useState(0);
  const loadedOnce = useRef(false);
  useEffect(() => {
    loadedOnce.current = false; setFailed(false);
    const t = setTimeout(() => { if (!loadedOnce.current) setFailed(true); }, 15000);
    return () => clearTimeout(t);
  }, [id, nonce]);

  const look = () => ref.current?.contentWindow?.postMessage({ __chill: "look", mode: dark ? "dark" : "light", font }, "*");
  useEffect(look, [mode, font, dark]);

  // Events the add-on sends by itself (live keys, state changes) go to its page.
  useEffect(() => on<{ id: string; name: string; data: unknown }>("addon-event", (ev) => {
    if (ev.id === id) ref.current?.contentWindow?.postMessage({ __chill: "event", name: ev.name, data: ev.data }, "*");
  }), [id]);

  useEffect(() => {
    const onMsg = async (e: MessageEvent) => {
      if (e.source !== ref.current?.contentWindow) return;
      const d = e.data;
      if (!d || typeof d !== "object") return;
      if (d.__chill === "hello") return look();
      if (d.__chill === "toast") return toast(String(d.text), d.tone);
      if (d.__chill === "copy") {
        const done = (ok: boolean) => ref.current?.contentWindow?.postMessage({ __chill: "copied", id: d.id, ok }, "*");
        const text = String(d.text ?? "");
        const fallback = () => {
          const ta = document.createElement("textarea");
          ta.value = text; ta.style.position = "fixed"; ta.style.opacity = "0";
          document.body.appendChild(ta); ta.select();
          let ok = false; try { ok = document.execCommand("copy"); } catch { ok = false; }
          ta.remove(); done(ok);
        };
        if (navigator.clipboard?.writeText) navigator.clipboard.writeText(text).then(() => done(true), fallback); else fallback();
        return;
      }
      if (d.__chill === "ask") {
        const ok = await ask({ title: String(d.title), body: d.body, ok: d.ok, danger: d.danger });
        return ref.current?.contentWindow?.postMessage({ __chill: "answer", id: d.id, ok }, "*");
      }
      if (d.__chill !== "call") return;
      const reply = (body: object) => ref.current?.contentWindow?.postMessage({ __chill: "reply", id: d.id, ...body }, "*");
      try { reply({ result: await api.addonCall(id, String(d.method), d.params) }); }
      catch (err) { reply({ error: errText(err) }); }
    };
    window.addEventListener("message", onMsg);
    return () => window.removeEventListener("message", onMsg);
  }, [id, toast]);

  if (!a?.installed) return <Card><Empty icon={<Puzzle />} title="This add-on is not installed"><Button tone="primary" onClick={back}>Go to Add-ons</Button></Empty></Card>;
  if (!a.enabled) return <Card><Empty icon={<Puzzle />} title={`${a.name} is switched off`}>Switch it on from the Add-ons page to use it.</Empty></Card>;
  // WebView2 serves the addon:// scheme as http://addon.localhost/<id>/.
  const src = `http://addon.localhost/${id}/`;
  if (failed) return <Card><Empty icon={<Puzzle />} title={`${a.name} didn't load`}><Button tone="primary" onClick={() => setNonce((n) => n + 1)}>Reload</Button></Empty></Card>;
  return <iframe key={nonce} ref={ref} title={a.name} allow="clipboard-write; clipboard-read" src={src} onLoad={() => { loadedOnce.current = true; look(); }} onError={() => setFailed(true)} className="block w-full min-h-[calc(100vh-110px)] border-0 -mx-8 -my-7" style={{ width: "calc(100% + 64px)" }} />;
}
