import { t, fmt } from "../i18n";
import type React from "react";
import { useCallback, useEffect, useRef, useState } from "react";
import { ignoredVoiceRecordingMessage, uploadVoiceAudio, type UiRole } from "../api";
import type { HandsFreeVoiceState } from "./useHandsFreeVoice";
import { openAudioInputStream } from "./audioInput";
import { triggerHaptic } from "../platformBridge";

interface UseVoiceQuickMicOptions {
  handsFree: HandsFreeVoiceState;
  role: UiRole;
  demoMode: boolean;
  notify: (msg: string) => void;
}

export interface VoiceQuickMicController {
  /** Currently holding button to record a push-to-talk utterance. */
  pttRecording: boolean;
  /** Currently uploading / transcribing a recorded utterance. */
  uploading: boolean;
  /** True while hands-free continuous/wake listening is enabled. */
  handsFreeOn: boolean;
  /** Pointer handlers to bind directly onto the central mic FAB or HUD mic button. */
  handlers: {
    onPointerDown: (e: React.PointerEvent<HTMLButtonElement>) => void;
    onPointerUp: (e: React.PointerEvent<HTMLButtonElement>) => void;
    onPointerCancel: (e: React.PointerEvent<HTMLButtonElement>) => void;
    onLostPointerCapture: (e: React.PointerEvent<HTMLButtonElement>) => void;
    onContextMenu: (e: React.MouseEvent<HTMLButtonElement>) => void;
  };
}

const HOLD_THRESHOLD_MS = 240;

/**
 * Dual-gesture voice trigger for mobile & HUD mic buttons:
 * - Press & hold (>= 240ms): Push-to-talk recording, release to send to Agent/DSH.
 * - Quick tap (< 240ms): Toggle persistent hands-free wake-word mode ON / OFF.
 */
