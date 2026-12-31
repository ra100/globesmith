#!/bin/sh
# Installs GlobeSmith for the current user: the binary into ~/.local/bin and a
# desktop entry plus icon so it shows up in the application menu.
# Pass --uninstall to remove them again.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
bin_dir="${XDG_BIN_HOME:-$HOME/.local/bin}"
data_dir="${XDG_DATA_HOME:-$HOME/.local/share}"

if [ "${1:-}" = "--uninstall" ]; then
    rm -f "$bin_dir/globesmith" \
        "$data_dir/applications/globesmith.desktop" \
        "$data_dir/icons/hicolor/512x512/apps/globesmith.png"
    echo "GlobeSmith removed."
    exit 0
fi

# Up to version 0.8 the app was called Planet Gen; this replaces that install.
rm -f "$bin_dir/planet-gen" \
    "$data_dir/applications/planet-gen.desktop" \
    "$data_dir/icons/hicolor/512x512/apps/planet-gen.png"
mkdir -p "$bin_dir" "$data_dir/applications" "$data_dir/icons/hicolor/512x512/apps"
install -m 755 "$here/globesmith" "$bin_dir/globesmith"
install -m 644 "$here/globesmith.png" "$data_dir/icons/hicolor/512x512/apps/globesmith.png"
sed "s|^Exec=.*|Exec=$bin_dir/globesmith|" "$here/globesmith.desktop" \
    > "$data_dir/applications/globesmith.desktop"
command -v update-desktop-database >/dev/null 2>&1 \
    && update-desktop-database "$data_dir/applications" >/dev/null 2>&1 || true
echo "GlobeSmith installed to $bin_dir/globesmith"
