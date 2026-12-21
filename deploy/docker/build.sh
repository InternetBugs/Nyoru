#!/usr/bin/env bash
# Local build only. Set the target C compiler and linker when cross-compiling.
set -euo pipefail
cd "$(dirname "$0")/../.."
image=${1:?Usage: build.sh IMAGE [arm64|amd64]}
platform=${2:-arm64}
case "$platform" in
  arm64) target=aarch64-unknown-linux-musl ;;
  amd64) target=x86_64-unknown-linux-musl ;;
  *) echo 'Expected arm64 or amd64' >&2; exit 2 ;;
esac
revision=$(git rev-parse HEAD)
cargo build --locked --release --target "$target" -p nyoru -p nyorud -p nyoru-worker -p nyoru-relay
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
for program in nyoru nyorud nyoru-worker nyoru-relay; do
  binary="${CARGO_TARGET_DIR:-target}/$target/release/$program"
  if readelf -l "$binary" | grep 'INTERP'; then
    echo "Expected a static executable: $program" >&2
    exit 1
  fi
  install -m755 "$binary" "$stage/$program"
done
docker buildx build --platform "linux/$platform" --load --build-arg "REVISION=$revision" \
  --file deploy/docker/Dockerfile --tag "$image" "$stage"
test "$(docker image inspect --format '{{.Architecture}}' "$image")" = "$platform"
docker image inspect --format '{{.Id}} {{.Os}}/{{.Architecture}}' "$image"
