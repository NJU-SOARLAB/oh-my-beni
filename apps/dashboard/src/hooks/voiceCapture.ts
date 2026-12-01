// The same streaming converter runs inside the worklet and the legacy callback.
// An absolute input sample clock preserves fractional phase across render quanta.
function createFramer(rate: number) {
  const history = new Float32Array(32);
  const taps = new Float32Array(256 * 32);
  let frame = new Int16Array(320);
  let filled = 0,
    count = 0,
    next = 0;
  const step = rate / 16000;
  if (step !== 1) {
    const fc = Math.min(1, 1 / step) * 0.94;
    for (let phase = 0; phase < 256; phase++) {
      let sum = 0;
      for (let i = 0; i < 32; i++) {
        const t = i - 15 - phase / 256;
        const z = Math.PI * fc * t;
        const w = 0.42 - 0.5 * Math.cos((2 * Math.PI * i) / 31) + 0.08 * Math.cos((4 * Math.PI * i) / 31);
        const h = fc * w * (z === 0 ? 1 : Math.sin(z) / z);
        taps[32 * phase + i] = h;
        sum += h;
      }
      for (let i = 0; i < 32; i++) taps[32 * phase + i] /= sum;
    }
  }
  return function push(input: Float32Array, emit: (frame: Int16Array) => void) {
    for (const v of input) {
      history[count & 31] = v;
      while (Math.floor(next) === count) {
        let s = v;
        if (step !== 1) {
          s = 0;
          const row = 32 * Math.min(255, Math.floor(256 * (next - count)));
          for (let j = 0; j < 32; j++) s += taps[row + j] * history[(count - 31 + j) & 31];
        }
        frame[filled++] = Math.max(-32768, Math.min(32767, Math.round(s * 32768)));
        if (filled === 320) {
          emit(frame);
          frame = new Int16Array(320);
          filled = 0;
        }
        next += step;
      }
      count++;
    }
  };
}

export async function captureNode(
  ctx: AudioContext,
  callback: (pcm: Int16Array) => void,
  networkPort?: MessagePort,
): Promise<AudioNode> {
  if (ctx.audioWorklet && typeof AudioWorkletNode !== "undefined") {
    const code = `const createFramer = ${createFramer.toString()};
      class Capture extends AudioWorkletProcessor {
        constructor(){super();this.frames=createFramer(sampleRate);this.output=this.port;this.port.onmessage=e=>{this.output=e.data.port;};}
        process(inputs){const mono=inputs[0]?.[0];if(mono)this.frames(mono,f=>this.output.postMessage(f,[f.buffer]));return true;}
      }registerProcessor("beni-pcm16",Capture);`;
    const url = URL.createObjectURL(new Blob([code], { type: "application/javascript" }));
    try {
      await ctx.audioWorklet.addModule(url);
      const node = new AudioWorkletNode(ctx, "beni-pcm16");
      node.port.onmessage = (event: MessageEvent<Int16Array>) => callback(event.data);
      if (networkPort) node.port.postMessage({ port: networkPort }, [networkPort]);
      return node;
    } catch {
      /* Older WebKit and restrictive Blob policies use the same converter below. */
    } finally {
      URL.revokeObjectURL(url);
    }
  }
  const push = createFramer(ctx.sampleRate);
  const node = ctx.createScriptProcessor(1024, 1, 1);
  node.onaudioprocess = (event) => push(event.inputBuffer.getChannelData(0), callback);
  return node;
}
