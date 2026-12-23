import { memo, useState } from "react";
import { scaledSrcSet } from "@/lib/artwork";

// Keep the same landscape on the shelf, the recent strip and the game header.
const PALETTES = [
  ["#30215a", "#eb6683", "#ffe29b", "#562355", "#201331"],
  ["#093361", "#36b5bc", "#fbf6b6", "#136284", "#071c39"],
  ["#733542", "#ff934e", "#fff4b6", "#ac4640", "#311729"],
  ["#24226c", "#8981fa", "#f7baff", "#47358e", "#111734"],
  ["#04443e", "#5bc799", "#fff4ad", "#106a60", "#092d31"],
  ["#402258", "#e4524c", "#ffbe68", "#7d2f58", "#23142c"],
];

function seedFor(title: string) {
  let n = 7;
  for (const char of title) n = (Math.imul(n, 31) + char.charCodeAt(0)) >>> 0;
  return (n ^ (n >>> 16)) >>> 0;
}

const scenes = [
  // Peaks and a valley
  ["M0 114 43 63 78 105 93 90 116 118 159 56 200 97V300H0Z",
   "M0 100 34 125 64 113 105 143 149 102 161 107 200 82V300H0Z"],
  // Rooftops
  ["M0 123V92H16V74H27V96H45V116H60V83H79V97H99V120H124V75H132V48H137V75H145V102H163V89H188V67H200V300H0Z",
   "M0 87H21V121H37V112H56V139H89V115H103V107H118V141H147V117H163V89H183V97H200V300H0Z"],
  // Rolling hills
  ["M0 88Q31 75 84 108T200 85V300H0Z",
   "M0 116Q52 147 112 112T200 106V300H0Z"],
  // Canyon
  ["M0 70H32L40 102 56 107 62 124H115L126 89H155L162 71H200V300H0Z",
   "M0 85H17L25 118 46 128 53 141H124L140 130 153 126 163 100H177L185 68H200V300H0Z"],
];

type Shape = "poster" | "thumb" | "banner";
const VIEW: Record<Shape, string> = { poster: "0 0 200 300", thumb: "0 0 200 152", banner: "0 0 1000 152" };

const Landscape = memo(function Landscape({ title, shape }: { title: string; shape: Shape }) {
  const poster = shape === "poster";
  // A banner repeats the ridge, every other one mirrored, so the edges meet.
  const tiles = shape === "banner" ? [0, 1, 2, 3, 4] : [0];
  const seed = seedFor(title);
  const [sky, light, sun, far, near] = PALETTES[seed % PALETTES.length];
  const [back, front] = scenes[(seed >>> 6) % scenes.length];
  const x = (shape === "banner" ? 400 : 0) + 56 + ((seed >>> 11) % 89);
  const r = 30 + ((seed >>> 18) % 20);
  return (
    <span aria-hidden="true" data-landscape className="relative block size-full overflow-hidden [container-type:inline-size]"
      style={{ background: `linear-gradient(${sky}, ${light} ${poster ? 43 : 85}%, ${near})` }}>
      <svg viewBox={VIEW[shape]} preserveAspectRatio="xMidYMid slice" className="size-full">
        {tiles.map(n => <path key={n} transform={`translate(${n * 200})`} stroke="white" opacity=".8" strokeLinecap="round" strokeWidth="1.5"
          d="M22 55h.1M51 18h.1M83 47h.1M178 37h.1M164 52h.1M127 23h.1M143 12h.1M32 43h.1M11 68h.1M112 57h.1M183 78h.1" />)}
        <circle cx={x} cy="91" r={r + 16} fill={sun} opacity=".14" />
        <circle cx={x} cy="91" r={r} fill={sun} />
        {tiles.map(n => <g key={n} transform={n % 2 ? `matrix(-1 0 0 1 ${(n + 1) * 200} 0)` : `translate(${n * 200})`}>
          <path d={back} fill={far} />
          <path d={front} fill={near} />
        </g>)}
        {poster && <path d="M0 261L200 210V219L0 270ZM0 276L200 225V300H0Z" fill={light} opacity=".13" />}
      </svg>
      {poster && <span className="absolute inset-x-[6%] top-[60%] -translate-y-1/2 line-clamp-3 text-center text-[clamp(13px,11cqw,38px)] leading-[1.07] font-extrabold tracking-tight text-balance wrap-anywhere text-white uppercase">
        {title}
      </span>}
    </span>
  );
});

export function CoverArt({ url, title, sizes, shape = "thumb" }: {
  url?: string | null;
  title: string;
  /** The widest it is drawn, as an `<img sizes>` value. With it a scaled copy loads, and only in view. */
  sizes?: string;
  shape?: Shape;
}) {
  const [failed, setFailed] = useState<string | null>(null);
  if (!url || url === failed) return <Landscape title={title} shape={shape} />;
  return <img alt="" src={url} sizes={sizes} srcSet={sizes && scaledSrcSet(url)} className="size-full object-cover"
    loading={sizes ? "lazy" : undefined} onError={() => setFailed(url)} />;
}
