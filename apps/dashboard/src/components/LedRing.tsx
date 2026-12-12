import { t } from "../i18n";
import React from "react";

interface LedRingProps {
  pixels: number[];
  onTogglePixel?: (idx: number) => void;
  size?: number;
}

function rgbw(val: number): { css: string; lit: boolean; glow: boolean } {
  const r = (val >>> 24) & 0xff;
  const g = (val >>> 16) & 0xff;
  const b = (val >>> 8) & 0xff;
  const w = val & 0xff;
  const rr = Math.min(255, r + w);
  const gg = Math.min(255, g + w);
  const bb = Math.min(255, b + w);
  if (rr + gg + bb < 4) return { css: "var(--led-unlit)", lit: false, glow: false };
  // Perceptual gamma lift matching physical LED diffuser optics in beniModel.ts
  const gr = Math.round(Math.pow(rr / 255, 0.52) * 255);
  const gg2 = Math.round(Math.pow(gg / 255, 0.52) * 255);
  const gb = Math.round(Math.pow(bb / 255, 0.52) * 255);
  return { css: `rgb(${gr}, ${gg2}, ${gb})`, lit: true, glow: Math.max(gr, gg2, gb) >= 95 };
}

export const LedRing: React.FC<LedRingProps> = ({ pixels, onTogglePixel, size = 160 }) => {
  const count = 14;
  const cx = size / 2;
  const cy = size / 2;
  const radius = size / 2 - 20;
  const litCount = pixels.filter((p) => rgbw(p).lit).length;

  return (
    <svg width={size} height={size} viewBox={`0 0 ${size} ${size}`} style={{ display: "block", margin: "0 auto" }}>
      <defs>
        <filter id="beni-led-glow" x="-70%" y="-70%" width="240%" height="240%">
          <feGaussianBlur stdDeviation="2.6" result="blur" />
          <feMerge>
            <feMergeNode in="blur" />
            <feMergeNode in="SourceGraphic" />
          </feMerge>
        </filter>
      </defs>
      <circle cx={cx} cy={cy} r={radius} fill="none" stroke="var(--led-track)" strokeWidth={22} />
      <text x={cx} y={cy - 1} textAnchor="middle" fill="var(--text)" fontSize={22} fontWeight={700}>
        {litCount}
        <tspan fill="var(--text-subtle)" fontSize={13} fontWeight={500}>
          /14
        </tspan>
      </text>
      <text x={cx} y={cy + 17} textAnchor="middle" fill="var(--text-muted)" fontSize={12}>
        {onTogglePixel ? t("点按单灯", "Select an LED") : t("未连接", "Disconnected")}
      </text>
      {Array.from({ length: count }).map((_, i) => {
        const angle = (i / count) * Math.PI * 2 - Math.PI / 2;
        const x = cx + Math.cos(angle) * radius;
        const y = cy + Math.sin(angle) * radius;
        const { css, lit, glow } = rgbw(pixels[i] ?? 0);
        return (
          <g
            key={i}
            style={{ cursor: onTogglePixel ? "pointer" : "default" }}
            onClick={() => onTogglePixel?.(i)}
          >
            <title>{`LED ${i}`}</title>
            <circle cx={x} cy={y} r={8.2} fill={css} filter={glow ? "url(#beni-led-glow)" : undefined} />
            <circle
              cx={x}
              cy={y}
              r={8.2}
              fill="none"
              stroke={lit ? "rgba(255,255,255,0.45)" : "var(--led-stroke)"}
              strokeWidth={1}
            />
          </g>
        );
      })}
    </svg>
  );
};
