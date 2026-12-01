---
translationKey: spec/clawspine-upgrade-rfc
sourceRevision: 2
---

# ClawSpine Universal Upgrade RFC

This specification defines how to evolve upstream **ClawSpine** from a lab-specific single-session launcher into a **morphology-agnostic, standard-installable, pose-optional, multi-principal DeepSeek Harness (DSH) Robot Harness** while maintaining **100% backward compatibility with existing PiPER dual arms and G1 / RoboDojo simulations** and keeping **OhMyBeni Day-1 hardware bring-up (G0–G10) completely unblocked**.

## Motivation & Goals {#overview}

ClawSpine v2 (`6051ecc`, `c0697f0`) established sound core abstractions (`BodyProtocol`, bounded waits, `RobotEventBridge`, resident body daemons), validated initially on dual arms (PiPER) and a simulated humanoid with world pose (G1/RoboDojo). Onboarding MONDO Beni—no world pose, wheel-legged chassis + gimbal + 14 RGBW LEDs + speaker, single exclusive SDK slot, and child-companion multi-principal safety—exposed six structural generality gaps.

Upgrading ClawSpine upstream across six incremental PRs lets manipulators, SLAM mobile bases, and pose-free companion robots share one standard DSH plugin base without forking runtimes.

```mermaid
flowchart LR
  subgraph ClawSpine["Upstream ClawSpine (Universal Robot Harness)"]
    BP["PR-1: BodyProtocol 2.1 + Conformance Suite"]
    UDS["PR-2: UdsBodyClient (spawn / connectOnly)"]
    EB["PR-3: Scoped EventBridge + voice-bridge"]
    PKG["PR-4: @clawspine/operate Standard Package"]
    KERN["PR-5: body-kernel (Pose-Optional MobileBodyAdapter)"]
    UI["PR-6: dsh-ui Panel Registry + BodyViewSource"]
    BP --> UDS --> EB --> PKG
    BP --> KERN
    BP --> UI
  end

  subgraph Robots["Multi-Morphology Bodies (Zero Cross-Dependency)"]
    PIPER["PiPER Dual-Arm daemon.py (spawn, unchanged)"]
    G1["G1 / RoboDojo Sim (body-kernel + mobile skills)"]
    BENI["OhMyBeni beni-daemon (connectOnly + Standalone Debug UI)"]
  end

  UDS <--> PIPER
  KERN <--> G1
  UDS <--> BENI
```

## Six Structural Gaps Found in Source Audit {#gaps-found}

Auditing `packages/dsh-bundle/cordis.patch.yml`, `packages/dsh-runtime/src/{native,body-protocol,body-plugin,event-bridge,mobile-body-adapter}.ts`, `scripts/check_dsh_compatibility.mjs`, and `patches/` confirmed six issues that must be solved at the root:

1. **Profile-Wide Session Pollution on Standard Install (Highest Severity)**:
   - `packages/dsh-bundle/cordis.patch.yml` disabled `llm-deepseek`, `tool-web`, and overrode `agent-default-model` to `clawspine-unconfigured`, breaking normal sessions in the same DSH profile.
   - `native.ts:117-118` registered robot tools and fact cards on global host `context`; `event-bridge.ts:232-263` treated the first agent as primary and ran fast-stop regexes across every session.
   - **Fix**: Split **Host (`.`)** and **Agent (`./agent`, mounted only inside robot presets)**, keep `cordis.patch.yml` strictly `insert`-only, and scope events and fast-stop solely to sessions with `./agent`.
2. **Dual Sources of Truth for Pause State**:
   - `native.ts` held local `stoppedReason / stopSource` latches while a resident daemon held `BodyState.mode`, desynchronizing independent Dashboard and DSH resume states.
   - **Fix**: Make **the daemon sole authority** (`BodyState.pause?: { by, reason, sinceMs }`), downgrade runtime latches to projections, add owner-disconnect grace (`onOwnerDisconnect: "hold" | "continue"`), and enforce that voice never authenticates resume.
3. **Beni Integration Seam vs. `MobileBodyAdapter`**:
   - `beni-daemon` already owns 50 Hz mixing, L1 safety, and goal scheduling, so Beni must connect via **`UdsBodyClient → mountBodyPlugin`** like PiPER rather than stacking `MobileBodyAdapter`.
   - Refactor `MobileBodyAdapter` into an in-process `body-kernel` + optional mobility skill pack (supporting pose-free bodies) and add a language-agnostic **BodyProtocol conformance suite**.
