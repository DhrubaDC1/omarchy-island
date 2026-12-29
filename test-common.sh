#!/bin/bash
# Tests common.sh in a home folder of its own, with a stand-in for the shell.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
export HOME=$(mktemp -d)
trap 'rm -rf "$HOME"' EXIT
mkdir -p "$HOME"/{bin,dotfiles,.config/omarchy,.config/systemd/user,.local/bin}
printf '#!/bin/bash\n[[ $2 != listShellConfig ]] || cat ~/.config/omarchy/shell.json\n' >"$HOME/bin/omarchy-shell"
chmod +x "$HOME/bin/omarchy-shell"
PATH=$HOME/bin:$PATH
source "$here/common.sh"
refuses() { ! (check_ours) &>/dev/null || { echo "accepted $1"; exit 1; }; }

check_ours
cp "$here/omarchy-island.service" "$unit"
check_ours || { echo "common.sh does not know this omarchy-island.service"; exit 1; }
echo 'Environment=MINE=1' >>"$unit"; refuses "an edited service"
ln -sf /dev/null "$unit"; refuses "a masked service"
ln -sf /nowhere "$unit"; refuses "a dangling link"
rm "$unit"
echo 'something else' >"$program"; refuses "another program"
rm "$program"

# A linked shell.json stays a link, and keeps its mode.
real=$HOME/dotfiles/shell.json
echo '{"n":{}}' >"$real"; chmod 640 "$real"; ln -s "$real" "$shell_json"
edit_shell_json '.ours = $id'
[[ -L $shell_json && $(stat -c %a "$real") == 640 && $(jq -r .ours "$real") == "$id" ]]

# Another program adds 60 keys, each a read and a replace, while edits go in and come out.
for n in {1..60}; do
  until jq -e --arg n "$n" '.n | has($n)' "$real" >/dev/null; do
    jq --arg n "$n" '.n[$n] = 1' "$real" >"$HOME/other" && mv "$HOME/other" "$real"
  done
  sleep 0.02
done &
for _ in {1..12}; do
  edit_shell_json '.ours = "in"'
  edit_shell_json 'del(.ours)'
done
wait
[[ $(jq '.n | length' "$real") == 60 ]] || { echo "lost another program's change"; exit 1; }

# The file is replaced, never written in place, so stopping halfway leaves a whole one.
ln "$real" "$HOME/before"
edit_shell_json '.ours = "in"'
[[ $(jq 'has("ours")' "$HOME/before") == false && $(jq 'has("ours")' "$real") == true ]] || { echo "wrote in place"; exit 1; }
[[ -z $(find "$HOME/dotfiles" -name 'shell.json.*') ]] || { echo "left a temporary file"; exit 1; }

echo '{ broken' >"$real"
! (edit_shell_json '.ours = 1') &>/dev/null
[[ $(<"$real") == '{ broken' ]]
echo "common.sh works"
