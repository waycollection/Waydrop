#!/usr/bin/env bash
# Builds Waydrop and installs it for you alone, under ~/.local.
set -euo pipefail
cd "$(dirname "$0")"
cargo build --release -p waydrop
data=${XDG_DATA_HOME:-$HOME/.local/share}
install -Dm755 target/release/waydrop "$HOME/.local/bin/waydrop"
install -Dm644 data/waydrop.svg "$data/icons/hicolor/scalable/apps/waydrop.svg"
mkdir -p "$data/applications"
# Its whole path: launchers don't always look in ~/.local/bin.
sed "s#^Exec=waydrop#Exec=$HOME/.local/bin/waydrop#" data/waydrop.desktop > "$data/applications/waydrop.desktop"
update-desktop-database "$data/applications" 2>/dev/null || true
echo "Installed. Start it from your launcher, or with: waydrop"
