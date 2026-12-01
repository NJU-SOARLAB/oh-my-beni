export function voiceConnection(
  url: string,
  hello: string,
  message: (event: Record<string, unknown>) => void,
  fallback: () => void,
) {
  let socket: WebSocket | null = null;
  let ready = false,
    closed = false,
    attempt = 0,
    seq = 0,
    n0 = 0,
    gap = false;
  let retry: ReturnType<typeof setTimeout> | undefined;
  let timeout: ReturnType<typeof setTimeout> | undefined;
  function connect() {
    if (closed) return;
    let ws: WebSocket;
    try {
      ws = new WebSocket(url);
    } catch {
      fallback();
      retry = globalThis.setTimeout(connect, [1000, 2000, 5000][Math.min(2, attempt++)]);
      return;
    }
    socket = ws;
    timeout = globalThis.setTimeout(() => ws.close(), 4000);
    ws.onopen = () => {
      ws.send(hello);
    };
    ws.onmessage = (event) => {
      if (closed || ws !== socket || typeof event.data !== "string") return;
      try {
        const data = JSON.parse(event.data);
        if (data.type === "ready") {
          globalThis.clearTimeout(timeout);
          ready = true;
          attempt = 0;
          seq = 0;
          n0 = 0;
          gap = false;
        }
        message(data);
      } catch {
        ws.close();
      }
    };
    ws.onerror = () => ws.close();
    ws.onclose = () => {
      globalThis.clearTimeout(timeout);
      if (closed || ws !== socket) return;
      ready = false;
      fallback();
      retry = globalThis.setTimeout(connect, [1000, 2000, 5000][Math.min(2, attempt++)]);
    };
  }
  connect();
  return {
    control(event: Record<string, unknown>) {
      if (ready && socket?.readyState === WebSocket.OPEN) socket.send(JSON.stringify(event));
    },
    send(pcm: Int16Array) {
      if (!ready || socket?.readyState !== WebSocket.OPEN) return false;
      const frameSeq = seq++,
        start = n0;
      n0 += 320;
      if (socket.bufferedAmount > 65536) {
        gap = true;
        return true;
      }
      const data = new ArrayBuffer(656),
        view = new DataView(data);
      view.setUint8(0, 0xb1);
      view.setUint8(1, 1);
      view.setUint16(2, Number(gap), true);
      gap = false;
      view.setUint32(4, frameSeq, true);
      view.setUint32(8, start, true);
      view.setUint32(12, performance.now(), true);
      for (let i = 0; i < 320; i++) view.setInt16(16 + i * 2, pcm[i], true);
      try {
        socket.send(data);
      } catch {
        socket.close();
        return false;
      }
      return true;
    },
    close() {
      closed = true;
      ready = false;
      globalThis.clearTimeout(retry);
      globalThis.clearTimeout(timeout);
      socket?.close();
    },
  };
}
