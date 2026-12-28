#!/bin/bash
# Removes omarchy-island and gives Omarchy its own on-screen display back.
set -euo pipefail

# In a function, so bash has read all of it before the folder it is in goes away.
main() {
  local id=io.github.dhrubadc1.omarchy-island shell_json=~/.config/omarchy/shell.json edited

  systemctl --user disable --now omarchy-island.service 2>/dev/null || true
  rm -f ~/.config/systemd/user/omarchy-island.service ~/.local/bin/omarchy-island
  rm -rf "${XDG_CACHE_HOME:-$HOME/.cache}/omarchy-island"
  systemctl --user daemon-reload

  cp "$shell_json" "$shell_json.bak.$(date +%s)"
  cd ~
  omarchy plugin remove "$id" --yes
  omarchy plugin enable omarchy.osd
  # Removing a stand-in puts the original where it stood, but an OSD is no bar widget.
  edited=$(jq --arg id "$id" '
    .bar.layout |= map_values(if type == "array"
      then map(select((.id? // .) as $widget | $widget != $id and $widget != "omarchy.osd")) else . end)
  ' "$shell_json")
  printf '%s\n' "$edited" >"$shell_json"
  echo "Removed. Your bar layout before this is beside $shell_json."
}

main
exit
