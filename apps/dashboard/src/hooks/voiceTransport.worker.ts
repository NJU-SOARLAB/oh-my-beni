import { voiceConnection } from "./voiceConnection";

let connection: ReturnType<typeof voiceConnection>;
function frame(pcm: Int16Array) {
  const streamed = connection.send(pcm);
  self.postMessage({ pcm, streamed }, { transfer: [pcm.buffer as ArrayBuffer] });
}
self.onmessage = ({ data }) => {
  if (data.control) {
    connection.control(data.control);
    return;
  }
  if (data.pcm) {
    frame(data.pcm);
    return;
  }
  connection = voiceConnection(
    data.url,
    data.hello,
    (event) => self.postMessage({ event }),
    () => self.postMessage({ fallback: true }),
  );
  const port: MessagePort = data.port;
  port.onmessage = (e) => frame(e.data);
};

self.postMessage({ booted: true });
