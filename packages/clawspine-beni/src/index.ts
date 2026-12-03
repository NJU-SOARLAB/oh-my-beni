export * from "./uds-body-client.js";
export * from "./event-bridge.js";
export * from "./voice-bridge.js";
export * from "./utterance-mailbox.js";
export {
  createBeniHost,
  resolveDefaultUdsPath,
  apply as applyHost,
  name as hostPluginName,
  type BeniHostConfig,
  type BeniHostService,
  type CordisLikeContext,
} from "./host.js";
export {
  buildBeniAgentTools,
  buildBeniCompanionSystemPrompt,
  attachBeniAgentSession,
  apply as applyAgent,
  name as agentPluginName,
  inject as agentPluginInject,
  type BeniAgentConfig,
  type AgentToolDefinition,
  type BeniSessionHandle,
} from "./agent.js";
export {
  toConsoleDisplayItem,
  apply as applyConsoleBridge,
  name as consoleBridgePluginName,
  inject as consoleBridgeInject,
  type ConsoleBridgeConfig,
  type ConsoleDisplayItem,
  type DisplayImageAttachment,
} from "./console-bridge.js";
export * from "./client.js";
