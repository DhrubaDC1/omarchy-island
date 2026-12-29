#!/bin/bash
# Installs omarchy-island and puts it on the bar. Safe to run again: that is also
# how to update. Runs as you, never as root.
set -euo pipefail

id=io.github.dhrubadc1.omarchy-island
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
plugin=~/.config/omarchy/plugins/$id
shell_json=~/.config/omarchy/shell.json
cache=${XDG_CACHE_HOME:-$HOME/.cache}
cd "$here"

say() { printf '\e[1m%s\e[0m\n' "$*"; }
fail() { printf '%s\n' "$*" >&2; exit 1; }

[[ -f /usr/share/omarchy/shell/shell.qml ]] || fail "This needs Omarchy 4 or newer, with its Quickshell bar."
omarchy-shell shell ping >/dev/null || fail "The Omarchy shell is not running. Run this from your desktop session."
[[ -f $shell_json ]] || fail "$shell_json is missing. 'omarchy refresh shell' creates it."
pacman -Q gtk4 gtk4-layer-shell &>/dev/null || omarchy-pkg-add gtk4 gtk4-layer-shell

# Built from this folder, so what runs is the source you can read here. Built outside
# it, because the shell reloads its plugins whenever a file in here changes.
command -v cargo >/dev/null || omarchy-pkg-add rust
mkdir -p "$cache"
target=$(mktemp -d "$cache/omarchy-island.XXXXXX")
trap 'rm -rf "$target"' EXIT
say "Building Tombolo (a minute or so)"
CARGO_TARGET_DIR=$target cargo build --release --locked

install -Dm755 "$target/release/omarchy-island" ~/.local/bin/omarchy-island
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
