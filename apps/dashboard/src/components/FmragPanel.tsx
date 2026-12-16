import React, { useCallback, useEffect, useState } from "react";
import {
  apiRequest,
  type FmragQueryResponse,
  type FmragSceneGraphPayload,
  type FmragStatusSnapshot,
  type UiRole,
} from "../api";
import { Icon, Sheet, StatusDot, type Tone } from "./ui";

interface FmragPanelProps {
  role: UiRole;
  notify: (msg: string) => void;
}

const SAMPLE_QUESTIONS = [
  "这里有哪些物体？",
  "门在哪里？",
  "Where is the chair?",
];

export const FmragPanel: React.FC<FmragPanelProps> = ({ role, notify }) => {
  const [status, setStatus] = useState<FmragStatusSnapshot | null>(null);
  const [agxUrl, setAgxUrl] = useState("http://127.0.0.1:8780");
  const [streamHz, setStreamHz] = useState(3.0);
  const [vlmLifecycle, setVlmLifecycle] = useState<"online" | "deferred">("online");
  const [syncPose, setSyncPose] = useState(false);
  const [busy, setBusy] = useState(false);

  const [sceneGraph, setSceneGraph] = useState<FmragSceneGraphPayload | null>(null);
  const [showGraph, setShowGraph] = useState(false);
  const [showStudio, setShowStudio] = useState(false);
  const [fastQa, setFastQa] = useState(true);

  const [question, setQuestion] = useState("");
  const [qaBusy, setQaBusy] = useState(false);
  const [qaResult, setQaResult] = useState<FmragQueryResponse | null>(null);

  const refreshStatus = useCallback(async (syncInputs = false) => {
    try {
      const res = await apiRequest<{ data: FmragStatusSnapshot }>("/api/fmrag/status", { role });
      setStatus(res.data);
      if (syncInputs && res.data?.config) {
        setAgxUrl(res.data.config.agx_url);
        setStreamHz(res.data.config.stream_hz);
        setVlmLifecycle(res.data.config.vlm_lifecycle === "deferred" ? "deferred" : "online");
        setSyncPose(Boolean(res.data.config.sync_optimized_pose));
      }
    } catch {
      // keep previous status
    }
  }, [role]);

  const refreshSceneGraph = useCallback(async () => {
    try {
      const res = await apiRequest<{ data: FmragSceneGraphPayload }>("/api/fmrag/scene_graph", { role });
      setSceneGraph(res.data);
    } catch (e) {
      notify(`拉取 AGX 场景图失败：${e instanceof Error ? e.message : String(e)}`);
    }
  }, [notify, role]);

  useEffect(() => {
    void refreshStatus(true);
    const id = window.setInterval(() => void refreshStatus(false), 3000);
    return () => window.clearInterval(id);
  }, [refreshStatus]);

  const handleSaveConfig = async () => {
    setBusy(true);
    try {
      const res = await apiRequest<{ status?: FmragStatusSnapshot }>("/api/fmrag/config", {
        method: "POST",
        role,
        body: {
          agx_url: agxUrl.trim(),
          stream_hz: streamHz,
          vlm_lifecycle: vlmLifecycle,
          sync_optimized_pose: syncPose,
        },
      });
      if (res.status) setStatus(res.status);
      notify(
        res.status?.reachable
          ? `已连接 AGX 空间记忆网关 (${res.status.probe_rtt_ms ?? 0} ms)`
          : `配置已保存，但暂未连上 AGX (${res.status?.probe_error ?? "检查网关是否启动"})`,
      );
    } catch (e) {
      notify(`保存 AGX 配置失败：${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleStartStack = async () => {
    setBusy(true);
    try {
      await apiRequest("/api/fmrag/stack/start", {
        method: "POST",
        role,
        body: { mode: "live", profile: "orin_agx_32g_online_4b", vlm_lifecycle: vlmLifecycle },
      });
      notify("AGX FM-RAG-Fusion 建图与空间记忆栈已启动");
      await refreshStatus(false);
    } catch (e) {
      notify(`启动 AGX 建图栈失败：${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleStopStack = async () => {
    setBusy(true);
    try {
      await apiRequest("/api/fmrag/stack/stop", { method: "POST", role, body: {} });
      notify("AGX 建图栈已停止并完成空间记忆落盘");
      await refreshStatus(false);
      await refreshSceneGraph();
    } catch (e) {
      notify(`停止 AGX 建图栈失败：${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleToggleStream = async () => {
    setBusy(true);
    const active = Boolean(status?.stream.streaming);
    try {
      await apiRequest(active ? "/api/fmrag/stream/stop" : "/api/fmrag/stream/start", {
        method: "POST",
        role,
        body: {},
      });
      notify(active ? "已停止向 AGX 推送实时画面与里程计" : "已开始向 AGX 实时推送 RGB + 双目 + ESKF");
      await refreshStatus(false);
    } catch (e) {
      notify(`切换推流失败：${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleReplayDataset = async () => {
    setBusy(true);
    try {
      await apiRequest("/api/fmrag/replay", {
        method: "POST",
        role,
        body: {},
      });
      notify("已触发 AGX 回放 Beni 室内录包建图");
      await refreshStatus(false);
    } catch (e) {
      notify(`触发 AGX 回放建图失败：${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleQuery = async (overrideQ?: string) => {
    const q = (overrideQ ?? question).trim();
    if (!q) return;
    if (overrideQ) setQuestion(overrideQ);
    setQaBusy(true);
    try {
      const res = await apiRequest<{ data: FmragQueryResponse }>("/api/fmrag/query", {
        method: "POST",
        role,
        body: { question: q, fast_mode: fastQa },
      });
      setQaResult(res.data);
      notify(`AGX 空间问答完成 (${Math.round(res.data.latency_ms ?? 0)} ms)`);
    } catch (e) {
      notify(`AGX 空间问答失败：${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setQaBusy(false);
    }
  };

  const reachable = Boolean(status?.reachable);
  const rh = status?.remote_health;
  const stackRunning = Boolean(rh?.mapping_stack?.running);
  const streaming = Boolean(status?.stream.streaming);
  const counts = sceneGraph?.counts ?? rh?.rag_db?.counts;

  const connTone: Tone = reachable ? (stackRunning ? "ok" : "info") : "danger";
  const connText = reachable
    ? stackRunning
      ? `AGX 建图中 · ${status?.probe_rtt_ms ?? 0}ms`
      : `AGX 在线 · ${status?.probe_rtt_ms ?? 0}ms`
    : "AGX 未连接";

  return (
    <Sheet
      title="AGX Orin 32G 空间记忆 (FM-RAG Fusion)"
      subtitle="局域网协算 · 开放词汇 3D 建图与分层空间问答"
      actions={
        <span className="hw-item text-sm">
          <StatusDot tone={connTone} />
          {connText}
        </span>
      }
    >
      <div className="stack" style={{ gap: 8 }}>
        {/* Connection & config */}
        <div className="row" style={{ gap: 6 }}>
          <input
            type="text"
            className="input mono"
            style={{ flex: 1, height: 30, fontSize: 12 }}
            value={agxUrl}
            onChange={(e) => setAgxUrl(e.target.value)}
            placeholder="http://<agx-ip>:8780"
          />
          <button
            type="button"
            className="btn btn-sm btn-subtle"
            disabled={busy}
            onClick={() => void handleSaveConfig()}
          >
            连接/保存
          </button>
        </div>

        <div className="row between" style={{ gap: 6, flexWrap: "wrap", fontSize: 11.5 }}>
          <label className="row muted" style={{ gap: 4 }}>
            推流 Hz
            <select
              className="input"
              style={{ height: 26, width: 66, fontSize: 11.5, padding: "0 4px" }}
              value={streamHz}
              onChange={(e) => setStreamHz(Number(e.target.value))}
            >
              <option value={1.0}>1.0</option>
              <option value={2.0}>2.0</option>
              <option value={3.0}>3.0</option>
              <option value={4.0}>4.0</option>
              <option value={5.0}>5.0</option>
            </select>
          </label>
          <label className="row muted" style={{ gap: 4 }}>
            VLM
            <select
              className="input"
              style={{ height: 26, width: 82, fontSize: 11.5, padding: "0 4px" }}
              value={vlmLifecycle}
              onChange={(e) => setVlmLifecycle(e.target.value === "deferred" ? "deferred" : "online")}
            >
              <option value="online">在线 4B</option>
              <option value="deferred">离线富化</option>
            </select>
          </label>
          <label className="row muted" style={{ gap: 4, cursor: "pointer" }}>
            <input
              type="checkbox"
              checked={syncPose}
              onChange={(e) => setSyncPose(e.target.checked)}
            />
            回写纠偏位姿
          </label>
        </div>

        {/* Remote telemetry strip */}
        {reachable && rh ? (
          <div className="kv-matrix" style={{ gridTemplateColumns: "repeat(2, minmax(0, 1fr))" }}>
            <div className="kv-cell">
              <div className="kv-k">AGX 可用内存 / NVMe</div>
              <div className="kv-v mono" style={{ fontSize: 12 }}>
                {(rh.memory?.available_gb ?? 0).toFixed(1)}G / {(rh.disk_data_avail_gb ?? 0).toFixed(0)}G
              </div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">服务状态 (VLM / CLIP)</div>
              <div className="kv-v mono" style={{ fontSize: 12 }}>
                <span style={{ color: rh.vlm?.running ? "var(--ok)" : "var(--warn)" }}>
                  {rh.vlm?.running ? "VLM✓" : "VLM✗"}
                </span>{" "}
                /{" "}
                <span style={{ color: rh.clip_service?.running ? "var(--ok)" : "var(--warn)" }}>
                  {rh.clip_service?.running ? "CLIP✓" : "CLIP✗"}
                </span>
              </div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">已建记忆 (层 / 房 / 物)</div>
              <div className="kv-v mono" style={{ fontSize: 12 }}>
                {counts ? `${counts.floors}F · ${counts.rooms}R · ${counts.entities}E` : "尚未建图"}
              </div>
            </div>
            <div className="kv-cell">
              <div className="kv-k">实时推流 / 已接收帧</div>
              <div className="kv-v mono" style={{ fontSize: 12 }}>
                {status?.stream.frames_sent ?? 0} 发 / {rh.mapping_stack?.frames_ingested ?? 0} 收
              </div>
            </div>
          </div>
        ) : (
          <div className="text-sm muted" style={{ fontSize: 11.5 }}>
            {status?.probe_error ?? "未检测到 AGX 网关，请确认 AGX 上 fmrag_gateway.py 已启动。"}
          </div>
        )}

        {/* Action buttons */}
        <div className="row" style={{ gap: 6, flexWrap: "wrap" }}>
          {!stackRunning ? (
            <button
              type="button"
              className="btn btn-sm btn-primary"
              disabled={busy || !reachable}
              onClick={() => void handleStartStack()}
            >
              <Icon name="play" size={12} />
              启动 AGX 建图栈
            </button>
          ) : (
            <button
              type="button"
              className="btn btn-sm btn-danger"
              disabled={busy || !reachable}
              onClick={() => void handleStopStack()}
            >
              <Icon name="stop" size={12} />
              停止并提交记忆
            </button>
          )}
          <button
            type="button"
            className={`btn btn-sm ${streaming ? "btn-warn" : "btn-subtle"}`}
            disabled={busy || !reachable}
            onClick={() => void handleToggleStream()}
          >
            {streaming ? "停止推流" : "开启实时推流"}
          </button>
          <button
            type="button"
            className="btn btn-sm btn-subtle"
            disabled={busy || !reachable}
            onClick={() => void handleReplayDataset()}
          >
            回放 Beni 录包
          </button>
          <button
            type="button"
            className="btn btn-sm btn-primary"
            disabled={!reachable}
            onClick={() => setShowStudio(true)}
            title="实时 2D-3D 重合 AR、增量高斯点片地图、在线标注与极速问答"
          >
            2D-3D 实时工作台
          </button>
          <button
            type="button"
            className="btn btn-sm btn-ghost"
            disabled={!reachable}
            onClick={() => {
              setShowGraph((v) => !v);
              void refreshSceneGraph();
            }}
          >
            {showGraph ? "收起场景图" : "查看场景图"}
          </button>
        </div>

        {status?.stream.last_error && (
          <div className="text-sm" style={{ color: "var(--danger)", fontSize: 11.5 }}>
            推流异常：{status.stream.last_error}
          </div>
        )}

        {/* Hierarchical Scene Graph Drawer */}
        {showGraph && sceneGraph && (
          <div
            className="stack"
            style={{
              gap: 6,
              maxHeight: 190,
              overflowY: "auto",
              padding: 8,
              borderRadius: 8,
              border: "1px solid var(--border)",
              background: "var(--surface-2, rgba(128,128,128,0.06))",
              fontSize: 11.5,
            }}
          >
            <div className="row between">
              <strong className="mono">
                Floor→Room→Entity ({sceneGraph.counts?.floors ?? 0}F / {sceneGraph.counts?.rooms ?? 0}R /{" "}
                {sceneGraph.counts?.entities ?? 0}E)
              </strong>
              <button type="button" className="btn btn-sm btn-ghost" onClick={() => void refreshSceneGraph()}>
                <Icon name="refresh" size={11} />
              </button>
            </div>
            {(sceneGraph.rooms ?? []).length > 0 && (
              <div className="stack" style={{ gap: 4 }}>
                {(sceneGraph.rooms ?? []).slice(0, 8).map((r) => (
                  <div key={r.room_uid} style={{ padding: "4px 6px", borderRadius: 6, background: "var(--surface, transparent)" }}>
                    <span className="mono" style={{ fontWeight: 600 }}>
                      [{r.room_type || "room"}]
                    </span>{" "}
                    <span className="muted">({r.entity_count ?? 0} 物体)</span>
                    {r.functions && r.functions.length > 0 && (
                      <div className="muted" style={{ fontSize: 11 }}>
                        功能：{r.functions.join(", ")}
                      </div>
                    )}
                  </div>
                ))}
              </div>
            )}
            {(sceneGraph.entities ?? []).length > 0 ? (
              <div className="stack" style={{ gap: 3 }}>
                {(sceneGraph.entities ?? []).slice(0, 20).map((e) => (
                  <div key={e.entity_uid} className="row between mono" style={{ gap: 6 }}>
                    <span>
                      • <strong>{e.label}</strong>
                      {e.visual_caption ? ` — ${e.visual_caption.slice(0, 42)}` : ""}
                    </span>
                    {e.centroid && (
                      <span className="muted" style={{ whiteSpace: "nowrap" }}>
                        ({e.centroid[0].toFixed(2)}, {e.centroid[1].toFixed(2)}, {e.centroid[2].toFixed(2)})
                      </span>
                    )}
                  </div>
                ))}
              </div>
            ) : (
              <div className="muted">当前记忆库尚无实体，请先启动建图或点击「回放 Beni 录包」。</div>
            )}
          </div>
        )}

        {/* Grounded Spatial QA */}
        <div
          className="stack"
          style={{
            gap: 6,
            paddingTop: 6,
            borderTop: "1px solid var(--border)",
          }}
        >
          <div className="row" style={{ gap: 6 }}>
            <input
              type="text"
              className="input"
              style={{ flex: 1, height: 30, fontSize: 12 }}
              placeholder="空间记忆问答（如：Where is the chair?）"
              value={question}
              disabled={qaBusy || !reachable}
              onChange={(e) => setQuestion(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void handleQuery();
              }}
            />
            <button
              type="button"
              className="btn btn-sm btn-primary"
              disabled={qaBusy || !reachable || !question.trim()}
              onClick={() => void handleQuery()}
            >
              {qaBusy ? "检索中..." : "询问 AGX"}
            </button>
          </div>
          <div className="row between" style={{ gap: 4, flexWrap: "wrap" }}>
            <div className="row" style={{ gap: 4, flexWrap: "wrap" }}>
              {SAMPLE_QUESTIONS.map((sq) => (
                <button
                  key={sq}
                  type="button"
                  className="option-pill"
                  style={{ fontSize: 10.5 }}
                  disabled={qaBusy || !reachable}
                  onClick={() => void handleQuery(sq)}
                >
                  {sq}
                </button>
              ))}
            </div>
            <label className="row muted" style={{ gap: 4, fontSize: 11, cursor: "pointer" }}>
              <input type="checkbox" checked={fastQa} onChange={(e) => setFastQa(e.target.checked)} />
              极速模式 (~2s)
            </label>
          </div>

          {qaResult && (
            <div
              className="stack"
              style={{
                gap: 4,
                padding: 8,
                borderRadius: 8,
                border: "1px solid var(--border)",
                background: "var(--surface-2, rgba(128,128,128,0.06))",
                fontSize: 12,
              }}
            >
              <div className="row between muted mono" style={{ fontSize: 10.5 }}>
                <span>Grounded Answer</span>
                <span>{Math.round(qaResult.latency_ms ?? 0)} ms</span>
              </div>
              <div style={{ whiteSpace: "pre-wrap", lineHeight: 1.45 }}>
                {qaResult.answer || qaResult.error || "无返回结果"}
              </div>
              {(qaResult.grounded_targets ?? []).length > 0 && (
                <div className="stack" style={{ gap: 3, marginTop: 4 }}>
                  {(qaResult.grounded_targets ?? []).slice(0, 4).map((t, i) => (
                    <div key={`${t.uid ?? i}`} className="mono" style={{ fontSize: 11, color: "var(--ok)" }}>
                      ▸ {t.label ?? t.uid}
                      {t.room ? ` @ ${t.room}` : ""}
                      {t.centroid
                        ? ` (${t.centroid[0].toFixed(2)}, ${t.centroid[1].toFixed(2)}, ${t.centroid[2].toFixed(2)})`
                        : ""}
                    </div>
                  ))}
                </div>
              )}
            </div>
          )}
        </div>
      </div>

      {/* Fullscreen Live 2D-3D AR Fusion & Online Annotation Studio Modal */}
      {showStudio && (
        <div
          style={{
            position: "fixed",
            inset: 0,
            zIndex: 9999,
            background: "rgba(5, 8, 15, 0.92)",
            display: "flex",
            flexDirection: "column",
          }}
        >
          <div
            className="row between"
            style={{
              padding: "8px 14px",
              borderBottom: "1px solid var(--border)",
              background: "#0f1522",
              color: "#eef2f7",
              fontSize: 12.5,
            }}
          >
            <strong className="mono">AGX 2D-3D 实时工作台 · {agxUrl.replace(/\/$/, "")}/studio</strong>
            <div className="row" style={{ gap: 8 }}>
              <a
                href={`${agxUrl.replace(/\/$/, "")}/studio`}
                target="_blank"
                rel="noreferrer"
                className="btn btn-sm btn-subtle"
              >
                浏览器独立打开
              </a>
              <button type="button" className="btn btn-sm btn-danger" onClick={() => setShowStudio(false)}>
                关闭工作台
              </button>
            </div>
          </div>
          <iframe
            src={`${agxUrl.replace(/\/$/, "")}/studio`}
            title="AGX Live 2D-3D Fusion Studio"
            style={{ flex: 1, width: "100%", border: "none", background: "#070a10" }}
          />
        </div>
      )}
    </Sheet>
  );
};
