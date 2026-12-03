#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEPS="$ROOT/target/sherpa-deps"
MODELS="$DEPS/models/kws"
SHERPA_VER="v2.0.3"
ORT_VER="1.28.2"

mkdir -p "$DEPS" "$MODELS"

download_if_missing() {
  local dest="$1"
  local url="$2"
  if [ ! -f "$dest" ]; then
    echo "[sherpa-fetch] Downloading $(basename "$dest")..."
    curl -fL --retry 3 --retry-delay 2 -o "${dest}.tmp" "$url"
    mv "${dest}.tmp" "$dest"
  fi
}

# 1. Bilingual zh-en 3M streaming KWS model (int8 quantized, ~5.2 MB) + Silero VAD (0.61 MB)
KWS_ARCHIVE="$DEPS/kws-zh-en-3M.tar.bz2"
KWS_EXTRACTED="$DEPS/sherpa-onnx-kws-zipformer-zh-en-3M-2025-12-20"
download_if_missing "$KWS_ARCHIVE" \
  "https://github.com/k2-fsa/sherpa-onnx/releases/download/kws-models/sherpa-onnx-kws-zipformer-zh-en-3M-2025-12-20.tar.bz2"
if [ ! -d "$KWS_EXTRACTED" ]; then
  tar -xjf "$KWS_ARCHIVE" -C "$DEPS"
fi

download_if_missing "$DEPS/silero_vad.onnx" \
  "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad.onnx"

# Assemble slim runtime model directory (~9 MB total)
for f in \
  encoder-epoch-13-avg-2-chunk-8-left-64.int8.onnx \
  decoder-epoch-13-avg-2-chunk-8-left-64.onnx \
  joiner-epoch-13-avg-2-chunk-8-left-64.int8.onnx \
  tokens.txt \
  en.phone; do
  if [ ! -f "$MODELS/$f" ]; then
    cp "$KWS_EXTRACTED/$f" "$MODELS/$f"
  fi
done
if [ ! -f "$MODELS/silero_vad.onnx" ]; then
  cp "$DEPS/silero_vad.onnx" "$MODELS/silero_vad.onnx"
fi

# English BPE second pass for short, otherwise unresolved default-name calls.
EN_MODEL=sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01
download_if_missing "$DEPS/$EN_MODEL.tar.bz2" \
  "https://github.com/k2-fsa/sherpa-onnx/releases/download/kws-models/$EN_MODEL.tar.bz2"
if [ ! -d "$DEPS/$EN_MODEL" ]; then
  tar -xjf "$DEPS/$EN_MODEL.tar.bz2" -C "$DEPS"
fi
mkdir -p "$MODELS/english"
for f in encoder-epoch-12-avg-2-chunk-16-left-64.int8.onnx \
         decoder-epoch-12-avg-2-chunk-16-left-64.onnx \
         joiner-epoch-12-avg-2-chunk-16-left-64.int8.onnx tokens.txt; do
  cp -p "$DEPS/$EN_MODEL/$f" "$MODELS/english/$f"
done

# 2. Prebuilt Apple static XCFrameworks (macOS + iOS) when on Darwin
if [ "$(uname -s)" = "Darwin" ]; then
  download_if_missing "$DEPS/macos-static.xcframework.zip" \
    "https://github.com/k2-fsa/sherpa-onnx/releases/download/xcframework/sherpa-onnx-${SHERPA_VER}-macos-static.xcframework.zip"
  if [ ! -d "$DEPS/macos-xcfw/sherpa-onnx.xcframework" ]; then
    unzip -q -o "$DEPS/macos-static.xcframework.zip" -d "$DEPS/macos-xcfw"
  fi

  download_if_missing "$DEPS/ort-macos.xcframework.zip" \
    "https://github.com/csukuangfj/onnxruntime-libs/releases/download/v${ORT_VER}/onnxruntime-macos-static-xcframework-${ORT_VER}.xcframework.zip"
  if [ ! -d "$DEPS/ort-macos-xcfw/onnxruntime.xcframework" ]; then
    unzip -q -o "$DEPS/ort-macos.xcframework.zip" -d "$DEPS/ort-macos-xcfw"
  fi

  download_if_missing "$DEPS/ios-static.xcframework.zip" \
    "https://github.com/k2-fsa/sherpa-onnx/releases/download/xcframework/sherpa-onnx-${SHERPA_VER}-ios-static.xcframework.zip"
  if [ ! -d "$DEPS/ios-xcfw/sherpa-onnx.xcframework" ]; then
    unzip -q -o "$DEPS/ios-static.xcframework.zip" -d "$DEPS/ios-xcfw"
  fi

  download_if_missing "$DEPS/ort-ios.xcframework.zip" \
    "https://github.com/csukuangfj/onnxruntime-libs/releases/download/v${ORT_VER}/onnxruntime-ios-static-xcframework-${ORT_VER}.xcframework.zip"
  if [ ! -d "$DEPS/ort-ios-xcfw/onnxruntime.xcframework" ]; then
    unzip -q -o "$DEPS/ort-ios.xcframework.zip" -d "$DEPS/ort-ios-xcfw"
  fi
fi

echo "[sherpa-fetch] Ready: $MODELS"
du -sh "$MODELS"
