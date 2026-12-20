#!/usr/bin/env bash
# Validate a locally built artifact without installing services or using live SSH data.
set -euo pipefail
export LC_ALL=C
archive=$(realpath "$1")
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
name=$(basename "$archive" .tar.gz)
[[ $name == Nyoru-*-linux-"$(uname -m)"-* ]]
tar -C "$work" -xzf "$archive"
bin="$work/$name"
(cd "$bin" && sha256sum --check SHA256SUMS)
machine=$(readelf -h /bin/sh | grep 'Machine:')
for program in nyoru nyoru-worker nyorud nyoru-relay; do
  "$bin/$program" --version
  [[ $(readelf -h "$bin/$program" | grep 'Machine:') == "$machine" ]]
done
if [[ $name == *-desktop ]]; then
  test -x "$bin/nyoru-desktop"
  [[ $(readelf -h "$bin/nyoru-desktop" | grep 'Machine:') == "$machine" ]]
fi
# Redirect only the executable path for the static unit check. Do not start systemd.
for service in nyorud nyoru-worker nyoru-relay; do
  unit="$bin/systemd/$service.service"
  if [[ $service == nyoru-relay ]]; then
    grep -Fxq 'ExecStart=/opt/nyoru/nyoru-relay' "$unit"
  else
    grep -Fxq "ExecStart=/opt/nyoru/$service --data-dir /var/lib/nyoru" "$unit"
  fi
  sed "s|^ExecStart=/opt/nyoru/|ExecStart=$bin/|" "$unit" > "$work/$service.service"
done
systemd-analyze verify "$work/nyoru-worker.service" "$work/nyorud.service"
python="${NYORU_TEST_PYTHON:-target/ssh-fixture-venv/bin/python}"
"$python" -I -B tests/integration/e2e.py --bin-dir "$bin"
