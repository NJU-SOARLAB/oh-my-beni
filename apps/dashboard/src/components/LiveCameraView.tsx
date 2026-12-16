import React, { useEffect, useRef, useState } from "react";
import { getDaemonBaseUrl } from "../api";

interface LiveCameraViewProps {
  camera: "main" | "stereo";
  streamNonce: number;
  useStream: boolean;
  snapshotUrl: string;
  alt: string;
  /** `cover` fills the whole viewport cleanly (ideal for touch/HUD); `contain` preserves full FOV. */
  fit: "cover" | "contain";
  onFrameSize?: (size: { w: number; h: number }) => void;
  onMeasuredFps?: (fps: number | null) => void;
  /** Optional ref populated with a compact letterbox-free offscreen canvas mirror of the latest video frame (used for 3D frustum billboard texture). */
  mirrorCanvasRef?: React.MutableRefObject<HTMLCanvasElement | null>;
}

/** Find sequence `needle` inside `haystack` starting at `fromIndex`. */
function indexOfBytes(haystack: Uint8Array, needle: Uint8Array, fromIndex = 0): number {
  const limit = haystack.length - needle.length;
  outer: for (let i = fromIndex; i <= limit; i++) {
    for (let j = 0; j < needle.length; j++) {
      if (haystack[i + j] !== needle[j]) continue outer;
    }
    return i;
  }
  return -1;
}

const HEADER_END = new Uint8Array([13, 10, 13, 10]); // \r\n\r\n
const JPEG_SOI = new Uint8Array([0xff, 0xd8]);
const JPEG_EOI = new Uint8Array([0xff, 0xd9]);

/**
 * Reliable cross-platform MJPEG live video renderer for Desktop Chrome, iPad Safari, and iPhone WebKit.
 *
 * Uses `fetch()` + `ReadableStream` + `createImageBitmap` → `<canvas>` instead of raw `<img src="mjpeg">`:
 * - Cleanly aborts TCP sockets via `AbortController` on unmount/camera-switch (prevents iOS WebKit's
 *   6-connection-per-host exhaustion and broken `[?]` placeholders);
 * - Eliminates WebKit dynamic-intrinsic-size grid/flex shift bugs;
 * - Always draws the latest decoded frame without queueing lag over Wi-Fi;
 * - Keeps the last good frame visible across momentary hiccups and auto-reconnects seamlessly.
 */
