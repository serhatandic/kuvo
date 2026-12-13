# Executed by the system shell after authorization. No app code runs until
# the path is protected and the exact requesting build has been verified.
set -eu
program=$1
requirement=$2
digest=$3
shift 3
bundle=$2
[ "$program" = "$bundle/Contents/MacOS/kuvo" ]
parent=${bundle%/*}
while :; do
    [ -n "$parent" ] || parent=/
    # Only administrators can write the standard system Applications folder.
    if [ "$parent" = /Applications ] && [ "$(/usr/bin/stat -f %g "$parent")" = 80 ]; then
        mask=6002
    else
        mask=6022
    fi
    unsafe=$(/usr/bin/find -P "$parent" -prune \( ! -type d -o ! -user 0 -o -acl -o -perm +"$mask" \) -print)
    [ -z "$unsafe" ]
    [ "$parent" != / ] || break
    parent=${parent%/*}
done
for path in "$bundle" "$bundle/Contents" "$bundle/Contents/MacOS" "$program" "$bundle/Contents/Info.plist"; do
    [ ! -L "$path" ]
done
[ -f "$program" ]
unsafe=$(/usr/bin/find -P "$bundle" \( ! -user 0 -o -acl -o \( ! -type l -a -perm +6022 \) \) -print)
[ -z "$unsafe" ]
/usr/bin/codesign --verify --deep --strict "$bundle"
/usr/bin/codesign --verify "-R=$requirement" "$bundle"
/usr/bin/codesign --verify --strict "-R=$requirement" "$program"
details=$(/usr/bin/codesign -dv --verbose=4 "$program" 2>&1)
printf '%s\n' "$details" | /usr/bin/grep -Fxq "CDHash=$digest"
exec "$program" --put-in-place-as-admin "$@"
