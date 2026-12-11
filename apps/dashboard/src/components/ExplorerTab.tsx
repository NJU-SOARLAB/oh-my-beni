import { topicSummary } from "../telemetryLabels";
import { t, fmt } from "../i18n";
import React, { useMemo, useState } from "react";
import {
  apiRequest,
  type DashboardSnapshot,
  type RegistryData,
  type RegistryTopicSpec,
  type UiRole,
} from "../api";
import { Icon, Segmented, Sheet } from "./ui";

interface ExplorerTabProps {
  snap: DashboardSnapshot;
  registry: RegistryData | null;
  role: UiRole;
  notify: (msg: string) => void;
}

type DirFilter = "all" | "app_to_device" | "device_to_app";

function defaultPayloadFor(spec: RegistryTopicSpec): string {
  const obj: Record<string, unknown> = {};
  for (const f of spec.fields) {
    if (f.repeated) obj[f.name] = [];
    else if (f.type === "string") obj[f.name] = "";
    else if (f.type === "bytes") obj[f.name] = "hex:";
    else if (f.type === "float" || f.type === "double") obj[f.name] = 0.0;
    else obj[f.name] = 0;
  }
  return JSON.stringify(obj, null, 2);
}

export const ExplorerTab: React.FC<ExplorerTabProps> = ({ snap, registry, role, notify }) => {
  const [search, setSearch] = useState("");
  const [dirFilter, setDirFilter] = useState<DirFilter>("all");
  const [selected, setSelected] = useState<RegistryTopicSpec | null>(null);
  const [payloadText, setPayloadText] = useState("{}");
  const [lastResult, setLastResult] = useState<string>("");

  const filtered = useMemo(() => {
    if (!registry) return [];
    const q = search.trim().toLowerCase();
    return registry.topics.filter((t) => {
      if (dirFilter !== "all" && t.direction !== dirFilter) return false;
      if (!q) return true;
      return (
        t.topic.toLowerCase().includes(q) ||
        t.key.toLowerCase().includes(q) ||
        topicSummary(t).toLowerCase().includes(q)
      );
    });
  }, [registry, search, dirFilter]);

  const selectTopic = (t: RegistryTopicSpec) => {
    setSelected(t);
    setPayloadText(defaultPayloadFor(t));
    setLastResult("");
  };

  const sendSelected = async () => {
    if (!selected) return;
    try {
      const parsed = JSON.parse(payloadText) as Record<string, unknown>;
      const res = await apiRequest<{ data: unknown }>("/api/topic/send", {
        method: "POST",
        role,
        body: { topic: selected.topic, data: parsed, rpc: Boolean(selected.response_topic) },
      });
      setLastResult(JSON.stringify(res.data, null, 2));
      notify(fmt("已发送 {0}", "Sent {0}", selected.topic));
    } catch (e) {
      setLastResult(`ERROR: ${(e as Error).message}`);
      notify(fmt("发送失败: {0}", "Send failed: {0}", (e as Error).message));
    }
  };

  if (role !== "debug") {
    return (
      <Sheet title={t("权限隔离生效", "Access restricted")}>
        <div className="chat-empty" style={{ padding: "48px 16px" }}>
          <span className="chat-empty-icon">
            <Icon name="shield" size={20} />
          </span>
          <strong>{t("监护角色已屏蔽原始协议调试器", "Raw protocol tools are unavailable in Guardian mode")}</strong>
          <span className="text-sm">{t("后端 /api/topic/send 在监护模式下同样返回 403。请在顶部切回「调试」角色进行工程协议测试。", "The daemon returns HTTP 403 for /api/topic/send in Guardian mode. Select Debug in the toolbar to test protocol messages.")}</span>
        </div>
      </Sheet>
    );
  }

  const connected = Boolean(snap.body_state.link?.connected);
  const undocumented = Object.keys(snap.undocumented_keys);
  const isCmd = selected?.direction === "app_to_device";

  return (
    <div className="layout-grid">
      {/* Left 5 cols: 89-Topic Searchable Catalog */}
      <Sheet
        className="span-5"
        title={t("89 主题协议目录", "Protocol registry · 89 topics")}
        subtitle={fmt("已观测 {0} / {1} · 当前匹配 {2} 项", "Observed {0} / {1} · {2} matches", snap.observed_count, snap.total_registry_topics, filtered.length)}
        flush
      >
        <div style={{ padding: "14px 20px 14px", display: "flex", flexDirection: "column", gap: 10 }}>
          <div className="voice-composer" style={{ padding: "2px 6px 2px 12px" }}>
            <span className="muted" style={{ display: "grid", placeItems: "center" }}>
              <Icon name="search" size={15} />
            </span>
            <input
              type="text"
              placeholder={t("搜索主题路径或说明，如 audio、parameter、hms", "Search topic paths or descriptions, e.g. audio, parameter, hms")}
              value={search}
              onChange={(e) => setSearch(e.target.value)}
            />
          </div>

          <Segmented<DirFilter>
            full
            compact
            ariaLabel={t("协议方向筛选", "Filter by direction")}
            value={dirFilter}
            onChange={setDirFilter}
            options={[
              { value: "all", label: t("全部", "All") },
              { value: "app_to_device", label: t("下行 App → Device", "Downlink · App → Device") },
              { value: "device_to_app", label: t("上行 Device → App", "Uplink · Device → App") },
            ]}
          />
        </div>

        <div className="topic-catalog">
          {filtered.map((t) => {
            const live = snap.topics[t.key];
            return (
              <button
                key={t.key}
                type="button"
                className={`topic-item ${selected?.key === t.key ? "selected" : ""}`}
                onClick={() => selectTopic(t)}
              >
                <span className={`tier-tag tier-${t.danger_tier}`}>{t.danger_tier}</span>
                <span style={{ minWidth: 0 }}>
                  <div className="topic-name">{t.key}</div>
                  <div className="topic-desc">{topicSummary(t)}</div>
                </span>
                <span className={`topic-rate ${live ? "live" : ""}`}>
                  {live ? `${live.approx_hz.toFixed(1)} Hz` : t.direction === "app_to_device" ? "CMD" : "--"}
                </span>
              </button>
            );
          })}
          {filtered.length === 0 && (
            <div className="chat-empty" style={{ padding: "48px 16px" }}>
              <strong>{t("没有匹配的协议主题", "No matching topics")}</strong>
              <span className="text-sm">{t("尝试清空关键词或切换方向筛选。", "Clear the search or select another direction.")}</span>
            </div>
          )}
        </div>
      </Sheet>

      {/* Right 7 cols: Inspector + Packet Sniffer */}
      <div className="col-stack span-7">
        <Sheet
          title={selected ? <span className="mono">{selected.key}</span> : t("载荷构造与实测检视", "Payload editor and inspector")}
          subtitle={
            selected
              ? `${topicSummary(selected)} · ${selected.protobuf} · ${selected.response_topic ? `RPC → ${selected.response_topic}` : t("单向发送", "One-way")}${selected.omit_header ? t(" · 无 Header", " · No header") : ""}`
              : t("在左侧目录选择任意主题，构造下行指令载荷或查看最新上行解码数据", "Select a topic to build a downlink command or inspect the latest decoded uplink data")
          }
          actions={selected && <span className={`tier-tag tier-${selected.danger_tier}`}>{selected.danger_tier}</span>}
        >
          {!selected ? (
            <div className="notice">{t("分级说明：T0 只读探测 · T1 无物理运动副作用 · T2 运动与持久化参数 · T3 高危配网与透传。", "T0: read-only probes. T1: no physical movement. T2: movement and persistent settings. T3: network setup and passthrough.")}</div>
          ) : (
            <>
              {snap.topics[selected.key] && (
                <div className="text-sm muted">{t("已累计接收 ", "Received ")}<strong style={{ color: "var(--text)" }}>{snap.topics[selected.key].count}</strong>{t(" 帧 · 当前频率", " frames · current rate")}{" "}
                  <strong style={{ color: "var(--ok)" }}>{snap.topics[selected.key].approx_hz.toFixed(1)} Hz</strong>
                </div>
              )}

              {isCmd ? (
                <>
                  <div className="field">
                    <span className="field-label">{t("载荷 JSON", "JSON payload")}</span>
                    <textarea
                      className="mono"
                      rows={Math.min(12, Math.max(5, payloadText.split("\n").length + 1))}
                      value={payloadText}
                      onChange={(e) => setPayloadText(e.target.value)}
                      spellCheck={false}
                    />
                  </div>
                  <div className="row between">
                    <button
                      type="button"
                      className="btn btn-sm btn-ghost"
                      onClick={() => setPayloadText(defaultPayloadFor(selected))}
                    >{t("重置默认模板", "Reset template")}</button>
                    <button
                      type="button"
                      className="btn btn-primary"
                      disabled={!connected}
                      onClick={() => void sendSelected()}
                    >
                      <Icon name="send" size={14} />
                      {!connected
                        ? t("未连接机器人", "Robot disconnected")
                        : selected.response_topic
                          ? t("发送 RPC 并等待回执", "Send RPC and wait for reply")
                          : t("单向发布", "Publish")}
                    </button>
                  </div>
                </>
              ) : (
                <pre className="code-block" style={{ maxHeight: 240 }}>
                  {JSON.stringify(snap.topics[selected.key]?.data ?? { info: t("尚未收到该主题数据", "No data received for this topic") }, null, 2)}
                </pre>
              )}

              {lastResult && (
                <div className="field">
                  <span className="field-label">{t("返回结果", "Result")}</span>
                  <pre
                    className={`code-block ${lastResult.startsWith("ERROR") ? "err" : "ok"}`}
                    style={{ maxHeight: 190 }}
                  >
                    {lastResult}
                  </pre>
                </div>
              )}
            </>
          )}
        </Sheet>

        <Sheet
          title={t("实时脱敏抓包流", "Live redacted packet capture")}
          subtitle={fmt("最近 {0} 帧 · 未建档 Key {1} 项", "Last {0} frames · {1} unregistered keys", Math.min(40, snap.recent_packets.length), undocumented.length)}
          actions={
            <button
              type="button"
              className={`btn btn-sm ${snap.capture_active ? "btn-danger-soft" : "btn-subtle"}`}
              onClick={() =>
                apiRequest<{ path?: string }>("/api/capture/toggle", {
                  method: "POST",
                  role,
                  body: { enable: !snap.capture_active },
                })
                  .then((r) => notify(r.path ? fmt("开始脱敏录包：{0}", "Started redacted capture: {0}", r.path) : t("已停止录包", "Capture stopped")))
                  .catch((e) => notify((e as Error).message))
              }
            >
              <Icon name={snap.capture_active ? "stop" : "record"} size={12} />
              {snap.capture_active ? t("停止 JSONL 录包", "Stop JSONL capture") : t("开启脱敏录包", "Start redacted capture")}
            </button>
          }
        >
          {undocumented.length > 0 && (
            <div className="notice warn">
              <div>
                <strong>{t("发现未建档 device/** 主题", "Unregistered device/** topics detected")}</strong>
                <span className="mono">{undocumented.join(", ")}</span>
              </div>
            </div>
          )}

          <div className="packet-log">
            {snap.recent_packets.length === 0 ? (
              <div className="chat-empty" style={{ padding: "56px 16px" }}>
                <strong>{t("暂无数据包记录", "No packets yet")}</strong>
              </div>
            ) : (
              snap.recent_packets.slice(0, 40).map((p, i) => (
                <div key={i} className="packet-row">
                  <span className={`packet-dir ${p.direction === "tx" ? "tx" : "rx"}`}>
                    {p.direction.toUpperCase()}
                  </span>
                  <span className="packet-key" title={p.key}>
                    {p.key}
                    {p.seq_num ? ` #${p.seq_num}` : ""}
                  </span>
                  <span className="packet-val">
                    {p.data ? JSON.stringify(p.data).slice(0, 160) : p.raw_hex.slice(0, 80)}
                  </span>
                </div>
              ))
            )}
          </div>
        </Sheet>
      </div>
    </div>
  );
};
