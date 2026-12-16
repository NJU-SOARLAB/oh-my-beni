import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { setImmediate } from "node:timers/promises";
import test from "node:test";
import { runInNewContext } from "node:vm";
import ts from "typescript";
import * as wakeWindow from "./wakeWindow.ts";

// Run the capture callbacks with deterministic microphone frames and daemon replies.
// Component rendering, device enumeration, and the auto-start timer are outside this test.
function setup() {
  const slots = [];
  let index = 0;
  const hooks = {
    useState(value) {
      const i = index++;
      if (!(i in slots)) slots[i] = value;
      return [slots[i], (next) => { slots[i] = next; }];
    },
    useRef(value) { return (slots[index++] ??= { current: value }); },
    useCallback(callback) { return callback; },
    useEffect() {},
    useLayoutEffect(effect) { effect(); },
  };
  const controls = [];
  const uploads = [];
  let clock = 10_000;
  let receiveEvent, loseSocket, receiveFrame;
  const track = {};
  const stream = { getAudioTracks: () => [track] };
  const socket = { control: (message) => controls.push(message) };
  const dependencies = {
    react: hooks,
    "./wakeWindow": wakeWindow,
    "../i18n": { t: (zh, en) => en, fmt: (zh, en) => en },
    "./audioInput": { openAudioInputStream: async () => ({ stream, track, label: "test microphone" }) },
    "./voiceCapture": { captureNode: async () => ({ connect() {} }) },
    "./wakeAcoustic": {
      loadWakeTemplates: () => [{ label: "Beni" }],
      matchWakeTemplate() { assert.fail("HTTP must verify the whole one-command recording"); },
    },
    "./voiceSocket": {
      voiceSocket: async (audio, hello, event, disconnect, frame) => {
        receiveEvent = event;
        loseSocket = disconnect;
        receiveFrame = frame;
        return socket;
      },
    },
    "../api": {
      uploadVoiceAudio: async (clip, options) => {
        uploads.push(options);
        return { ok: true, action: "woke_up", awake_secs: 30 };
      },
    },
  };
  class AudioContext {
    state = "running";
    createMediaStreamSource() { return { connect() {} }; }
    createGain() { return { gain: {}, connect() {} }; }
  }
  const module = { exports: {} };
  const source = readFileSync(new URL("./useHandsFreeVoice.ts", import.meta.url), "utf8");
  const { outputText } = ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  });
  runInNewContext(outputText, {
    exports: module.exports,
    require: (key) => dependencies[key] ?? {},
    window: { AudioContext, localStorage: { setItem() {} }, setTimeout: () => 1 },
    navigator: { mediaDevices: { getUserMedia() {} } },
    Date: { now: () => clock },
  });
  const omni = { wake_mode: "wake_word", wake_words: ["Beni"], awake_window_secs: 0, vad_silence_ms: 2000 };
  return {
    controls,
    uploads,
    render(speaking = false) {
      index = 0;
      return module.exports.useHandsFreeVoice({
        omni, role: "debug", connected: true, demoMode: false, beniSpeaking: speaking, notify() {},
      });
    },
    event(data) { receiveEvent(data); },
    fallback() { loseSocket(); },
    frame(elapsedMs, voiced) {
      clock += elapsedMs;
      receiveFrame(new Int16Array(320).fill(voiced ? 9500 : 0), false);
    },
  };
}

test("one-command WebSocket wake is confined to its recording, including across reconnects", async () => {
  const mic = setup();
  await mic.render().toggle();
  mic.event({ type: "ready", aec: "full_duplex" });
  mic.event({ type: "vad", event: "speech_start", utter_id: 1 });
  assert.equal(mic.render().phase, "checking_wake");
  mic.event({ type: "kws_wake", utter_id: 1, keyword: "Beni", awake_secs: 0 });
  assert.equal(mic.render().phase, "capturing");
  mic.event({ type: "vad", event: "speech_end", utter_id: 1 });
  mic.event({ type: "result", action: "woke_up", utter_id: 1, awake_secs: 30 });
  assert.equal(mic.render().phase, "standby");
  mic.render(true);
  mic.render(false);
  mic.fallback();
  mic.event({ type: "ready", aec: "full_duplex" });
  assert.equal(mic.render().awakeRemainingSec, 0);
  assert.equal(mic.controls.some((message) => message.type === "awake_window"), false);
  mic.event({ type: "vad", event: "speech_start", utter_id: 2 });
  assert.equal(mic.render().phase, "checking_wake");
});

test("HTTP fallback measures silence from the last speech and never grants the next clip wake", async () => {
  const mic = setup();
  await mic.render().toggle();
  mic.frame(20, true);
  mic.frame(1900, false);
  mic.frame(20, true);
  mic.frame(1999, false);
  assert.equal(mic.uploads.length, 0);
  mic.frame(1, false);
  await setImmediate();
  assert.equal(mic.uploads.length, 1);
  assert.equal(mic.uploads[0].awake, undefined);
  assert.equal(mic.render().phase, "standby");
  mic.frame(20, true);
  mic.frame(2000, false);
  await setImmediate();
  assert.equal(mic.uploads.length, 2);
  assert.equal(mic.uploads[1].awake, undefined);
});

test("HTTP fallback never submits a partial command while speech continues", async () => {
  const mic = setup();
  await mic.render().toggle();
  mic.frame(20, true);
  mic.frame(15_000, true);
  assert.equal(mic.uploads.length, 0);
  mic.frame(2000, false);
  await setImmediate();
  assert.equal(mic.uploads.length, 1);
  mic.frame(20, true);
  mic.frame(120_000, true);
  mic.frame(2000, false);
  await setImmediate();
  assert.equal(mic.uploads.length, 1);
  assert.equal(mic.render().phase, "standby");
});
