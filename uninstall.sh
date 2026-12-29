#!/bin/bash
# Removes omarchy-island and gives Omarchy its own on-screen display back.
set -euo pipefail

# In a function, so bash has read all of it before the folder it is in goes away.
main() {
  source "$(dirname "${BASH_SOURCE[0]}")/common.sh"
  omarchy-shell shell ping >/dev/null || fail "The Omarchy shell is not running. Run this from your desktop session."
  check_ours
  local backup
  backup=$shell_json.bak.$(date +%s)
  cp "$shell_json" "$backup"

  remove_spacers
  systemctl --user disable --now omarchy-island.service 2>/dev/null || true
  rm -f "$unit" "$program"
  rm -rf "${XDG_CACHE_HOME:-$HOME/.cache}/omarchy-island"
  systemctl --user daemon-reload
  cd ~
  omarchy plugin remove "$id" --yes
  echo "Removed. Your bar layout before this: $backup"
}

main
exit
