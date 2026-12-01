# OhMyBeni Cross-Platform Build & Verification Makefile (macOS arm64 & Linux)

UNAME_S := $(shell uname -s)
ifeq ($(UNAME_S),Darwin)
  export OPENSSL_DIR ?= /opt/homebrew/opt/openssl@3
  export PKG_CONFIG_PATH ?= /opt/homebrew/opt/opus/lib/pkgconfig
endif

.PHONY: all submodules check-submodules build-rust test-rust build-ts test-ts verify-e2e verify-docs deploy-docs deploy-dashboard dsh-setup run-mock run-mock-dsh run-probe-mock run-ros2-bridge codegen

all: build-rust build-ts

submodules:
	git submodule update --init --recursive

check-submodules:
	@node -e 'const fs=require("fs"); const cs=JSON.parse(fs.readFileSync("third_party/ClawSpine/package.json","utf8")); const beni=JSON.parse(fs.readFileSync("packages/clawspine-beni/package.json","utf8")); const dsh=cs.devDependencies["@deepseek-ai/dsh"]; if(!dsh||!fs.existsSync("third_party/Beni-SDK/docs/protocol-reference.md")) process.exit(1); console.log("Submodules OK: ClawSpine v"+cs.version+" (DSH "+dsh+"), clawspine-beni peer="+beni.peerDependencies["@deepseek-ai/dsh-base"]+", Beni-SDK docs present");'

codegen:
	python3 scripts/extract_topics.py

build-rust:
	cargo build --workspace

test-rust:
	cargo test --workspace

build-ts:
	npm run build && npm run typecheck

test-ts:
	npm run test

verify-e2e: build-rust build-ts
	node scripts/verify_e2e_stack.mjs

verify-docs:
	python3 .agents/skills/soar-devflow-docs/scripts/check_docs.py --check
	cd docs/site && npm run build

deploy-docs:
	python3 .agents/skills/soar-devflow-docs/scripts/check_docs.py --check
	cd docs/site && DOCS_BASE=$${DOCS_BASE:-/oh-my-beni/} npm run build

deploy-dashboard:
	npm --workspace @ohmybeni/dashboard run typecheck
	DASHBOARD_BASE=$${DASHBOARD_BASE:-/} npm --workspace @ohmybeni/dashboard run build

verify: test-rust test-ts verify-e2e verify-docs

dsh-setup: build-ts
	node scripts/bootstrap_ohmybeni_dsh.mjs

run-mock: build-rust build-ts
	./target/debug/beni-daemon daemon --mock --host 127.0.0.1 --port 8765

run-mock-dsh: build-rust build-ts
	./target/debug/beni-daemon daemon --mock --dsh --host 127.0.0.1 --port 8765

run-probe-mock: build-rust
	./target/debug/beni-daemon probe --mock --sniff-secs 3 --test-voice

run-ros2-bridge: build-rust
	./target/debug/beni-ros2-bridge --daemon-url http://127.0.0.1:8765 --domain-id $${ROS_DOMAIN_ID:-0}
