#!/usr/bin/env bash
# Installs an APK on the connected Android device or emulator, starts the app,
# waits until its page shows the version, and takes a screenshot.
#
#   DAD_VERSION=X.Y.Z mobile/scripts/start-android.sh <apk> <screenshot.png>
set -euo pipefail

apk=$1 screenshot=$2
version=${DAD_VERSION:?set it to the version the app was built with}
root=$(cd "$(dirname "$0")/.." && pwd)
id=$(jq -r .identifier "$root/src-tauri/tauri.conf.json")
mkdir -p "$(dirname "$screenshot")"

adb install -r "$apk"
installed=$(adb shell dumpsys package "$id" | tr -d '\r' | sed -n 's/^ *versionName=//p')
if [ "$installed" != "$version" ]; then
  echo "the installed app is version $installed, not $version" >&2
  exit 1
fi
adb shell am start -W -n "$id/.MainActivity"

# The text on the screen, the web page's included.
shown=
for _ in $(seq 30); do
  screen=$(adb exec-out uiautomator dump /dev/tty 2>/dev/null || true)
  if [[ $screen == *"Version $version"* ]]; then
    shown=1
    break
  fi
  sleep 2
done
adb exec-out screencap -p > "$screenshot"
if [ -z "$shown" ]; then
  echo "the app did not show \"Version $version\"; its log:" >&2
  adb logcat -d -t 300 >&2
  exit 1
fi
