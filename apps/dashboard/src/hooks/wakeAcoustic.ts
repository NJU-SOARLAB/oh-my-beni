/**
 * Lightweight browser-local acoustic wake-word template matcher (zero external dependencies).
 *
 * Extracts a compact, L2-normalized 12-band log-energy spectral envelope over 16 kHz mono PCM
 * using Goertzel resonators spanning human voice formants (220 Hz .. 5400 Hz), trims leading/trailing
 * silence, and scores incoming short speech segments against user-recorded wake-word samples using
 * banded Dynamic Time Warping (DTW) cosine similarity (< 2 ms CPU per utterance).
 */

const STORAGE_KEY = "ohmybeni_wake_templates_v1";
const SAMPLE_RATE = 16_000;
const WIN_SAMPLES = 400; // 25 ms
const HOP_SAMPLES = 240; // 15 ms
const BAND_FREQS_HZ = [220, 320, 450, 620, 850, 1150, 1550, 2050, 2650, 3400, 4300, 5400];
const BAND_COEFFS = BAND_FREQS_HZ.map((f) => 2 * Math.cos((2 * Math.PI * f) / SAMPLE_RATE));
const HANN_WIN = (() => {
  const w = new Float32Array(WIN_SAMPLES);
  for (let i = 0; i < WIN_SAMPLES; i++) {
    w[i] = 0.5 * (1 - Math.cos((2 * Math.PI * i) / (WIN_SAMPLES - 1)));
  }
  return w;
})();

export interface WakeAcousticTemplate {
  id: string;
  label: string;
  durationMs: number;
  peakRms: number;
  frames: number[][];
  createdAt: number;
}

export function loadWakeTemplates(): WakeAcousticTemplate[] {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter(
      (t): t is WakeAcousticTemplate =>
        Boolean(t && typeof t.id === "string" && Array.isArray(t.frames) && t.frames.length >= 6),
    );
  } catch {
    return [];
  }
}

export function saveWakeTemplates(list: WakeAcousticTemplate[]): void {
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(list.slice(-6)));
  } catch {
    // ignore storage quota errors
  }
}

