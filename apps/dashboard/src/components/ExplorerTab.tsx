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
        t.summary.toLowerCase().includes(q)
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
      notify(`已发送 ${selected.topic}`);
    } catch (e) {
      setLastResult(`ERROR: ${(e as Error).message}`);
      notify(`发送失败: ${(e as Error).message}`);
    }
  };

  if (role !== "debug") {
    return (
      <Sheet title="权限隔离生效">
        <div className="chat-empty" style={{ padding: "48px 16px" }}>
          <span className="chat-empty-icon">
            <Icon name="shield" size={20} />
          </span>
          <strong>监护角色已屏蔽原始协议调试器</strong>
          <span className="text-sm">
            后端 /api/topic/send 在监护模式下同样返回 403。请在顶部切回「调试」角色进行工程协议测试。
          </span>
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
        title="89 主题协议目录"
        subtitle={`已观测 ${snap.observed_count} / ${snap.total_registry_topics} · 当前匹配 ${filtered.length} 项`}
        flush
      >
        <div style={{ padding: "14px 20px 14px", display: "flex", flexDirection: "column", gap: 10 }}>
          <div className="voice-composer" style={{ padding: "2px 6px 2px 12px" }}>
            <span className="muted" style={{ display: "grid", placeItems: "center" }}>
              <Icon name="search" size={15} />
            </span>
            <input
              type="text"
              placeholder="搜索主题路径或说明，如 audio、parameter、hms"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
            />
          </div>

          <Segmented<DirFilter>
            full
            compact
            ariaLabel="协议方向筛选"
            value={dirFilter}
            onChange={setDirFilter}
            options={[
              { value: "all", label: "全部" },
              { value: "app_to_device", label: "下行 App → Device" },
              { value: "device_to_app", label: "上行 Device → App" },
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
                  <div className="topic-desc">{t.summary}</div>
                </span>
                <span className={`topic-rate ${live ? "live" : ""}`}>
                  {live ? `${live.approx_hz.toFixed(1)} Hz` : t.direction === "app_to_device" ? "CMD" : "--"}
                </span>
              </button>
            );
          })}
          {filtered.length === 0 && (
            <div className="chat-empty" style={{ padding: "48px 16px" }}>
              <strong>没有匹配的协议主题</strong>
              <span className="text-sm">尝试清空关键词或切换方向筛选。</span>
            </div>
          )}
        </div>
      </Sheet>

      {/* Right 7 cols: Inspector + Packet Sniffer */}
      <div className="col-stack span-7">
        <Sheet
          title={selected ? <span className="mono">{selected.key}</span> : "载荷构造与实测检视"}
          subtitle={
            selected
              ? `${selected.summary} · ${selected.protobuf} · ${selected.response_topic ? `RPC → ${selected.response_topic}` : "单向发送"}${selected.omit_header ? " · 无 Header" : ""}`
              : "在左侧目录选择任意主题，构造下行指令载荷或查看最新上行解码数据"
          }
          actions={selected && <span className={`tier-tag tier-${selected.danger_tier}`}>{selected.danger_tier}</span>}
        >
          {!selected ? (
            <div className="notice">
              分级说明：T0 只读探测 · T1 无物理运动副作用 · T2 运动与持久化参数 · T3 高危配网与透传。
            </div>
          ) : (
            <>
              {snap.topics[selected.key] && (
                <div className="text-sm muted">
                  已累计接收 <strong style={{ color: "var(--text)" }}>{snap.topics[selected.key].count}</strong> 帧 · 当前频率{" "}
                  <strong style={{ color: "var(--ok)" }}>{snap.topics[selected.key].approx_hz.toFixed(1)} Hz</strong>
                </div>
              )}

              {isCmd ? (
                <>
                  <div className="field">
                    <span className="field-label">载荷 JSON</span>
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
                    >
                      重置默认模板
                    </button>
                    <button
                      type="button"
                      className="btn btn-primary"
                      disabled={!connected}
                      onClick={() => void sendSelected()}
                    >
                      <Icon name="send" size={14} />
                      {!connected
                        ? "未连接机器人"
                        : selected.response_topic
                          ? "发送 RPC 并等待回执"
                          : "单向发布"}
                    </button>
                  </div>
                </>
              ) : (
                <pre className="code-block" style={{ maxHeight: 240 }}>
                  {JSON.stringify(snap.topics[selected.key]?.data ?? { info: "尚未收到该主题数据" }, null, 2)}
                </pre>
              )}

              {lastResult && (
                <div className="field">
                  <span className="field-label">返回结果</span>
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
          title="实时脱敏抓包流"
          subtitle={`最近 ${Math.min(40, snap.recent_packets.length)} 帧 · 未建档 Key ${undocumented.length} 项`}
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
                  .then((r) => notify(r.path ? `开始脱敏录包：${r.path}` : "已停止录包"))
                  .catch((e) => notify((e as Error).message))
              }
            >
              <Icon name={snap.capture_active ? "stop" : "record"} size={12} />
              {snap.capture_active ? "停止 JSONL 录包" : "开启脱敏录包"}
            </button>
          }
        >
          {undocumented.length > 0 && (
            <div className="notice warn">
              <div>
                <strong>发现未建档 device/** 主题</strong>
                <span className="mono">{undocumented.join(", ")}</span>
              </div>
            </div>
          )}

          <div className="packet-log">
            {snap.recent_packets.length === 0 ? (
              <div className="chat-empty" style={{ padding: "56px 16px" }}>
                <strong>暂无数据包记录</strong>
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
