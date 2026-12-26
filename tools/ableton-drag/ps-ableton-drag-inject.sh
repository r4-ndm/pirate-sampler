#!/bin/sh
# Inject the Pirate Sampler drag bridge into the running Ableton Live 13 process.
set -u
dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
wine="${WINE_ROOT:-/opt/ableton-wine}/bin/wine"
dll_win="Z:$(printf '%s' "$dir/ps_ableton_drag.dll" | sed 's|/|\\|g')"
exec "$wine" "$dir/ps_ableton_inject.exe" "Ableton Live 13 Beta.exe" "$dll_win" >/dev/null 2>&1
