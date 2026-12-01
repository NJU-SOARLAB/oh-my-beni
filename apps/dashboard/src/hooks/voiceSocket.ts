import { getDaemonWsUrl, type WakeMode, type UiRole } from "../api";
import { voiceConnection } from "./voiceConnection";

export async function voiceSocket(
  track: MediaStreamTrack,
  context: () => { mode: WakeMode; role: UiRole; local_templates: boolean },
  message: (event: Record<string, unknown>) => void,
  fallback: () => void,
  onFrame: (pcm: Int16Array, streamed: boolean) => void,
) {
  const { echoCancellation, noiseSuppression, autoGainControl } = track.getSettings();
  const hello = JSON.stringify({
    type: "hello",
    v: 1,
    sample_rate: 16000,
    frame_samples: 320,
    capture: { echoCancellation, noiseSuppression, autoGainControl, deviceLabel: track.label },
    ...context(),
    tz: Intl.DateTimeFormat().resolvedOptions().timeZone,
  });
  const url = getDaemonWsUrl() + "/voice";
  let worker: Worker | undefined;
  try {
    worker = new Worker(new URL("./voiceTransport.worker.ts", import.meta.url), { type: "module" });
  } catch {
    /* Browsers without workers can still stream from the capture callback. */
  }
  if (worker) {
    const instance = worker;
    const booted = await new Promise<boolean>((resolve) => {
      const timer = window.setTimeout(() => resolve(false), 1200);
      instance.onmessage = ({ data }) => {
        if (data.booted) {
          window.clearTimeout(timer);
          resolve(true);
        }
      };
      instance.onerror = () => {
        window.clearTimeout(timer);
        resolve(false);
      };
    });
    if (!booted) {
      instance.terminate();
      worker = undefined;
    }
  }
  if (!worker) {
    const socket = voiceConnection(url, hello, message, fallback);
    return {
      port: undefined,
      control: socket.control,
      accept: (pcm: Int16Array) => onFrame(pcm, socket.send(pcm)),
      close: socket.close,
    };
  }
  const channel = new MessageChannel();
  worker.onmessage = ({ data }) => {
    if (data.pcm) onFrame(data.pcm, data.streamed);
    else if (data.event) message(data.event);
    else fallback();
  };
  worker.postMessage({ url, hello, port: channel.port1 }, [channel.port1]);
  const active = worker;
  return {
    port: channel.port2,
    control: (event: Record<string, unknown>) => active.postMessage({ control: event }),
    accept: (pcm: Int16Array) => active.postMessage({ pcm }, [pcm.buffer as ArrayBuffer]),
    close: () => {
      channel.port2.close();
      active.terminate();
    },
  };
}