/** Extract trimmed, L2-normalized 12-band log-spectral frames from 16 kHz Int16 PCM. */
export function extractAcousticFrames(pcm: Int16Array): {
  frames: number[][];
  durationMs: number;
  peakRms: number;
} {
  if (pcm.length < WIN_SAMPLES * 3) {
    return { frames: [], durationMs: 0, peakRms: 0 };
  }

  // Convert to float + simple pre-emphasis (y[n] = x[n] - 0.95*x[n-1]) for crisp consonant formants
  const samples = new Float32Array(pcm.length);
  let prev = 0;
  for (let i = 0; i < pcm.length; i++) {
    const cur = pcm[i] / 32768;
    samples[i] = cur - 0.95 * prev;
    prev = cur;
  }

  const rawFrames: Array<{ vec: number[]; rms: number }> = [];
  let peakRms = 0;

  for (let start = 0; start + WIN_SAMPLES <= samples.length; start += HOP_SAMPLES) {
    let sumSq = 0;
    for (let i = 0; i < WIN_SAMPLES; i++) {
      const s = pcm[start + i] / 32768;
      sumSq += s * s;
    }
    const rms = Math.sqrt(sumSq / WIN_SAMPLES);
    if (rms > peakRms) peakRms = rms;

    const vec = new Array<number>(BAND_COEFFS.length);
    let normSq = 0;
    for (let b = 0; b < BAND_COEFFS.length; b++) {
      const coeff = BAND_COEFFS[b];
      let s0 = 0;
      let s1 = 0;
      let s2 = 0;
      for (let i = 0; i < WIN_SAMPLES; i++) {
        s0 = samples[start + i] * HANN_WIN[i] + coeff * s1 - s2;
        s2 = s1;
        s1 = s0;
      }
      const power = Math.max(1e-10, s1 * s1 + s2 * s2 - coeff * s1 * s2);
      const logE = Math.log1p(power * 8);
      vec[b] = logE;
      normSq += logE * logE;
    }

    // Subtract per-frame mean (cepstral-like channel invariance) & L2 normalize
    let mean = 0;
    for (let b = 0; b < vec.length; b++) mean += vec[b];
    mean /= vec.length;
    normSq = 0;
    for (let b = 0; b < vec.length; b++) {
      vec[b] -= mean;
      normSq += vec[b] * vec[b];
    }
    const norm = Math.sqrt(normSq) || 1;
    for (let b = 0; b < vec.length; b++) {
      vec[b] = Math.round((vec[b] / norm) * 1000) / 1000;
    }
    rawFrames.push({ vec, rms });
  }

  if (rawFrames.length < 6 || peakRms < 0.004) {
    return { frames: [], durationMs: 0, peakRms };
  }

  // Trim leading and trailing silence relative to utterance peak
  const trimThresh = Math.max(0.004, peakRms * 0.16);
  let lo = 0;
  let hi = rawFrames.length - 1;
  while (lo < hi && rawFrames[lo].rms < trimThresh) lo++;
  while (hi > lo && rawFrames[hi].rms < trimThresh) hi--;
  lo = Math.max(0, lo - 2);
  hi = Math.min(rawFrames.length - 1, hi + 2);

  let trimmed = rawFrames.slice(lo, hi + 1).map((f) => f.vec);
  const durationMs = Math.round((trimmed.length * HOP_SAMPLES * 1000) / SAMPLE_RATE);

  // Downsample uniformly to at most 48 frames so DTW runs in < 1.5 ms
  if (trimmed.length > 48) {
    const out: number[][] = [];
    for (let i = 0; i < 48; i++) {
      const idx = Math.min(trimmed.length - 1, Math.floor((i * trimmed.length) / 48));
      out.push(trimmed[idx]);
    }
    trimmed = out;
  }

  return { frames: trimmed, durationMs, peakRms };
}

function frameCosineDist(a: number[], b: number[]): number {
  let dot = 0;
  for (let i = 0; i < a.length; i++) dot += a[i] * b[i];
  return Math.max(0, 1 - dot);
}

/** Banded DTW similarity in [0, 1] (higher = closer acoustic match). */
function dtwSimilarity(a: number[][], b: number[][]): number {
  const n = a.length;
  const m = b.length;
  if (n < 6 || m < 6) return 0;
  const band = Math.max(8, Math.abs(n - m) + Math.ceil(Math.max(n, m) * 0.35));
  const INF = 1e9;
  let prev = new Float32Array(m + 1).fill(INF);
  let curr = new Float32Array(m + 1).fill(INF);
  prev[0] = 0;

  for (let i = 1; i <= n; i++) {
    curr.fill(INF);
    const jStart = Math.max(1, i - band);
    const jEnd = Math.min(m, i + band);
    for (let j = jStart; j <= jEnd; j++) {
      const cost = frameCosineDist(a[i - 1], b[j - 1]);
      const bestPrev = Math.min(prev[j], curr[j - 1], prev[j - 1]);
      curr[j] = cost + bestPrev;
    }
    const tmp = prev;
    prev = curr;
    curr = tmp;
  }

  const avgDist = prev[m] / (n + m);
  // Convert normalized path distance into intuitive 0..1 similarity
  return Math.max(0, Math.min(1, 1 - avgDist * 2));
}

