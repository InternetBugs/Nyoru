#!/usr/bin/env bash
# Linux/WSL 原生包。默认包含桌面，--server-only 只构建后台和 CLI。
# 依赖：Node.js 22+ / pnpm / Rust stable，以及
#   sudo apt-get install -y libwebkit2gtk-4.1-dev build-essential curl wget file \
#     libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev patchelf
set -euo pipefail
cd "$(dirname "$0")/.."
kind=desktop
web=build
for opt in "$@"; do
  case "$opt" in
    --server-only) kind=server ;;
    --prebuilt-web) web=prebuilt ;;
    *) echo "Unknown option $opt" >&2; exit 2 ;;
  esac
done
[[ $(uname -s) == Linux ]] || { echo 'Build on Linux' >&2; exit 1; }
arch=$(uname -m)
case "$arch" in
  x86_64|aarch64) ;;
  *) echo "Unsupported architecture $arch" >&2; exit 1 ;;
esac
if [[ $web == build ]]; then
  pnpm install --frozen-lockfile
  pnpm build:web
fi
[[ -s apps/web/dist/index.html ]] || { echo 'Run pnpm build:web first' >&2; exit 1; }
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target/linux-$arch}"
bin="$CARGO_TARGET_DIR/release"
programs=(nyoru nyorud nyoru-worker nyoru-relay)
cargo build --locked --release -p nyoru -p nyorud -p nyoru-worker -p nyoru-relay
if [[ $kind == desktop ]]; then
  cargo build --locked --release --manifest-path apps/desktop/Cargo.toml
  programs+=(nyoru-desktop)
fi
version=$("$bin/nyoru" --version)
version=${version#nyoru }
[[ $version =~ ^[0-9]+[.][0-9]+[.][0-9]+$ ]]
name="Nyoru-$version-linux-$arch-$kind"
mkdir -p release
stage=$(mktemp -d "$CARGO_TARGET_DIR/nyoru-package.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
mkdir -p "$stage/$name/systemd"
for program in "${programs[@]}"; do
  install -m755 "$bin/$program" "$stage/$name/$program"
done
install -m644 deploy/linux/*.service "$stage/$name/systemd/"
install -m644 deploy/linux/README.md "$stage/$name/"
printf 'Nyoru %s\nLinux %s %s\n' "$version" "$arch" "$kind" > "$stage/$name/BUILD.txt"
(cd "$stage/$name" && sha256sum "${programs[@]}" systemd/*.service BUILD.txt README.md > SHA256SUMS)
archive="release/$name.tar.gz"
tar -C "$stage" -czf "$stage/package.tar.gz" "$name"
# Refuse to replace an earlier build of the same version.
(set -C; cat "$stage/package.tar.gz" > "$archive")
echo "built $archive"
