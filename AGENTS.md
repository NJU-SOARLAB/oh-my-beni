# OhMyBeni

OhMyBeni is the workspace for Mondo Beni robot SDK verification, real-time monitoring/debugging dashboard, DeepSeek Harness (DSH) embodied agent integration, and child-companion interaction.

Reference checkouts under `third_party/` (managed as HTTPS Git submodules in `.gitmodules`; do not mix project code into external repositories):
- `third_party/Beni-SDK/`: Upstream Mondo Beni SDK documentation and protocol reference (`Mondo-Robotics/Beni-SDK`).
- `third_party/ClawSpine/`: Upstream public ClawSpine v2 DSH robotics harness (`NJU-SOARLAB/ClawSpine`, pinned to verified `DSH 0.2.2-rc.5` release tag `v0.2.0`).

## Engineering Workflow (SOAR DevFlow)

This repository uses [SOAR DevFlow](https://github.com/NJU-SOARLAB/soar-devflow) for project tracking and technical documentation:

- **Pre-Work Task Gate (Required)**: Before starting any substantive feature, performance optimization, cross-module refactor, or non-trivial bugfix, load skill `soar-devflow-tasks` first—check remote tasks to avoid duplicates, register a task via `create_task.py` (or append to the configured rolling minor-fix doc for tiny fixes), and after delivery run `sync_tasks.py` and `notify_delivery.py`. Pure Q&A does not create tasks; recording a plan does not authorize implementation or deployment.
- **Project Configs**: Task settings live in `.soar-devflow/tasks.json` (or legacy `docs/development_management/registry.json`); notification settings live in `.soar-devflow/notifications.json`. In multi-repo workspaces, run scripts from the target sub-repo or pass `--config`.
- **Docs Site & Tutorials**: When editing `docs/site/`, guides, references, or specs, load skill `soar-devflow-docs` and run `check_docs.py --check` before finishing.
- **macOS App Release Convention (Default)**: Whenever the standalone macOS App (`apps/macos/`) is modified or rebuilt, always install the updated `OhMyBeni.app` to `/Applications/OhMyBeni.app` and pin it in the macOS Dock (`scripts/macos/build_macos_all.sh` runs `scripts/macos/install_macos_dock.sh` automatically by default; pass `INSTALL_TO_DOCK=0` or `--no-install` only for headless CI).
- **iOS / iPadOS CLI Auto-Deploy Convention (Default)**: Whenever the Universal iOS / iPadOS App (`apps/ios/`, or shared `apps/dashboard/` / `crates/beni-mobile-ffi/` changes targeting mobile) is modified or rebuilt, always build and install directly from the CLI onto all connected physical iPhones and iPads via `scripts/ios/deploy_ios_devices.sh` (`scripts/ios/build_ios_all.sh` runs it automatically by default; pass `INSTALL_TO_DEVICES=0` or `--no-install` only for headless CI). Never ask the user to open Xcode to build or install.
- **Integrity Rules**: Never commit credentials (especially Beni SDK pairing JSON / private keys). Native tasks track real completion—keep native tasks open (`待人工验收` / `review`) whenever human judgment, UI/UX feel, or hardware verification is still required.