4. **Hard Runtime Coupling Beyond `peerDependencies`**:
   - `packages/dsh-runtime` hard-depended on three exact `0.2.2-rc.5` DSH packages and `workspace:*` links.
   - Against current stable `@deepseek-ai/dsh@0.2.2-rc.5` and `@deepseek-ai/cordis@4.1.0`, move hard deps out of core operate, self-bundle via esbuild, widen `engines.node` to `>=22`, separate lockfile checks from external `peerDependencies` (`<0.3.0`), and keep legacy `@clawspine/dsh-bundle` intact alongside new `@clawspine/operate`.
5. **Eliminating Two Upstream `0.2.2-rc.5` Patches by Fixing Usage**:
   - Supply real `header.cwd` on v2 robot sessions to drop `dsh-api-session-controller@0.2.2-rc.5.patch`.
   - Replace the two `connection.rpc.handle` call sites (`native.ts:86`, `dsh-ui/src/index.ts:81`) with `ctx.connection.fetch.register` to drop `dsh-client-connection@0.2.2-rc.5.patch` (pending patchless smoke verification).
6. **Layer Boundary Cleanup**:
   - Keep `principals` in deployment plugin config rather than `BodyManifest`; keep `authorization: "standing" | "per-skill"` orthogonal to `supervision`; treat `modalities` as UI/prompt metadata only; ensure ClawSpine never depends on OhMyBeni.

## Ownership Split Between ClawSpine & OhMyBeni {#ownership}

| Capability Domain | Upstream ClawSpine | OhMyBeni |
| --- | --- | --- |
| BodyProtocol 2.1 types, version negotiation & conformance suite | **Owns** | Implements server & passes conformance suite |
| `UdsBodyClient` (`spawn` / `connectOnly` + reconnect) | **Owns** | `beni-daemon` exposes UDS server |
| `EventBridge`, bounded-wait tools & `voice-bridge` | **Owns** | Consumes (`speech` channel) |
| `@clawspine/operate` package & 3 preset templates | **Owns** | Supplies Beni config rows & companion persona |
| `@clawspine/dsh-ui` operate components, registry & `BodyViewSource` | **Owns** | Contributes Beni operate panel via registry |
| Beni wire stack (PSK-TLS, Zenoh, WebRTC H.265/SEI, `topics.yaml`) | Untouched | **Owns** |
| `JoystickMixer`, `TxScheduler`, L1 Safety Governor, TTS/AEC | Untouched | **Owns** |
| Standalone zero-DSH Debug Cockpit (`debug` 89-topic lab) | Untouched | **Owns** |
| Principal-to-channel policy & guardian controls | Mechanism only | **Owns policy** |

## Six-PR Incremental Upgrade Plan {#pr-plan}

### PR-1: `BodyProtocol 2.1` Additive Extension & Conformance Suite

- **Files**: `packages/dsh-runtime/src/body-protocol.ts` + new language-agnostic conformance suite.
- **Additive Optional Fields (Zero Breaking Changes)**:
  - `BodyManifest`: `protocolVersion?`, `localization?: "world" | "relative" | "none"`, `modalities?`, `authorization?: "standing" | "per-skill"`, `envelopeEnforcement?: { hz, by }`.
  - `SkillSpec`: `tier?: "T0" | "T1" | "T2" | "T3"`, `roles?`, `onOwnerDisconnect?: "hold" | "continue"`.
  - `BodyState`: `pause?: { by, reason, sinceMs }`, `link?: { connected, staleMs }`, `health?: readonly { code, severity, text }[]`.
  - `BodyClient`: optional `speech?: { begin(); push(textDelta); end(); cancel() -> Promise<{ spokenText }> }`; optional `principal` / `authorizedBy` on `stop`/`resume`; `ok` alias on `CheckPlanResult`.

### PR-2: Promote Universal `UdsBodyClient` into `@clawspine/dsh-runtime`

- Promote `playground/tools/piper/body-client.mjs` to `@clawspine/dsh-runtime/uds-body-client` with explicit `spawn` (PiPER) and `connectOnly` (Beni) modes.
- Add `hello` version negotiation (auto-falling back to 2.0 for unchanged PiPER `daemon.py`), 1 s heartbeat, exponential reconnect backoff (0.2–5 s), `instanceId` comparison with `afterSeq` replay or restart `interrupt`, and strict non-replay of motion commands during disconnects.

### PR-3: Session Scoping, Multi-Principal Policy & `voice-bridge`

- Scope events and fast-stop strictly to sessions mounting `./agent`; remove "first agent is primary".
- Enforce asymmetric stop/resume (`stopAllowedSourceKinds` all; `resumeAllowedSourceKinds` authenticated UI only; voice never resumes) and map `BodyEvent(type="utterance")` via `MessageSourceMap`.
- Add `voice-bridge` streaming `agent/assistant-stream` deltas into `BodyClient.speech` and appending exact `spokenText` on interruption.
- Clean up 7 legacy hardcodings in `native.ts` & `body-plugin.ts`:

| Location | Legacy Hardcoding | Upgrade Resolution |
| --- | --- | --- |
| `native.ts:27` | Hardcoded `robotId = "g1-sim"` | Required or sourced from manifest |
| `native.ts:40-44, 338` | Hardcoded standing-auth `OPERATE_RULES` | Generated via `buildOperateFactCard` |
| `native.ts:86-101` | UI resume always tagged `"human"` | Derived from connection identity |
| `native.ts:148-153` | G1-specific non-operate prompts | Moved back to G1 platform package |
| `native.ts:251` | Latch keyed on boolean `bodyProtocol` | Projected from daemon `BodyState` |
| `native.ts:260` | Second body throws on resume registration | Indexed by `robotId` across APIs |
| `body-plugin.ts:242` | `look`/`stop`/`wait` name collision risk | Optional `toolPrefix` (empty default) |

### PR-4: Standard Patchless `@clawspine/operate` Package

- Create `packages/operate/` exporting `.` (host), `./agent`, `./client` with `insert`-only `cordis.patch.yml` and `robot-operate` / `robot-dev` / `robot-companion` presets.
- Switch to `ctx.connection.fetch.register` + real `cwd` to drop both rc.5 patches; self-bundle via esbuild; widen `engines.node >=22`; preserve legacy `@clawspine/dsh-bundle` untouched.

### PR-5: Pose-Optional `body-kernel` (Deferrable to P3)

- Extract `body-kernel` from `mobile-body-adapter.ts` keeping `createMobileBodyClient` compatible; make `pose` optional so pose-free bodies skip world geofences and `navigate`; expose `extraSkills`, `disableDefaultSkills`, and `checkSkill`.

### PR-6: `@clawspine/dsh-ui` Panel Registry & `BodyViewSource`

- Minimal additive extension to `packages/dsh-ui/src/`: add `registerPanel({ id, when, component })`, lazy-load 3D URDF views only when models exist, and consume `BodyViewSource` across DSH fetch routes and Beni WS.

## Compatibility Guarantees & 7 Merge Gates {#compatibility-and-gates}

### Backward Compatibility Commitments

- All new protocol fields are optional with defaults identical to `c0697f0`; all legacy export paths stay intact.
- G1 `body-adapter.ts` and PiPER `daemon.py` / `plugin.mjs` / `launch.mjs` run **without modification**.
- The only intentional behavior change narrows event/fast-stop scope to sessions mounting `./agent`.

### Seven Mandatory Pre-Merge Gates

1. **Unchanged Regression Suite**: `body-protocol.test.ts`, `mobile-body-adapter.test.ts`, `test_v2_e2e.mjs`, `manifest.test.mjs` all pass untouched.
2. **Dual Node Matrix**: `pnpm check` green on **Node 22** and **Node 24**.
3. **Tri-Backend Conformance**: PiPER mock, `MobileBodyAdapter`, and Beni mock all pass the BodyProtocol 2.1 conformance suite.
4. **Patchless Standard Install Smoke**: Clean `DSH_HOME` + unpatched `0.2.2-rc.5` installs tarball via `dsh plugin add`, opens session, exercises E-stop route, and asserts tool surface.
5. **Zero-Pollution Assertion**: Normal sessions in the same profile see zero robot tools, keep DeepSeek active, and typing `stop` never pauses the robot.
6. **Principal & State Sync Assertion**: Child voice cannot clear `PAUSED`; resuming in standalone Dashboard synchronizes DSH state automatically.
7. **Disconnect Safety Assertion**: Killing DSH soft-holds active motion goals within grace; killing daemon emits exactly one `interrupt` to the agent.

## Four Pre-Implementation Smoke Checks {#open-checks}

Verify these four static assumptions with a minimal smoke script before opening PR-3/PR-4:

1. Confirm `ctx.connection.fetch.register` works cleanly on unpatched DSH `0.2.2-rc.5`.
2. Confirm `dsh-agent-preset` isolates `./agent` tool registration strictly to sessions selecting that preset.
3. Verify how `dsh plugin add` resolves prerelease `peerDependencies` ranges.
4. Confirm existing ClawSpine workspace passes `pnpm check` cleanly on Node 22.

See [System Architecture & Design](../reference/architecture.md#roadmap) and [ADR Register & Beni Protocol Audit](./adr-and-protocol.md#adr-register).