export function matchWakeTemplate(
  pcm16k: Int16Array,
  templates: WakeAcousticTemplate[],
  threshold = 0.84,
): { matched: boolean; score: number; template?: WakeAcousticTemplate } {
  if (templates.length === 0) return { matched: false, score: 0 };
  const probe = extractAcousticFrames(pcm16k);
  // Only short standalone wake-word utterances match local template directly;
  // longer utterances with trailing commands fall through to ASR wake+command splitting!
  if (probe.frames.length < 6 || probe.durationMs < 200 || probe.durationMs > 2200) {
    return { matched: false, score: 0 };
  }

  let bestScore = 0;
  let bestTpl: WakeAcousticTemplate | undefined;
  for (const tpl of templates) {
    if (tpl.durationMs <= 0) continue;
    const ratio = probe.durationMs / tpl.durationMs;
    if (ratio < 0.5 || ratio > 1.85) continue;
    const score = dtwSimilarity(probe.frames, tpl.frames);
    if (score > bestScore) {
      bestScore = score;
      bestTpl = tpl;
    }
  }
  return {
    matched: bestScore >= threshold && Boolean(bestTpl),
    score: bestScore,
    template: bestTpl,
  };
}

/** Record a single 16 kHz mono Int16 PCM wake-word clip (up to `maxMs`, auto-stops after trailing silence). */
export async function recordWakeSamplePcm16k(opts: {
  maxMs?: number;
  onLevel?: (level: number) => void;
} = {}): Promise<{ pcm16k: Int16Array; durationMs: number }> {
  const maxMs = opts.maxMs ?? 2400;
  const stream = await navigator.mediaDevices.getUserMedia({
    audio: {
      echoCancellation: true,
      noiseSuppression: true,
      autoGainControl: true,
      channelCount: 1,
    },
  });
  const AudioCtx =
    window.AudioContext ||
    (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext;
  const ctx = new AudioCtx();
  if (ctx.state === "suspended") await ctx.resume();
  const source = ctx.createMediaStreamSource(stream);
  const proc = ctx.createScriptProcessor(2048, 1, 1);
  const silentGain = ctx.createGain();
  silentGain.gain.value = 0;

  const chunks: Int16Array[] = [];
  const startedAt = Date.now();
  let heardVoice = false;
  let lastVoiceAt = startedAt;

  return await new Promise<{ pcm16k: Int16Array; durationMs: number }>((resolve) => {
    let finished = false;
    const finish = () => {
      if (finished) return;
      finished = true;
      try {
        proc.disconnect();
      } catch {
        // ignore
      }
      stream.getTracks().forEach((t) => t.stop());
      void ctx.close().catch(() => {});
      let total = 0;
      for (const c of chunks) total += c.length;
      const merged = new Int16Array(total);
      let off = 0;
      for (const c of chunks) {
        merged.set(c, off);
        off += c.length;
      }
      resolve({ pcm16k: merged, durationMs: Math.round((merged.length * 1000) / SAMPLE_RATE) });
    };

    const ratio = ctx.sampleRate / SAMPLE_RATE;
    proc.onaudioprocess = (ev) => {
      if (finished) return;
      const inp = ev.inputBuffer.getChannelData(0);
      let sumSq = 0;
      for (let i = 0; i < inp.length; i++) sumSq += inp[i] * inp[i];
      const rms = Math.sqrt(sumSq / inp.length);
      opts.onLevel?.(Math.min(1, rms * 14));

      const outLen = Math.max(1, Math.floor(inp.length / ratio));
      const out = new Int16Array(outLen);
      let pos = 0;
      for (let i = 0; i < outLen; i++) {
        const nextPos = Math.min(inp.length, Math.round((i + 1) * ratio));
        let sum = 0;
        let cnt = 0;
        for (let j = pos; j < nextPos; j++) {
          sum += inp[j];
          cnt++;
        }
        const s = Math.max(-1, Math.min(1, cnt > 0 ? sum / cnt : 0));
        out[i] = s < 0 ? Math.round(s * 32768) : Math.round(s * 32767);
        pos = nextPos;
      }
      chunks.push(out);

      const now = Date.now();
      if (rms >= 0.01) {
        heardVoice = true;
        lastVoiceAt = now;
      }
      if ((heardVoice && now - lastVoiceAt >= 650 && now - startedAt >= 750) || now - startedAt >= maxMs) {
        finish();
      }
    };

    source.connect(proc);
    proc.connect(silentGain);
    silentGain.connect(ctx.destination);
    window.setTimeout(finish, maxMs + 150);
  });
}
