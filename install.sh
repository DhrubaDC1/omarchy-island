#!/bin/bash
# Installs omarchy-island and puts it on the bar. Safe to run again: that is also
# how to update. Runs as you, never as root.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
cache=${XDG_CACHE_HOME:-$HOME/.cache}
cd "$here"
source ./common.sh
plugin=~/.config/omarchy/plugins/$id

[[ -f /usr/share/omarchy/shell/shell.qml ]] || fail "This needs Omarchy 4 or newer, with its Quickshell bar."
omarchy-shell shell ping >/dev/null || fail "The Omarchy shell is not running. Run this from your desktop session."
[[ -f $shell_json ]] || fail "$shell_json is missing. 'omarchy refresh shell' creates it."
check_ours
updating=$(systemctl --user is-active omarchy-island.service || true)
pacman -Q gtk4 gtk4-layer-shell &>/dev/null || omarchy-pkg-add gtk4 gtk4-layer-shell

# Built from this folder, so what runs is the source you can read here. Built outside
# it, because the shell reloads its plugins whenever a file in here changes.
command -v cargo >/dev/null || omarchy-pkg-add rust
mkdir -p "$cache"
target=$(mktemp -d "$cache/omarchy-island.XXXXXX")
trap 'rm -rf "$target"' EXIT
say "Building Tombolo (a minute or so)"
CARGO_TARGET_DIR=$target cargo build --release --locked

check_ours # Again: the build took a while.
install -Dm755 "$target/release/omarchy-island" "$program"
cmp -s omarchy-island.service "$unit" || install -Dm644 omarchy-island.service "$unit"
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
# One spacer on each side of the clock, so it stays centered while the island grows. Both
# stay where they are if they are on the bar already.
edit_shell_json '
  def island: select(type == "object" and .id == $id);
  def others: map(select((.id? // .) != $id));
  if [.bar.layout[]? | arrays[] | island.side] | contains(["start"]) and contains(["end"]) then .
  else
    .bar.layout |= map_values(if type == "array" then others else . end)
    | .bar.layout.centerBegin = (.bar.layout.centerBegin // []) + [{id: $id, side: "start"}]
    | .bar.layout.centerEnd = [{id: $id, side: "end"}] + (.bar.layout.centerEnd // [])
  end
'

systemctl --user daemon-reload
systemctl --user enable --quiet omarchy-island.service
systemctl --user restart omarchy-island.service

if [[ $updating == active ]]; then
  say "Restarting the shell, which keeps a plugin's old code until then"
  omarchy restart shell || echo "Run 'omarchy restart shell' later to finish the update."
fi

say "Done. Change the volume or play something."
echo "Your bar layout before this: $backup"