export function useVoiceQuickMic({
  handsFree,
  role,
  demoMode,
  notify,
}: UseVoiceQuickMicOptions): VoiceQuickMicController {
  const [pttRecording, setPttRecording] = useState(false);
  const [uploading, setUploading] = useState(false);

  const pointerIdRef = useRef<number | null>(null);
  const holdTimerRef = useRef<number | null>(null);
  const pttStartedRef = useRef(false);
  const recorderRef = useRef<MediaRecorder | null>(null);
  const streamRef = useRef<MediaStream | null>(null);
  const chunksRef = useRef<Blob[]>([]);

  const cleanupTracks = useCallback(() => {
    streamRef.current?.getTracks().forEach((t) => t.stop());
    streamRef.current = null;
  }, []);

  const startPtt = useCallback(async () => {
    if (demoMode) {
      notify(t("浏览器仿真模式不支持麦克风上传，请连接本机 beni-daemon", "Browser simulation does not support microphone uploads. Connect to local beni-daemon."));
      return;
    }
    if (!handsFree.connected) {
      notify(t("请先连接机器人再使用语音指令", "Connect the robot before sending voice commands"));
      return;
    }
    if (!navigator.mediaDevices?.getUserMedia || typeof MediaRecorder === "undefined") {
      notify(t("当前页面受 Safari 非 HTTPS 限制无法开启网页麦克风（Stage 2 原生 App 将支持离线/原生采音）", "Safari requires HTTPS for web microphone access. The native app can capture audio locally."));
      return;
    }
    try {
      const { stream } = await openAudioInputStream({});
      // User may have already released finger while permission prompt / getUserMedia resolved
      if (pointerIdRef.current === null) {
        stream.getTracks().forEach((t) => t.stop());
        return;
      }
      streamRef.current = stream;
      const mimeCandidates = [
        "audio/webm;codecs=opus",
        "audio/webm",
        "audio/mp4;codecs=mp4a.40.2",
        "audio/mp4",
      ];
      const preferredMime =
        typeof MediaRecorder.isTypeSupported === "function"
          ? (mimeCandidates.find((m) => MediaRecorder.isTypeSupported(m)) ?? "")
          : "";
      const recorder = preferredMime
        ? new MediaRecorder(stream, { mimeType: preferredMime })
        : new MediaRecorder(stream);
      chunksRef.current = [];
      recorder.ondataavailable = (ev) => {
        if (ev.data.size > 0) chunksRef.current.push(ev.data);
      };
      recorder.onstop = () => {
        cleanupTracks();
        recorderRef.current = null;
        const blob = new Blob(chunksRef.current, {
          type: recorder.mimeType || preferredMime || "audio/mp4",
        });
        chunksRef.current = [];
        if (blob.size < 400) {
          notify(t("按住时间太短，已取消发送", "Press was too short. Recording discarded."));
          return;
        }
        setUploading(true);
        void uploadVoiceAudio(blob, {
          dispatchToDsh: true,
          role,
          mode: "manual",
          awake: true,
          overlappedReply: overlappedReply(),
        })
          .then((res) => {
            const ignoredMessage = ignoredVoiceRecordingMessage(res.action);
            if (ignoredMessage) {
              notify(ignoredMessage);
              return;
            }
            if (res.transcript) {
              notify(
                res.delegated_task
                  ? fmt("已派发执行：「{0}」", "Dispatched: “{0}”", res.delegated_task)
                  : res.layered_ack
                    ? fmt("Beni：「{0}」", "Beni: “{0}”", res.layered_ack)
                    : fmt("语音已送达：「{0}」", "Voice sent: “{0}”", res.transcript),
              );
            }
          })
          .catch((err) => notify(fmt("语音发送失败: {0}", "Could not send voice: {0}", (err as Error).message)))
          .finally(() => setUploading(false));
      };
      recorderRef.current = recorder;
      const overlappedReply = handsFree.startTrackedRecording(recorder);
      pttStartedRef.current = true;
      setPttRecording(true);
      triggerHaptic("medium");
    } catch (err) {
      cleanupTracks();
      notify(fmt("无法打开麦克风: {0}", "Could not open microphone: {0}", (err as Error).message));
    }
  }, [cleanupTracks, demoMode, handsFree.connected, handsFree.startTrackedRecording, notify, role]);

  const stopPtt = useCallback(() => {
    setPttRecording(false);
    if (recorderRef.current && recorderRef.current.state !== "inactive") {
      try {
        recorderRef.current.stop();
      } catch {
        cleanupTracks();
      }
    } else {
      cleanupTracks();
    }
  }, [cleanupTracks]);

  useEffect(() => {
    if (!handsFree.connected && pttRecording) {
      stopPtt();
    }
  }, [handsFree.connected, pttRecording, stopPtt]);

  useEffect(
    () => () => {
      if (holdTimerRef.current !== null) window.clearTimeout(holdTimerRef.current);
      stopPtt();
    },
    [stopPtt],
  );

  const finishGesture = useCallback(
    (allowTap: boolean) => {
      if (holdTimerRef.current !== null) {
        window.clearTimeout(holdTimerRef.current);
        holdTimerRef.current = null;
      }
      const wasPtt = pttStartedRef.current;
      pttStartedRef.current = false;
      pointerIdRef.current = null;

      if (wasPtt) {
        triggerHaptic("light");
        stopPtt();
      } else if (allowTap) {
        triggerHaptic("medium");
        if (demoMode) {
          notify(t("仿真模式下暂不支持免提唤醒", "Hands-free wake is unavailable in simulation"));
        } else {
          void handsFree.toggle();
        }
      }
    },
    [demoMode, handsFree, notify, stopPtt],
  );

  return {
    pttRecording,
    uploading,
    handsFreeOn: handsFree.enabled,
    handlers: {
      onPointerDown: (e) => {
        if (e.pointerType === "mouse" && e.button !== 0) return;
        if (pointerIdRef.current !== null) return;
        e.preventDefault();
        pointerIdRef.current = e.pointerId;
        pttStartedRef.current = false;
        try {
          e.currentTarget.setPointerCapture(e.pointerId);
        } catch {
          // ignore
        }
        holdTimerRef.current = window.setTimeout(() => {
          holdTimerRef.current = null;
          if (pointerIdRef.current !== null) {
            void startPtt();
          }
        }, HOLD_THRESHOLD_MS);
      },
      onPointerUp: (e) => {
        if (pointerIdRef.current !== e.pointerId) return;
        try {
          if (e.currentTarget.hasPointerCapture(e.pointerId)) {
            e.currentTarget.releasePointerCapture(e.pointerId);
          }
        } catch {
          // ignore
        }
        finishGesture(true);
      },
      onPointerCancel: (e) => {
        if (pointerIdRef.current !== e.pointerId) return;
        finishGesture(false);
      },
      onLostPointerCapture: (e) => {
        if (pointerIdRef.current !== e.pointerId) return;
        finishGesture(false);
      },
      onContextMenu: (e) => e.preventDefault(),
    },
  };
}
