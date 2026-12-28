#!/bin/bash
# Installs omarchy-island and puts it on the bar. Safe to run again: that is also
# how to update. Runs as you, never as root.
#
#   ./install.sh           use the prebuilt binary when it is checked and fits, else build
#   ./install.sh --build   always build from this source
set -euo pipefail

id=io.github.dhrubadc1.omarchy-island
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
plugin=~/.config/omarchy/plugins/$id
shell_json=~/.config/omarchy/shell.json
cache=${XDG_CACHE_HOME:-$HOME/.cache}/omarchy-island
cd "$here"

say() { printf '\e[1m%s\e[0m\n' "$*"; }
fail() { printf '%s\n' "$*" >&2; exit 1; }

[[ -f /usr/share/omarchy/shell/shell.qml ]] || fail "This needs Omarchy 4 or newer, with its Quickshell bar."
omarchy-shell shell ping >/dev/null || fail "The Omarchy shell is not running. Run this from your desktop session."
[[ -f $shell_json ]] || fail "$shell_json is missing. 'omarchy refresh shell' creates it."
pacman -Q gtk4 gtk4-layer-shell &>/dev/null || omarchy-pkg-add gtk4 gtk4-layer-shell
mkdir -p "$cache"

# The release binary, if this machine can run it and it is the one this commit names.
prebuilt() {
  [[ $(uname -m) == x86_64 && -f prebuilt.sha256 ]] || return 1
  local version
  version=$(jq -r .version manifest.json)
  say "Downloading omarchy-island $version"
  curl -fL --proto '=https' --progress-bar -o "$cache/omarchy-island" \
    "https://github.com/DhrubaDC1/omarchy-island/releases/download/v$version/omarchy-island" || return 1
  (cd "$cache" && sha256sum --check --quiet "$here/prebuilt.sha256") || return 1
  chmod +x "$cache/omarchy-island"
  [[ $("$cache/omarchy-island" --version) == "omarchy-island $version" ]] || return 1
  binary=$cache/omarchy-island
}

build() {
  command -v cargo >/dev/null || omarchy-pkg-add rust
  say "Building omarchy-island"
  # Outside this folder: the shell reloads its plugins whenever a file in here changes.
  CARGO_TARGET_DIR=$cache/target cargo build --release --locked
  binary=$cache/target/release/omarchy-island
}

binary=
[[ ${1:-} == --build ]] || prebuilt || say "No usable prebuilt binary."
[[ -n $binary ]] || build

install -Dm755 "$binary" ~/.local/bin/omarchy-island
install -Dm644 omarchy-island.service ~/.config/systemd/user/omarchy-island.service
if [[ $here != "$(realpath -m "$plugin")" ]]; then
  install -Dm644 -t "$plugin" manifest.json
  install -Dm644 -t "$plugin/plugin" plugin/*.qml
fi

say "Adding it to the bar"
backup=$shell_json.bak.$(date +%s)
cp "$shell_json" "$backup"
omarchy-shell shell rescanPlugins >/dev/null
for _ in {1..40}; do
  omarchy plugin list --json | jq -e --arg id "$id" 'any(.[]; .id == $id)' >/dev/null && break
  sleep 0.1
done
omarchy plugin enable "$id"
# One spacer on each side of the clock, so it stays centered while the island grows.
edited=$(jq --arg id "$id" '
  def others: map(select((.id? // .) != $id));
  .bar.layout |= map_values(if type == "array" then others else . end)
  | .bar.layout.centerBegin = (.bar.layout.centerBegin // []) + [{id: $id, side: "start"}]
  | .bar.layout.centerEnd = [{id: $id, side: "end"}] + (.bar.layout.centerEnd // [])
' "$shell_json")
printf '%s\n' "$edited" >"$shell_json"

systemctl --user daemon-reload
systemctl --user enable --quiet omarchy-island.service
systemctl --user restart omarchy-island.service

say "Done. Change the volume or play something."
echo "Your bar layout before this: $backup"
