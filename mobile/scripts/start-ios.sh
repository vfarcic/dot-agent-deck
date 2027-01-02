#!/usr/bin/env bash
# Installs a simulator build on an iPhone simulator, starts the app, waits until
# its page shows the version, and takes a screenshot. Needs a Mac with Xcode.
#
#   DAD_VERSION=X.Y.Z mobile/scripts/start-ios.sh <app> <screenshot.png>
set -euo pipefail

app=$1 screenshot=$2
version=${DAD_VERSION:?set it to the version the app was built with}
scripts=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$(dirname "$screenshot")"

plist() { /usr/libexec/PlistBuddy -c "Print :$1" "$app/Info.plist"; }
id=$(plist CFBundleIdentifier)
built=$(plist CFBundleShortVersionString)
# An iOS version is three numbers, so the CLI leaves out the rest.
if [ "$built" != "${version%%[-+]*}" ]; then
  echo "the app is version $built, not $version" >&2
  exit 1
fi

device=$(xcrun simctl list devices available -j | jq -r '
  [.devices | to_entries[] | select(.key | contains("SimRuntime.iOS")) | .value[]
   | select(.name | startswith("iPhone"))] | last | .udid // empty')
if [ -z "$device" ]; then
  echo "no iPhone simulator is installed" >&2
  exit 1
fi
xcrun simctl bootstatus "$device" -b
xcrun simctl install "$device" "$app"
xcrun simctl launch "$device" "$id"

# A simulator has no command that reads the screen, so this reads the picture.
# The program goes into a directory of this run's own, in an ignored folder of
# the checkout: a fixed path in a shared one could be replaced before it runs.
mkdir -p "$scripts/../src-tauri/target"
helper=$(mktemp -d "$scripts/../src-tauri/target/read-image.XXXXXX")
trap 'rm -rf "$helper"' EXIT
swiftc -o "$helper/read-image" "$scripts/read-image.swift"
for _ in $(seq 30); do
  xcrun simctl io "$device" screenshot "$screenshot"
  text=$("$helper/read-image" "$screenshot")
  if [[ $text == *"Version $built"* ]]; then
    exit 0
  fi
  sleep 2
done
echo "the app did not show \"Version $built\"; its log:" >&2
xcrun simctl spawn "$device" log show --last 3m --predicate 'process == "DOT Deck"' | tail -n 300 >&2
exit 1
