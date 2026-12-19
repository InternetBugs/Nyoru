#!/usr/bin/env bash
# Linux/WSL 桌面构建（里程碑三「macOS/Linux 桌面」Linux 部分）。
# 依赖：Node.js 22+ / pnpm / Rust stable，以及
#   sudo apt-get install -y libwebkit2gtk-4.1-dev build-essential curl wget file \
#     libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev patchelf
set -euo pipefail
cd "$(dirname "$0")/.."
pnpm install --frozen-lockfile
pnpm build:web
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target/wsl-desktop}" cargo build --release -p nyoru-desktop
echo "built: ${CARGO_TARGET_DIR}/release/nyoru-desktop"
