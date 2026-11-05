import { useEffect, useState } from "react";
import { Monitor } from "lucide-react";
import { call, toast } from "./bridge";
import { mount } from "./shell";
import { Card, Empty, PageHead } from "../ui/kit";
import { Art, Bars, Controls, fmt, type Media } from "./nowplaying-shared";

function NowPlaying() {
  const [m, setM] = useState<Media | null>(null);
  useEffect(() => {
    const t = () => { if (document.hidden) return; call<Media>("state").then(setM).catch(() => {}); };
    t();
    const i = setInterval(t, 1000);
    document.addEventListener("visibilitychange", t);
    return () => { clearInterval(i); document.removeEventListener("visibilitychange", t); };
  }, []);
  const act = (a: string) => call("control", { action: a }).then(() => call<Media>("state").then(setM)).catch((e) => toast(String(e), "bad"));
  return (
    <div tabIndex={0} className="outline-none" onKeyDown={(e) => { if ((e.key === " " || e.key === "k") && !(e.target instanceof HTMLButtonElement)) { e.preventDefault(); act("toggle"); } }}>
      <PageHead title="Now Playing" sub="Whatever Spotify, your browser or any media app is playing. The island at the top of your screen shows it too." />
      {!m?.title ? (
        <Card><Empty icon={<Monitor />} title="Nothing is playing">Start a song or a video in Spotify, your browser or any media app and it will show up here. Click this page and press Space to play/pause.</Empty></Card>
      ) : (
        <Card className="relative overflow-hidden p-8">
          {m.art && <img src={m.art} alt="" className="absolute inset-0 size-full object-cover opacity-15 blur-2xl scale-110 pointer-events-none" />}
          <div className="relative flex flex-wrap items-center gap-8">
            <Art src={m.art} size={180} playing={m.playing} />
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-2 text-sm text-ink-3"><Bars playing={m.playing} />{m.app}</div>
              <h2 className="text-[36px] leading-tight mt-2 [overflow-wrap:anywhere]">{m.title}</h2>
              <p className="text-ink-2 text-lg mt-1">{[m.artist, m.album].filter(Boolean).join(" · ")}</p>
              {m.duration > 0 && (
                <div className="mt-6 max-w-[520px]">
                  <div className="h-1.5 rounded-pill bg-sunk overflow-hidden" role="progressbar" aria-label="Playback position" aria-valuemin={0} aria-valuemax={Math.round(m.duration)} aria-valuenow={Math.round(Math.min(m.position, m.duration))} aria-valuetext={`${fmt(m.position)} of ${fmt(m.duration)}`}>
                    <div className="h-full bg-accent rounded-pill transition-[width] duration-1000 ease-linear" style={{ width: `${Math.min(100, (m.position / m.duration) * 100)}%` }} />
                  </div>
                  <div className="flex justify-between text-xs text-ink-3 mt-1 font-mono tnum"><span>{fmt(m.position)}</span><span>{fmt(m.duration)}</span></div>
                </div>
              )}
              <div className="mt-5"><Controls playing={m.playing} act={act} size={20} /></div>
            </div>
          </div>
        </Card>
      )}
    </div>
  );
}

mount(<NowPlaying />);
