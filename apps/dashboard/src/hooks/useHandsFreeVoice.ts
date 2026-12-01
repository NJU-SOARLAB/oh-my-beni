import { captureNode } from "./voiceCapture";
import { voiceSocket } from "./voiceSocket";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  triggerLocalWake,
  uploadVoiceAudio,
  type AecTelemetry,
  type VoiceAudioUploadResult,
  type OmniPublicStatus,
  type UiRole,
  type WakeMode,
} from "../api";
import { loadWakeTemplates, matchWakeTemplate } from "./wakeAcoustic";

export type HandsFreePhase = "off" | "standby" | "awake" | "capturing" | "processing" | "muted_echo";

export interface HandsFreeVoiceState {
  enabled: boolean;
  awaitingGesture: boolean;
  phase: HandsFreePhase;
  level: number;
  awakeRemainingSec: number;
  aecTelemetry: AecTelemetry | null;
  lastTranscript: string;
  lastAction: string;
  toggle: () => Promise<void>;
  stop: () => void;
}

const HF_PREF_KEY = "ohmybeni.handsfree.enabled";

function readHandsFreePref(): boolean {
  try {
    return window.localStorage.getItem(HF_PREF_KEY) !== "0";
  } catch {
    return true;
  }
}

function writeHandsFreePref(on: boolean): void {
  try {
    window.localStorage.setItem(HF_PREF_KEY, on ? "1" : "0");
  } catch {
    // ignore storage errors
  }
}

const TARGET_RATE = 16_000;
const MIN_SPEECH_MS = 200;
const MAX_SPEECH_MS = 14_000;
const PRE_ROLL_CHUNKS = 21; // 420 ms at 20 ms per frame
const ECHO_GUARD_TAIL_MS = 850; // Covers Beni's onboard speaker buffer + room reverb without sluggish mute

function concatInt16(chunks: Int16Array[]): ArrayBuffer {
  let total = 0;
  for (const c of chunks) total += c.length;
  const merged = new Int16Array(total);
  let offset = 0;
  for (const c of chunks) {
    merged.set(c, offset);
    offset += c.length;
  }
  return merged.buffer;
}

/**
 * Always-on Hands-Free Voice Listener (Web Audio 16 kHz PCM + Energy VAD + Wake-Word Window + Echo Suppression).
 * Lives at App root so hands-free listening stays active whether viewing the main page or standalone Agent page.
 */
