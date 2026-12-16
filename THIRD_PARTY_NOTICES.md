# Third-Party Notices & Attributions

OhMyBeni is licensed under the **GNU Lesser General Public License v3.0 or later (LGPL-3.0-or-later)** (see [`LICENSE`](./LICENSE) and [`COPYING`](./COPYING)).

This repository incorporates or adapts design constants, procedural geometry, and protocol specifications from the following open-source projects:

## `vinaybothra/beni-3d-web` (MIT License)

The procedural Three.js 3D Beni digital twin rig, MJCF-matched dimensions, two-link leg inverse kinematics, and 14-LED eye diffuser shader in [`apps/dashboard/src/three/beniModel.ts`](./apps/dashboard/src/three/beniModel.ts) are adapted for TypeScript and live SDK telemetry from [`vinaybothra/beni-3d-web`](https://github.com/vinaybothra/beni-3d-web) (`beni-model.js`):

> Copyright (c) 2026 Vinay Bothra  
> Licensed under the MIT License.

## `Mondo-Robotics/Open-Beni` (MIT License)

Robot link geometry, wheel radius, track width, and joint axis constants in [`crates/beni-protocol/src/localization.rs`](./crates/beni-protocol/src/localization.rs) and MuJoCo evaluation references in [`crates/beni-odom`](./crates/beni-odom) follow the official URDF/MJCF specifications from [`Mondo-Robotics/Open-Beni`](https://github.com/Mondo-Robotics/Open-Beni).

## `Mondo-Robotics/Beni-SDK`

Wire protocol topic registries (`spec/topics.yaml`), HMS fault definitions, and LAN pairing/TLS/Zenoh/WebRTC procedures are derived from the official [`Mondo-Robotics/Beni-SDK`](https://github.com/Mondo-Robotics/Beni-SDK) protocol documentation.

## `NJU-SOARLAB/ClawSpine` & `NJU-SOARLAB/soar-devflow`

The BodyProtocol 2.1 embodied-agent integration layer (`packages/clawspine-beni`) targets [`NJU-SOARLAB/ClawSpine`](https://github.com/NJU-SOARLAB/ClawSpine) and DeepSeek Harness (`@deepseek-ai/dsh`). Documentation gates and institutional assets follow [`NJU-SOARLAB/soar-devflow`](https://github.com/NJU-SOARLAB/soar-devflow) (MIT License).

## `OpenSpaceDive` (`dsh-spacedive`, MIT License)

The optional overlapped streaming visual-motor pipeline, newer-wins preemption semantics, and incremental line-based command parser in [`crates/beni-daemon/src/streaming/`](./crates/beni-daemon/src/streaming/) adapt design patterns from `OpenSpaceDive` (`dsh-spacedive`, MIT License).
