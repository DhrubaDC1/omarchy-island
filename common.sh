# Shared by install.sh and uninstall.sh.
id=io.github.dhrubadc1.omarchy-island
shell_json=~/.config/omarchy/shell.json
unit=~/.config/systemd/user/omarchy-island.service
program=~/.local/bin/omarchy-island

say() { printf '\e[1m%s\e[0m\n' "$*"; }
fail() { printf '%s\n' "$*" >&2; exit 1; }

# Stops unless the service and program in place are ones this installer wrote, unchanged.
check_ours() {
  if [[ -e $unit || -L $unit ]]; then
    # Every version of omarchy-island.service so far. Add the old one here when it changes.
    case $(sha256sum "$unit" 2>/dev/null) in
      795b4fe2c130* | 4d57b56b19ca*) ;;
      *) fail "$unit is not the one Tombolo installs, so nothing was changed.
If it has your own settings, move them to a drop-in with 'systemctl --user edit omarchy-island',
which Tombolo never touches. Then remove that file and run this again." ;;
    esac
  fi
  if [[ -e $program || -L $program ]] && ! grep -qaF 'A dynamic island for the Omarchy bar' "$program"; then
    fail "$program is a different program, so nothing was changed. Move it away and run this again."
  fi
}

# Applies a jq program to shell.json, which the shell and other tools write too. The new
# file replaces the old one whole, and only if that is still the one the edit was made from.
# Repeats until neither the file nor the running shell has anything left to change.
edit_shell_json() {
  local file before after running new
  file=$(readlink -f "$shell_json")
  same() { [[ $(jq -S . <<<"$1") == "$(jq -S --arg id "$id" "$2" <<<"$1")" ]]; }
  for _ in {1..50}; do
    before=$(<"$file")
    # Empty for a moment while something else writes it in place.
    if ! jq -e 'type == "object"' <<<"$before" &>/dev/null; then
      sleep 0.1
      continue
    fi
    if same "$before" "$1"; then
      running=$(omarchy-shell shell listShellConfig)
      same "$running" "$1" && return
      omarchy-shell shell reloadConfig >/dev/null
    else
      after=$(jq --arg id "$id" "$1" <<<"$before")
      new=$(mktemp "$file.XXXXXX")
      printf '%s\n' "$after" >"$new"
      chmod --reference="$file" "$new"
      sync "$new"
      if [[ $(<"$file") == "$before" ]]; then
        mv -f "$new" "$file"
        omarchy-shell shell reloadConfig >/dev/null
      else
        rm -f "$new"
      fi
    fi
    sleep 0.1
  done
  fail "$shell_json is unreadable, or keeps changing. It was left as it is."
}
