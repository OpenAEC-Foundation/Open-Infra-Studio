#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

case "$(uname -s)" in
  Darwin) ext=dylib; pre=lib; cfg="$HOME/Library/Application Support" ;;
  MINGW*|MSYS*|CYGWIN*) ext=dll; pre=; cfg="$APPDATA" ;;
  *) ext=so; pre=lib; cfg="${XDG_CONFIG_HOME:-$HOME/.config}" ;;
esac
configs=("$cfg")
flatpak="$HOME/.var/app/io.github.HakanSeven12.OpenCadStudio/config"
[ -d "$flatpak" ] && configs+=("$flatpak")

profile="${1:-release}"
folder="$profile"
[ "$profile" != dev ] || folder=debug
built="${CARGO_TARGET_DIR:-target}/$folder"
rustc_version="$(rustc --version)"
acadrust_source="$(awk '/^name = "acadrust"$/{f=1} f&&/^source = /{if ($0 ~ /^source = "git\+/) {gsub(/^source = "|"$/,""); print; exit} f=0}' Cargo.lock)"

install_plugin() {
  local config dest
  for config in "${configs[@]}"; do
    dest="$config/OpenCADStudio/plugins/$1"
    mkdir -p "$dest"
    rm -f "$dest"/*.so "$dest"/*.dll "$dest"/*.dylib
    cp "$built/${pre}$2.$ext" "$dest/"
    sed -e "s|__RUSTC_VERSION__|$rustc_version|" -e "s|__ACADRUST_SOURCE__|$acadrust_source|" "$3" > "$dest/plugin.toml"
    echo "Installed $1 in $dest"
  done
}

cargo build --profile "$profile" -p open-infra-gis -p open-infra-civiel
install_plugin openaec.open-infra open_infra plugin.toml
install_plugin openaec.open-infra-civiel open_infra_civiel civiel/plugin.toml
echo "rustc_version = \"$rustc_version\""
echo "acadrust_source = \"$acadrust_source\""
