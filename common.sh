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

# How many times an ID is on the bar.
on_bar() {
  omarchy-shell shell listShellConfig |
    jq --arg id "$1" '[.bar.layout[]? | arrays[] | select((.id? // .) == $id)] | length'
}

# Waits until the shell has saved its last change and read everyone else's.
settled() {
  local try
  for try in {1..50}; do
    cmp -s <(jq -S . "$shell_json" 2>/dev/null) <(omarchy-shell shell listShellConfig | jq -S .) && return
    # Not noticed by itself, as with a file behind a link.
    if ((try == 20)); then omarchy-shell shell reloadConfig >/dev/null; fi
    sleep 0.1
  done
  fail "The Omarchy shell and $shell_json do not agree. Check that file for mistakes, then run this again."
}

# Asks the shell for one change to its config. Nothing here writes shell.json: the shell
# owns it, and makes each change in one step.
tell() {
  local reply
  settled
  reply=$(omarchy-shell shell "$@") || fail "The Omarchy shell did not answer. Run this again."
  [[ $reply == ok ]] || fail "The Omarchy shell refused a change to the bar: $reply"
}

# One spacer on each side of the clock, so it stays centered while the island grows. Both
# stay where they are if they are on the bar already.
add_spacers() {
  # The shell adds a widget only while its ID is not on the bar, so the first spacer goes
  # by another name while the second is added. Still there if an install stopped halfway.
  local held=$id.start
  (($(on_bar "$held") == 0)) || tell setBarWidget "$held" id "\"$id\"" '{}'
  if (($(on_bar "$id") >= 2)); then
    tell enablePlugin "$id" '{}'
  else
    tell enablePlugin "$id" '{"section":"centerBegin"}'
    tell setBarWidget "$id" side '"start"' '{}'
    tell setBarWidget "$id" id "\"$held\"" '{}'
    tell enablePlugin "$id" '{"section":"centerEnd","index":0}'
    tell setBarWidget "$held" id "\"$id\"" '{}'
  fi
  settled
  (($(on_bar "$id") >= 2 && $(on_bar "$held") == 0)) || fail "The bar did not change as expected. Run this again."
}

# Takes the spacers off and switches the plugin off. The shell then brings omarchy.osd back,
# but only if it was switched off for Tombolo and not by you: it keeps note of that.
remove_spacers() {
  local held=$id.start left
  (($(on_bar "$held") == 0)) || tell setPluginEnabled "$held" false
  left=$(on_bar "$id")
  while ((left > 0)); do
    # By another name first: the shell would put omarchy.osd in its place on the bar.
    tell setBarWidget "$id" id "\"$held\"" '{}'
    tell setPluginEnabled "$held" false
    settled
    left=$((left - 1))
    (($(on_bar "$id") == left && $(on_bar "$held") == 0)) || fail "The bar did not change as expected. Run this again."
  done
  tell setPluginEnabled "$id" false
  settled
}
