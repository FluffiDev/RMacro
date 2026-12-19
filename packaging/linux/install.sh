#!/bin/sh
# Installs RMacro for the current user: binary, icon and app-menu entry.
# Usage: packaging/linux/install.sh [path/to/RMacro]    (default: dist/RMacro)
# Uninstall: packaging/linux/install.sh --uninstall
set -e
root="$(cd "$(dirname "$0")/../.." && pwd)"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
bin="$HOME/.local/bin"

if [ "$1" = "--uninstall" ]; then
    rm -f "$bin/RMacro" "$data/applications/rmacro.desktop" \
        "$data/icons/hicolor/256x256/apps/rmacro.png" "$data/icons/hicolor/512x512/apps/rmacro.png"
    echo "RMacro removed."
    exit 0
fi

binary="${1:-$root/dist/RMacro}"
[ -x "$binary" ] || binary="$root/target/release/RMacro"
[ -x "$binary" ] || { echo "No RMacro binary found. Build it with: cargo build --release" >&2; exit 1; }

install -Dm755 "$binary" "$bin/RMacro"
install -Dm644 "$root/assets/icon-256.png" "$data/icons/hicolor/256x256/apps/rmacro.png"
install -Dm644 "$root/assets/icon.png" "$data/icons/hicolor/512x512/apps/rmacro.png"
sed "s|^Exec=.*|Exec=$bin/RMacro|" "$root/packaging/linux/rmacro.desktop" \
    > "$data/applications/rmacro.desktop"
chmod 644 "$data/applications/rmacro.desktop"

command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$data/icons/hicolor" 2>/dev/null || true
command -v update-desktop-database >/dev/null && update-desktop-database -q "$data/applications" 2>/dev/null || true
echo "Installed: $bin/RMacro (RMacro is now in your app launcher)."
