#!/bin/bash
# Tests check_ours in a home folder of its own.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
export HOME=$(mktemp -d)
trap 'rm -rf "$HOME"' EXIT
mkdir -p "$HOME"/{.config/systemd/user,.local/bin}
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

echo "check_ours works"