export function useHandsFreeVoice(opts: {
  omni: OmniPublicStatus | null;
  role: UiRole;
  demoMode: boolean;
  beniSpeaking: boolean;
  notify: (msg: string) => void;
}): HandsFreeVoiceState {
  const [enabled, setEnabled] = useState(false);
  const [awaitingGesture, setAwaitingGesture] = useState(false);
  const [phase, setPhase] = useState<HandsFreePhase>("off");
  const [level, setLevel] = useState(0);
  const [awakeRemainingSec, setAwakeRemainingSec] = useState(0);
  const [lastTranscript, setLastTranscript] = useState("");
  const [lastAction, setLastAction] = useState("");

  const enabledRef = useRef(false);
  const awaitingGestureRef = useRef(false);
  const gestureCleanupRef = useRef<(() => void) | null>(null);
  const autoStartDoneRef = useRef(false);
  const omniRef = useRef(opts.omni);
  omniRef.current = opts.omni;
  const roleRef = useRef(opts.role);
  roleRef.current = opts.role;
  const notifyRef = useRef(opts.notify);
  notifyRef.current = opts.notify;

  const speakingRef = useRef(opts.beniSpeaking);
  const lastSpeakingAtRef = useRef(0);
  const awakeUntilRef = useRef(0);
  if (opts.beniSpeaking) {
    const now = Date.now();
    lastSpeakingAtRef.current = now;
    if (enabledRef.current) {
      const secs = omniRef.current?.awake_window_secs ?? 15;
      awakeUntilRef.current = Math.max(awakeUntilRef.current, now + ECHO_GUARD_TAIL_MS + secs * 1000);
    }
  }
  speakingRef.current = opts.beniSpeaking;

  // Refresh a full follow-up awake window whenever Beni speaks and right as Beni finishes speaking,
  // so the user can reply directly without repeating "Hi Beni".
  const prevSpeakingRef = useRef(opts.beniSpeaking);
  useEffect(() => {
    const wasSpeaking = prevSpeakingRef.current;
    prevSpeakingRef.current = opts.beniSpeaking;
    if (!enabled) return;
    if (opts.beniSpeaking || (wasSpeaking && !opts.beniSpeaking)) {
      const now = Date.now();
      lastSpeakingAtRef.current = now;
      const secs = omniRef.current?.awake_window_secs ?? 15;
      awakeUntilRef.current = Math.max(awakeUntilRef.current, now + ECHO_GUARD_TAIL_MS + secs * 1000);
      setAwakeRemainingSec(Math.max(1, Math.ceil((awakeUntilRef.current - now) / 1000)));
    }
  }, [opts.beniSpeaking, enabled]);

  const processingRef = useRef(false);
  const queueRef = useRef<Int16Array[][]>([]);

  const audioCtxRef = useRef<AudioContext | null>(null);
  const streamRef = useRef<MediaStream | null>(null);
  const procRef = useRef<AudioNode | null>(null);
  const socketRef = useRef<Awaited<ReturnType<typeof voiceSocket>> | null>(null);
  const remoteMode = useRef("");
  const [aecTelemetry, setAecTelemetry] = useState<AecTelemetry | null>(null);
  const sessionId = useRef(0);

  // VAD buffers
  const preRollRef = useRef<Int16Array[]>([]);
  const speechBufRef = useRef<Int16Array[]>([]);
  const inSpeechRef = useRef(false);
  const speechStartMsRef = useRef(0);
  const lastVoiceMsRef = useRef(0);

  // Countdown tick for active awake window
  useEffect(() => {
    if (!enabled) {
      setAwakeRemainingSec(0);
      return;
    }
    const timer = window.setInterval(() => {
      const now = Date.now();
      const mode: WakeMode = omniRef.current?.wake_mode ?? "wake_word";
      const inSpeakingOrTail = speakingRef.current || now - lastSpeakingAtRef.current < ECHO_GUARD_TAIL_MS;
      if (inSpeakingOrTail) {
        const secs = omniRef.current?.awake_window_secs ?? 15;
        awakeUntilRef.current = Math.max(awakeUntilRef.current, now + ECHO_GUARD_TAIL_MS + secs * 1000);
      }
      const rem = Math.max(0, Math.ceil((awakeUntilRef.current - now) / 1000));
      setAwakeRemainingSec(rem);
      const muteEcho =
        (remoteMode.current === "half_duplex" ||
          (!remoteMode.current && (omniRef.current?.mute_while_speaking ?? true))) &&
        inSpeakingOrTail;
      if (!inSpeechRef.current && !processingRef.current) {
        if (muteEcho) setPhase("muted_echo");
        else if (mode === "continuous" || rem > 0) setPhase("awake");
        else setPhase("standby");
      }
    }, 250);
    return () => window.clearInterval(timer);
  }, [enabled]);

  const stop = useCallback(() => {
    sessionId.current++;
    gestureCleanupRef.current?.();
    gestureCleanupRef.current = null;
    awaitingGestureRef.current = false;
    setAwaitingGesture(false);
    socketRef.current?.close();
    socketRef.current = null;
    remoteMode.current = "";
    setAecTelemetry(null);
    enabledRef.current = false;
    setEnabled(false);
    setPhase("off");
    setLevel(0);
    awakeUntilRef.current = 0;
    setAwakeRemainingSec(0);
    inSpeechRef.current = false;
    preRollRef.current = [];
    speechBufRef.current = [];
    queueRef.current = [];
    processingRef.current = false;

    try {
      procRef.current?.disconnect();
    } catch {
      // ignore
    }
    procRef.current = null;
    if (streamRef.current) {
      streamRef.current.getTracks().forEach((t) => t.stop());
      streamRef.current = null;
    }
    if (audioCtxRef.current) {
      audioCtxRef.current.onstatechange = null;
      void audioCtxRef.current.close().catch(() => {});
      audioCtxRef.current = null;
    }
  }, []);

  useEffect(
    () => () => {
      autoStartDoneRef.current = false;
      stop();
    },
    [stop],
  );

  const handleResult = useCallback((res: VoiceAudioUploadResult) => {
    if (res.transcript) setLastTranscript(res.transcript);
    setLastAction(res.action ?? "");

    if (res.action === "fast_stop") {
      awakeUntilRef.current = 0;
      lastSpeakingAtRef.current = 0;
      queueRef.current = [];
      notifyRef.current(`语音快停已触发：「${res.transcript}」`);
    } else if (res.action === "woke_up") {
      const secs = res.awake_secs ?? omniRef.current?.awake_window_secs ?? 15;
      awakeUntilRef.current = Date.now() + secs * 1000;
      setAwakeRemainingSec(secs);
      notifyRef.current(`Beni（班尼）已唤醒！${secs} 秒内可直接说指令`);
    } else if (res.action === "dispatched") {
      const secs = res.awake_secs ?? omniRef.current?.awake_window_secs ?? 15;
      awakeUntilRef.current = Date.now() + secs * 1000;
      setAwakeRemainingSec(secs);
      if (res.delegated_task) {
        notifyRef.current(`前台已回应，已派发 DeepSeek 执行：「${res.delegated_task}」`);
      } else if (res.layered_ack) {
        notifyRef.current(`前台秒回：「${res.layered_ack}」`);
      } else {
        notifyRef.current(`语音指令已送达：「${res.command || res.transcript}」`);
      }
    }
  }, []);

  const processOneUtterance = useCallback(
    async (chunks: Int16Array[]) => {
      if (!enabledRef.current) return;
      setPhase("processing");

      const mode: WakeMode = omniRef.current?.wake_mode ?? "wake_word";
      const effectiveMode: WakeMode = mode === "manual" ? "wake_word" : mode;
      const isAwake = effectiveMode === "continuous" || Date.now() < awakeUntilRef.current;

      try {
        const pcmBuf = concatInt16(chunks);

        // Fast-path (<20ms): when waiting in wake_word standby and user has recorded personal wake-word
        // voice samples, match locally via DTW acoustic envelope before hitting cloud ASR!
        if (effectiveMode === "wake_word" && !isAwake) {
          const templates = loadWakeTemplates();
          if (templates.length > 0) {
            const hit = matchWakeTemplate(new Int16Array(pcmBuf), templates);
            if (hit.matched && hit.template) {
              const w = await triggerLocalWake(
                { label: hit.template.label, score: hit.score },
                roleRef.current,
              );
              if (!enabledRef.current) return;
              const secs = w.awake_secs ?? omniRef.current?.awake_window_secs ?? 15;
              awakeUntilRef.current = Date.now() + secs * 1000;
              setAwakeRemainingSec(secs);
              setLastTranscript(`${hit.template.label} (${Math.round(hit.score * 100)}%)`);
              setLastAction("woke_up");
              notifyRef.current(`声学模板已唤醒「${hit.template.label}」！${secs} 秒内直接说指令`);
              return;
            }
          }
        }

        const res = await uploadVoiceAudio(pcmBuf, {
          dispatchToDsh: true,
          role: roleRef.current,
          mode: effectiveMode,
          awake: isAwake,
          contentType: "audio/pcm",
        });
        if (!enabledRef.current) return;
        handleResult(res);
        // `ignored_no_wake` stays quietly in standby without distracting toast spam
      } catch (e) {
        const msg = (e as Error).message;
        // Ignore silent/too-short noise errors quietly
        if (!/太短|未识别到有效语音/.test(msg)) {
          notifyRef.current(`免提语音识别提示: ${msg}`);
        }
      }
    },
    [handleResult],
  );

  const flushUtterance = useCallback(
    async (chunks: Int16Array[]) => {
      if (!enabledRef.current) return;
      // Queue captured utterances so speech immediately following "Hi Beni" is NEVER dropped
      // while the wake word is still uploading/transcribing!
      if (queueRef.current.length >= 2) {
        queueRef.current.shift();
      }
      queueRef.current.push(chunks);
      if (processingRef.current) return;

      processingRef.current = true;
      try {
        while (enabledRef.current && queueRef.current.length > 0) {
          const next = queueRef.current.shift();
          if (next) {
            await processOneUtterance(next);
          }
        }
      } finally {
        processingRef.current = false;
        if (enabledRef.current && !inSpeechRef.current) {
          const mode: WakeMode = omniRef.current?.wake_mode ?? "wake_word";
          const effectiveMode: WakeMode = mode === "manual" ? "wake_word" : mode;
          const rem = Math.max(0, Math.ceil((awakeUntilRef.current - Date.now()) / 1000));
          setPhase(effectiveMode === "continuous" || rem > 0 ? "awake" : "standby");
        }
      }
    },
    [processOneUtterance],
  );

  const start = useCallback(
    async (startOpts?: { silent?: boolean }) => {
      const silent = Boolean(startOpts?.silent);
      if (opts.demoMode) {
        if (!silent) {
          notifyRef.current("浏览器仿真模式不支持免提实时语音，请连接本机 beni-daemon");
        }
        return;
      }
      if (!navigator.mediaDevices?.getUserMedia) {
        if (!silent) {
          notifyRef.current("当前浏览器不支持麦克风音频采集");
        }
        return;
      }
      const id = ++sessionId.current;
      try {
        const browserProcessing = omniRef.current?.barge_in_mode === "off";
        const stream = await navigator.mediaDevices.getUserMedia({
          audio: {
            echoCancellation: browserProcessing,
            noiseSuppression: browserProcessing,
            autoGainControl: browserProcessing,
            channelCount: 1,
          },
        });
        const AudioCtx =
          window.AudioContext ||
          (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext;
        if (sessionId.current !== id) {
          stream.getTracks().forEach((t) => t.stop());
          return;
        }
        streamRef.current = stream;
        let ctx: AudioContext;
        try {
          ctx = new AudioCtx({ sampleRate: TARGET_RATE, latencyHint: "interactive" });
        } catch {
          ctx = new AudioCtx();
        }
        audioCtxRef.current = ctx;
        if (ctx.state === "suspended") {
          // Do not hang forever when auto-starting before the first user gesture
          await Promise.race([
            ctx.resume().catch(() => {}),
            new Promise<void>((resolve) => window.setTimeout(resolve, 250)),
          ]);
        }
        if (sessionId.current !== id) return;

        const clearGestureWait = () => {
          gestureCleanupRef.current?.();
          gestureCleanupRef.current = null;
          awaitingGestureRef.current = false;
          setAwaitingGesture(false);
        };
        ctx.onstatechange = () => {
          if (sessionId.current === id && ctx.state === "running") {
            clearGestureWait();
          }
        };
        if (ctx.state === "suspended") {
          awaitingGestureRef.current = true;
          setAwaitingGesture(true);
          const unlockOnGesture = () => {
            if (sessionId.current !== id) return;
            void ctx.resume().then(() => {
              if (sessionId.current === id && ctx.state === "running") {
                clearGestureWait();
              }
            }).catch(() => {});
          };
          window.addEventListener("pointerdown", unlockOnGesture, { capture: true, passive: true });
          window.addEventListener("keydown", unlockOnGesture, { capture: true, passive: true });
          gestureCleanupRef.current = () => {
            window.removeEventListener("pointerdown", unlockOnGesture, { capture: true });
            window.removeEventListener("keydown", unlockOnGesture, { capture: true });
          };
        } else {
          clearGestureWait();
        }

        const source = ctx.createMediaStreamSource(stream);
        enabledRef.current = true;
        setEnabled(true);
        const initMode = omniRef.current?.wake_mode ?? "wake_word";
        setPhase(initMode === "continuous" ? "awake" : "standby");

      let lastUiMeterMs = 0;
      let noiseFloor = 0.004;

      const templates = loadWakeTemplates();
      let templateFrames: Int16Array[] = [];
      let localUtterance = false;
      const completedTemplates = new Map<number, Int16Array[]>();
      const resetCapture = () => {
        inSpeechRef.current = false;
        localUtterance = false;
        templateFrames = [];
        completedTemplates.clear();
        speechBufRef.current = [];
        preRollRef.current = [];
      };
      const socket = await voiceSocket(
        stream.getAudioTracks()[0],
        () => ({
          mode: omniRef.current?.wake_mode === "continuous" ? "continuous" : "wake_word",
          role: roleRef.current,
          local_templates: templates.length > 0,
        }),
        (event) => {
          if (sessionId.current !== id) return;
          switch (event.type) {
            case "ready":
            case "mode":
              remoteMode.current = String(event.aec);
              resetCapture();
              socketRef.current?.control({
                type: "awake_window",
                remaining_ms: Math.max(0, awakeUntilRef.current - Date.now()),
              });
              break;
            case "check_template": {
              const frames = completedTemplates.get(Number(event.utter_id));
              const hit = frames && matchWakeTemplate(new Int16Array(concatInt16(frames)), templates);
              socketRef.current?.control({
                type: "template_result",
                utter_id: event.utter_id,
                label: hit?.matched ? hit.template?.label : null,
              });
              completedTemplates.delete(Number(event.utter_id));
              break;
            }
            case "telemetry":
              setAecTelemetry(event as unknown as AecTelemetry);
              break;
            case "vad":
              inSpeechRef.current = event.event === "speech_start";
              localUtterance = inSpeechRef.current;
              if (!localUtterance && templates.length && !event.discarded) {
                completedTemplates.set(Number(event.utter_id), templateFrames);
                templateFrames = [];
                if (completedTemplates.size > 4)
                  completedTemplates.delete(completedTemplates.keys().next().value!);
              }
              processingRef.current = !inSpeechRef.current && !event.discarded;
              setPhase(inSpeechRef.current ? "capturing" : processingRef.current ? "processing" : "standby");
              break;
            case "barge_in":
              if (!event.shadow) {
                setLastAction("barge_in");
                setPhase("capturing");
              }
              break;
            case "result":
              processingRef.current = false;
              completedTemplates.delete(Number(event.utter_id));
              if (event.ok === false) notifyRef.current(String(event.error));
              else handleResult(event as unknown as VoiceAudioUploadResult);
              break;
          }
        },
        () => {
          if (remoteMode.current) {
            resetCapture();
            processingRef.current = false;
          }
          remoteMode.current = "";
          setAecTelemetry(null);
        },
        onFrame,
      );
      function onFrame(pcm16: Int16Array, streamed: boolean) {
        if (sessionId.current !== id || !enabledRef.current) return;
        const input = pcm16;
        let sumSq = 0;
        let peak = 0;
        for (let i = 0; i < input.length; i++) {
          const v = input[i] / 32768;
          sumSq += v * v;
          const a = Math.abs(v);
          if (a > peak) peak = a;
        }
        const rms = Math.sqrt(sumSq / input.length);
        // Hybrid RMS + transient peak energy catches crisp short wake words ("Hi Beni" / "Hey Beni") reliably
        const energy = Math.max(rms, peak * 0.25);

        const now = Date.now();
        if (now - lastUiMeterMs > 75) {
          lastUiMeterMs = now;
          setLevel(Math.min(1, energy * 14));
        }

        if (streamed) {
          if (templates.length) {
            templateFrames.push(pcm16);
            if (templateFrames.length > (localUtterance ? 720 : 21)) templateFrames.shift();
          }
          return;
        }

        // Suppress echo while Beni's speaker is talking so Beni never triggers itself!
        const muteEcho =
          (omniRef.current?.mute_while_speaking ?? true) &&
          (speakingRef.current || now - lastSpeakingAtRef.current < ECHO_GUARD_TAIL_MS);
        if (muteEcho) {
          if (inSpeechRef.current) {
            inSpeechRef.current = false;
            speechBufRef.current = [];
          }
          preRollRef.current = [];
          return;
        }

        // Keep capturing continuously even while a previous clip (e.g. "Hi Beni") is uploading!
        const baseThreshold = omniRef.current?.vad_threshold ?? 0.012;
        const effectiveThreshold = Math.max(baseThreshold, Math.min(0.028, noiseFloor * 2.1));
        const silenceMs = omniRef.current?.vad_silence_ms ?? 500;

        if (inSpeechRef.current && now - speechStartMsRef.current >= MAX_SPEECH_MS) {
          void flushUtterance(speechBufRef.current);
          speechBufRef.current = [];
          inSpeechRef.current = false;
        }
        if (energy >= effectiveThreshold) {
          lastVoiceMsRef.current = now;
          if (!inSpeechRef.current) {
            inSpeechRef.current = true;
            speechStartMsRef.current = now;
            speechBufRef.current = [...preRollRef.current, pcm16];
            preRollRef.current = [];
            setPhase("capturing");
          } else {
            speechBufRef.current.push(pcm16);
          }
        } else if (inSpeechRef.current) {
          speechBufRef.current.push(pcm16);
          const durMs = now - speechStartMsRef.current;
          const quietMs = now - lastVoiceMsRef.current;
          if (quietMs >= silenceMs || durMs >= MAX_SPEECH_MS) {
            const captured = speechBufRef.current;
            speechBufRef.current = [];
            inSpeechRef.current = false;
            if (durMs >= MIN_SPEECH_MS) {
              void flushUtterance(captured);
            } else {
              const rem = Math.max(0, Math.ceil((awakeUntilRef.current - now) / 1000));
              setPhase(
                (omniRef.current?.wake_mode ?? "wake_word") === "continuous" || rem > 0 ? "awake" : "standby",
              );
            }
          }
        } else {
          // Gently track quiet ambient room floor when idle
          noiseFloor = noiseFloor * 0.96 + rms * 0.04;
          preRollRef.current.push(pcm16);
          if (preRollRef.current.length > PRE_ROLL_CHUNKS) {
            preRollRef.current.shift();
          }
        }
      }
      if (sessionId.current !== id) {
        socket.close();
        return;
      }
      socketRef.current = socket;
      const processor = await captureNode(ctx, socket.accept, socket.port);
      if (sessionId.current !== id) {
        processor.disconnect();
        return;
      }
      procRef.current = processor;

      // Connect through muted gain node so ScriptProcessor runs without local speaker feedback
      const silentGain = ctx.createGain();
      silentGain.gain.value = 0;
      source.connect(processor);
      processor.connect(silentGain);
      silentGain.connect(ctx.destination);

      const wakeList = (omniRef.current?.wake_words ?? ["Beni", "班尼"]).slice(0, 3).join(" / ");
      if (!silent) {
        notifyRef.current(
          initMode === "continuous"
            ? "全免提连续语音已开启：直接说话停顿即发指令（喊「停下」随时打断）"
            : `免提唤醒已开启：直接喊「${wakeList}」或「班尼，帮我…」即可下发语音指令`,
        );
      }
    } catch (e) {
      if (sessionId.current !== id) return;
      stop();
      if (!silent) {
        notifyRef.current(`无法开启免提麦克风: ${(e as Error).message}`);
      }
    }
  }, [flushUtterance, handleResult, opts.demoMode, stop]);

  // Auto-enable hands-free wake on page load in live mode unless the user explicitly turned it off
  useEffect(() => {
    if (opts.demoMode) {
      autoStartDoneRef.current = false;
      return;
    }
    if (!opts.omni || autoStartDoneRef.current) return;
    autoStartDoneRef.current = true;
    if (readHandsFreePref() && !enabledRef.current) {
      void start({ silent: true });
    }
  }, [opts.demoMode, opts.omni, start]);

  const prevAudioCfgRef = useRef<{ barge?: string; wake?: string; role?: UiRole } | null>(null);
  useEffect(() => {
    const next = {
      barge: opts.omni?.barge_in_mode,
      wake: opts.omni?.wake_mode,
      role: opts.role,
    };
    const prev = prevAudioCfgRef.current;
    prevAudioCfgRef.current = next;
    if (
      prev &&
      enabledRef.current &&
      (prev.barge !== next.barge || prev.wake !== next.wake || prev.role !== next.role)
    ) {
      stop();
      void start({ silent: true });
    }
  }, [opts.omni?.barge_in_mode, opts.omni?.wake_mode, opts.role, start, stop]);

  const toggle = useCallback(async () => {
    if (enabledRef.current && awaitingGestureRef.current && audioCtxRef.current) {
      try {
        await audioCtxRef.current.resume();
        if (audioCtxRef.current.state === "running") {
          gestureCleanupRef.current?.();
          gestureCleanupRef.current = null;
          awaitingGestureRef.current = false;
          setAwaitingGesture(false);
          notifyRef.current("免提语音麦克风已激活");
        }
      } catch {
        // fall through
      }
      return;
    }
    if (enabledRef.current) {
      writeHandsFreePref(false);
      stop();
      notifyRef.current("已关闭免提语音监听");
    } else {
      writeHandsFreePref(true);
      await start({ silent: false });
    }
  }, [start, stop]);

  return {
    enabled,
    awaitingGesture,
    phase,
    level,
    awakeRemainingSec,
    aecTelemetry,
    lastTranscript,
    lastAction,
    toggle,
    stop,
  };
}
