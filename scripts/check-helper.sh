#!/bin/sh
# Whether a built Kuvo Helper can still ask macOS for what the agents and integrations under it reach.
# macOS holds the Helper responsible for everything it runs, and under the hardened runtime it refuses
# at once, without a question, where the Helper lacks the entitlement or the words to ask with.
#   scripts/check-helper.sh "<…/Kuvo Helper.app>"
set -eu

[ $# -eq 1 ] && [ -d "$1/Contents" ] || { echo 'Usage: scripts/check-helper.sh "<Kuvo Helper.app>"' >&2; exit 2; }
die() { echo "$1: $2" >&2; exit 1; }
signed=$(codesign -d --entitlements - --xml "$1" 2>/dev/null) || die "$1" "its signature can't be read."

while read -r entitlement words; do
    key=$(printf '%s' "$entitlement" | sed 's/\./\\./g')
    [ "$(printf '%s' "$signed" | plutil -extract "$key" raw -o - - 2>/dev/null)" = true ] ||
        die "$1" "it's signed without the entitlement $entitlement."
    for key in $words; do
        said=$(plutil -extract "$key" raw -o - "$1/Contents/Info.plist" 2>/dev/null) && [ -n "$said" ] ||
            die "$1" "its Info.plist says nothing for $key."
    done
done <<END
com.apple.security.automation.apple-events NSAppleEventsUsageDescription
com.apple.security.device.audio-input NSMicrophoneUsageDescription
com.apple.security.personal-information.calendars NSCalendarsFullAccessUsageDescription NSRemindersFullAccessUsageDescription
END
