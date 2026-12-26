#!/bin/sh
# install.sh            installs HDM for the current user (no root rights needed), or updates it
# install.sh uninstall  removes it again; your downloads, list and settings stay
set -e
cd "$(dirname "$0")"
# Started inside a distrobox container: HDM belongs on the computer itself, next to the browser.
if [ -e /run/.containerenv ] && command -v distrobox-host-exec >/dev/null; then exec distrobox-host-exec "$PWD/$(basename "$0")" "$@"; fi
bin=$HOME/.local/bin; share=${XDG_DATA_HOME:-$HOME/.local/share}; config=${XDG_CONFIG_HOME:-$HOME/.config}
menu=$share/applications/hadali.hdm.desktop; icon=$share/icons/hicolor/128x128/apps/hadali.hdm.png

# A running copy is asked to end first, so that nothing is half replaced.
for p in $(pgrep -u "$(id -u)" -x hdm); do [ "$(readlink "/proc/$p/exe" | sed 's/ (deleted)$//')" = "$bin/hdm" ] && kill "$p"; done
sleep 1

if [ "$1" = uninstall ]; then
  rm -f "$bin/hdm" "$menu" "$icon"
  rm -rf "$HOME/.local/share/hdm/extension" "$HOME/.local/share/hdm/firefox"
  rm -f "$HOME/.mozilla/native-messaging-hosts/hadali.hdm.helper.json"
  for browser in net.imput.helium google-chrome chromium microsoft-edge BraveSoftware/Brave-Browser vivaldi; do
    rm -f "$config/$browser/NativeMessagingHosts/hadali.hdm.helper.json"
  done
  echo "HDM is removed. Your list and settings are still in $share/hdm"
  exit
fi

mkdir -p "$bin" "$HOME/.local/share/hdm"
install -Dm755 hdm "$bin/.hdm.new" && mv "$bin/.hdm.new" "$bin/hdm"
rm -rf "$HOME/.local/share/hdm/extension" && cp -r extension "$HOME/.local/share/hdm/extension"
rm -rf "$HOME/.local/share/hdm/firefox" && cp -r firefox "$HOME/.local/share/hdm/firefox"
install -Dm644 hadali.hdm.png "$icon"
mkdir -p "$(dirname "$menu")" && sed "s|^Exec=.*|Exec=$bin/hdm|" hadali.hdm.desktop > "$menu"
command -v ffmpeg >/dev/null || echo "Please also install ffmpeg. HDM needs it to join picture and sound of videos."
"$bin/hdm" --connect || true
echo "HDM is installed. You find it in the app menu."