export const LiveCameraView: React.FC<LiveCameraViewProps> = ({
  camera,
  streamNonce,
  useStream,
  snapshotUrl,
  alt,
  fit,
  onFrameSize,
  onMeasuredFps,
  mirrorCanvasRef,
}) => {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const fitRef = useRef(fit);
  fitRef.current = fit;
  const onFrameSizeRef = useRef(onFrameSize);
  onFrameSizeRef.current = onFrameSize;
  const onMeasuredFpsRef = useRef(onMeasuredFps);
  onMeasuredFpsRef.current = onMeasuredFps;
  const mirrorRef = useRef(mirrorCanvasRef);
  mirrorRef.current = mirrorCanvasRef;
  const cameraRef = useRef(camera);
  cameraRef.current = camera;
  const redrawRef = useRef<(() => void) | null>(null);
  const [hasCanvasFrame, setHasCanvasFrame] = useState(false);

  useEffect(() => {
    redrawRef.current?.();
  }, [fit]);

  useEffect(() => {
    setHasCanvasFrame(false);
    if (!useStream) {
      onMeasuredFpsRef.current?.(null);
      return;
    }

    let stopped = false;
    let ac: AbortController | null = null;
    let decoding = false;
    let pendingJpeg: Uint8Array | null = null;
    let frameCountWindow = 0;
    let lastFrameSize = { w: 0, h: 0 };
    let lastSource: { source: CanvasImageSource; width: number; height: number; close?: () => void } | null = null;

    const drawSource = (item: { source: CanvasImageSource; width: number; height: number }) => {
      const canvas = canvasRef.current;
      if (!canvas) return;
      const rect = canvas.getBoundingClientRect();
      if (rect.width < 1 || rect.height < 1) return;
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      const cw = Math.max(1, Math.round(rect.width * dpr));
      const ch = Math.max(1, Math.round(rect.height * dpr));
      if (canvas.width !== cw || canvas.height !== ch) {
        canvas.width = cw;
        canvas.height = ch;
      }
      const ctx = canvas.getContext("2d", { alpha: false });
      if (!ctx) return;

      const bw = item.width;
      const bh = item.height;
      const scale = fitRef.current === "cover" ? Math.max(cw / bw, ch / bh) : Math.min(cw / bw, ch / bh);
      const dw = bw * scale;
      const dh = bh * scale;
      const dx = (cw - dw) / 2;
      const dy = (ch - dh) / 2;

      if (fitRef.current === "contain") {
        ctx.fillStyle = "#12100e";
        ctx.fillRect(0, 0, cw, ch);
      }
      ctx.drawImage(item.source, dx, dy, dw, dh);

      // Update compact letterbox-free offscreen mirror canvas for 3D frustum billboard texture
      const extRef = mirrorRef.current;
      if (extRef) {
        let mc = extRef.current;
        if (!mc) {
          mc = document.createElement("canvas");
          mc.width = 480;
          mc.height = 360;
          extRef.current = mc;
        }
        const mctx = mc.getContext("2d", { alpha: false });
        if (mctx) {
          const isStackedStereo = cameraRef.current === "stereo" && bh >= 900 && bh > bw;
          if (isStackedStereo) {
            // Crop top left-eye half cleanly for 3D camera frustum display
            mctx.drawImage(item.source, 0, 0, bw, bh / 2, 0, 0, mc.width, mc.height);
          } else {
            mctx.drawImage(item.source, 0, 0, bw, bh, 0, 0, mc.width, mc.height);
          }
        }
      }
    };

    redrawRef.current = () => {
      if (lastSource) drawSource(lastSource);
    };

    const withTimeout = <T,>(promise: Promise<T>, ms: number): Promise<T> =>
      new Promise<T>((resolve, reject) => {
        const timer = window.setTimeout(() => reject(new Error("decode-timeout")), ms);
        promise.then(
          (val) => {
            window.clearTimeout(timer);
            resolve(val);
          },
          (err) => {
            window.clearTimeout(timer);
            reject(err);
          },
        );
      });

    const decodeBlob = async (
      blob: Blob,
    ): Promise<{ source: CanvasImageSource; width: number; height: number; close?: () => void }> => {
      if (typeof createImageBitmap === "function") {
        try {
          const bmp = await withTimeout(createImageBitmap(blob), 1800);
          return { source: bmp, width: bmp.width, height: bmp.height, close: () => bmp.close() };
        } catch {
          // Fall back to HTMLImageElement decoding on WebKit builds where createImageBitmap rejects or stalls
        }
      }
      return await withTimeout(
        new Promise((resolve, reject) => {
          const objUrl = URL.createObjectURL(blob);
          const img = new Image();
          img.decoding = "async";
          img.onload = () => {
            URL.revokeObjectURL(objUrl);
            resolve({ source: img, width: img.naturalWidth, height: img.naturalHeight });
          };
          img.onerror = (err) => {
            URL.revokeObjectURL(objUrl);
            reject(err);
          };
          img.src = objUrl;
        }),
        1800,
      );
    };

    const ro = new ResizeObserver(() => {
      if (lastSource) drawSource(lastSource);
    });
    if (canvasRef.current) ro.observe(canvasRef.current);

    let lastFrameAt = performance.now();
    let streamStartedAt = performance.now();
    let fastReconnect = false;

    const triggerReconnect = () => {
      if (stopped) return;
      fastReconnect = true;
      streamStartedAt = performance.now();
      ac?.abort();
    };

    const decodeNext = async () => {
      if (decoding || stopped) return;
      decoding = true;
      try {
        while (pendingJpeg && !stopped) {
          const bytes = pendingJpeg;
          pendingJpeg = null;
          const copy = new Uint8Array(bytes.byteLength);
          copy.set(bytes);
          const blob = new Blob([copy], { type: "image/jpeg" });
          try {
            const decoded = await decodeBlob(blob);
            if (stopped) {
              decoded.close?.();
              break;
            }
            if (lastSource) lastSource.close?.();
            lastSource = decoded;
            if (decoded.width !== lastFrameSize.w || decoded.height !== lastFrameSize.h) {
              lastFrameSize = { w: decoded.width, h: decoded.height };
              onFrameSizeRef.current?.(lastFrameSize);
            }
            drawSource(decoded);
            lastFrameAt = performance.now();
            frameCountWindow += 1;
            setHasCanvasFrame(true);
          } catch {
            // Skip malformed partial frame cleanly
          }
        }
      } finally {
        decoding = false;
      }
    };

    let lastTick = performance.now();
    const fpsTimer = window.setInterval(() => {
      const now = performance.now();
      const elapsedSec = Math.max(0.5, (now - lastTick) / 1000);
      lastTick = now;
      onMeasuredFpsRef.current?.(Math.round(frameCountWindow / elapsedSec));
      frameCountWindow = 0;

      // Silent self-healing stall watchdog for iOS/macOS WKWebView:
      // If visible and no frame has been decoded for >3.5 s, abort & reconnect cleanly
      // without clearing the last drawn canvas frame (zero flicker while healthy).
      if (
        !stopped &&
        document.visibilityState === "visible" &&
        now - Math.max(lastFrameAt, streamStartedAt) > 3500
      ) {
        triggerReconnect();
      }
    }, 1000);

    const onResume = () => {
      if (stopped || document.visibilityState !== "visible") return;
      if (performance.now() - lastFrameAt > 1500) {
        triggerReconnect();
      }
    };
    document.addEventListener("visibilitychange", onResume);
    window.addEventListener("pageshow", onResume);
    window.addEventListener("focus", onResume);

    const runStream = async () => {
      let attempt = 0;
      while (!stopped) {
        ac = new AbortController();
        streamStartedAt = performance.now();
        fastReconnect = false;
        try {
          const url = `${getDaemonBaseUrl()}/api/video/stream?camera=${camera}&format=raw&v=${streamNonce}&r=${attempt++}`;
          const res = await fetch(url, { signal: ac.signal, cache: "no-store" });
          if (!res.ok || !res.body) throw new Error(`HTTP ${res.status}`);
          const reader = res.body.getReader();
          const decoder = new TextDecoder("ascii");
          let buf = new Uint8Array(0);

          while (!stopped) {
            const { value, done } = await reader.read();
            if (done) break;
            if (!value || value.length === 0) continue;

            // Append chunk into rolling buffer (cap at 4 MB to avoid unbounded memory growth)
            const next = new Uint8Array(buf.length + value.length);
            next.set(buf, 0);
            next.set(value, buf.length);
            buf = next.length > 4 * 1024 * 1024 ? next.slice(next.length - 1024 * 1024) : next;

            // Extract all complete JPEG frames in buffer (latest wins if multiple arrived)
            while (buf.length > 4) {
              const hdrEnd = indexOfBytes(buf, HEADER_END, 0);
              if (hdrEnd === -1) {
                // Fallback: scan directly for raw SOI/EOI if headers not aligned yet
                const soi = indexOfBytes(buf, JPEG_SOI, 0);
                if (soi > 0) buf = buf.slice(soi);
                break;
              }
              const headerText = decoder.decode(buf.subarray(0, hdrEnd));
              const match = /content-length:\s*(\d+)/i.exec(headerText);
              const bodyStart = hdrEnd + 4;
              if (match) {
                const len = Number(match[1]);
                if (!Number.isFinite(len) || len <= 0 || len > 4 * 1024 * 1024) {
                  buf = buf.slice(bodyStart);
                  continue;
                }
                if (buf.length < bodyStart + len) break; // wait for rest of frame
                pendingJpeg = buf.slice(bodyStart, bodyStart + len);
                buf = buf.slice(bodyStart + len);
              } else {
                const eoi = indexOfBytes(buf, JPEG_EOI, bodyStart);
                if (eoi === -1) break;
                pendingJpeg = buf.slice(bodyStart, eoi + 2);
                buf = buf.slice(eoi + 2);
              }
            }

            if (pendingJpeg) void decodeNext();
          }
        } catch {
          if (stopped) break;
          await new Promise((r) => setTimeout(r, fastReconnect ? 120 : 600));
        }
      }
    };

    void runStream();

    return () => {
      stopped = true;
      redrawRef.current = null;
      window.clearInterval(fpsTimer);
      document.removeEventListener("visibilitychange", onResume);
      window.removeEventListener("pageshow", onResume);
      window.removeEventListener("focus", onResume);
      ro.disconnect();
      ac?.abort();
      if (lastSource) {
        lastSource.close?.();
        lastSource = null;
      }
    };
  }, [camera, streamNonce, useStream]);

  return (
    <div className="live-cam-root" role="img" aria-label={alt}>
      {snapshotUrl && (!useStream || !hasCanvasFrame) && (
        <img
          className={`live-cam-media ${fit === "cover" ? "cover" : "contain"}`}
          src={snapshotUrl}
          alt={alt}
          draggable={false}
          onLoad={(e) => {
            const w = e.currentTarget.naturalWidth;
            const h = e.currentTarget.naturalHeight;
            if (w && h) onFrameSize?.({ w, h });
          }}
        />
      )}
      {useStream && <canvas ref={canvasRef} className="live-cam-canvas" />}
    </div>
  );
};
