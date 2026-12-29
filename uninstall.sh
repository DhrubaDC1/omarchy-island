#!/bin/bash
# Removes omarchy-island and gives Omarchy its own on-screen display back.
set -euo pipefail

# In a function, so bash has read all of it before the folder it is in goes away.
main() {
  source "$(dirname "${BASH_SOURCE[0]}")/common.sh"
  check_ours
  local backup
  backup=$shell_json.bak.$(date +%s)
  cp "$shell_json" "$backup"

  # Off the bar first. The shell would otherwise put omarchy.osd where a spacer was, and an
  # OSD is no bar widget. Switching the plugin off then brings omarchy.osd back.
  edit_shell_json '
    .bar.layout |= map_values(if type == "array" then map(select((.id? // .) != $id)) else . end)
    | if any(.plugins[]?; .id? == $id) then . else .plugins += [{id: $id}] end
  '
  systemctl --user disable --now omarchy-island.service 2>/dev/null || true
  rm -f "$unit" "$program"
  rm -rf "${XDG_CACHE_HOME:-$HOME/.cache}/omarchy-island"
  systemctl --user daemon-reload
  cd ~
  omarchy-shell shell setPluginEnabled "$id" false >/dev/null
  omarchy plugin remove "$id" --yes
  omarchy plugin enable omarchy.osd
  echo "Removed. Your bar layout before this: $backup"
}

main
exit
