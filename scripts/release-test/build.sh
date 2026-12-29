#!/bin/bash
# Compiler substitutes for test_release_ship.py. Keep real signing, archives and checks.
set -euo pipefail
# What a test has happen while a compiler runs.
[[ ! -x "$HOME/compiling" || ${1:-} == check* ]] || "$HOME/compiling" "$(basename "$0" .sh)"
case "$(basename "$0")" in
rust-release.sh)
    [[ $1 != check* ]] || exit 0
    [[ -d "$KUVO_BIG_TURNS" ]]
    commit=$(git rev-parse HEAD)
    echo "const char *stamp = \"$commit $1\"; int main(void){return 0;}" | clang -x c - -o "$HOME/program"
    for cpu in aarch64 x86_64; do
        for platform in apple-darwin unknown-linux-musl pc-windows-gnullvm; do
            dir="$OUT/$1/programs/rust-program-$cpu-$platform"
            mkdir -p "$dir"
            case "$platform" in
                apple*) cp "$HOME/program" "$dir/kuvo-box"; cp "$HOME/program" "$dir/kuvo-keeper" ;;
                unknown*)
                    printf '\177ELF\002\001%012d' 0 > "$dir/kuvo-box"
                    if [[ $cpu == aarch64 ]]; then printf '\267\0'; else printf '>\0'; fi >> "$dir/kuvo-box"
                    echo "$commit $1" >> "$dir/kuvo-box"
                    cp "$dir/kuvo-box" "$dir/kuvo-keeper" ;;
                pc*)
                    python3 - "$dir" "$cpu" "$commit $1" <<'PY'
import pathlib, sys
folder, cpu, stamp = sys.argv[1:]
pe = b'MZ'+bytes(58)+b'@\0\0\0PE\0\0'+(b'\x64\x86' if cpu=='x86_64' else b'\x64\xaa')
for name in ["kuvo-box.exe","kuvo-keeper.exe","kuvo-starter.exe","libunwind.dll"]:
    (pathlib.Path(folder)/name).write_bytes(pe+stamp.encode())
PY
                    ;;
            esac
        done
    done ;;
build-mac-program.sh)
    [[ -d "$KUVO_BIG_TURNS" ]]
    stamp=$(printf '%.12s%-36s' "$GITHUB_SHA" "$VERSION" | tr ' ' -)
    [[ ! -e "$HOME/unstamped" ]] || stamp=$(printf '%048d' 0 | tr 0 -)
    echo "const char *stamp = \"kuvo-release-stamp-v1:::$stamp\"; int main(void){return 0;}" | clang -x c - -o "$1" ;;
build-desktop-app.sh)
    app="$OUT/Kuvo.app/Contents"
    media="$app/Resources/box-release"
    helper="$OUT/bin/Kuvo Helper.app/Contents"
    in_app="$app/Library/Kuvo Helper.app/Contents"
    mkdir -p "$app/MacOS" "$app/Frameworks" "$media" "$helper/MacOS" "$in_app/MacOS"
    cp "$APP_PROGRAM" "$app/MacOS/kuvo"
    [[ $(ls "$MADE_PACKS"/*/box-"$VERSION"-*.tar.gz | wc -l) -eq 4 ]]
    cp "$HOME/program" "$app/MacOS/kuvo-keys"
    cp "$HOME/program" "$helper/MacOS/Kuvo Helper"
    cp "$HOME/program" "$in_app/MacOS/Kuvo Helper"
    echo icon > "$app/Resources/icon.icns"
    for folder in "$app" "$helper" "$in_app"; do
        exe=kuvo id=$APP_ID
        [[ $folder == "$app" ]] || exe="Kuvo Helper"
        [[ $folder != "$in_app" ]] || id="$APP_ID.box"
        info="$folder/Info.plist"
        if [[ $folder == "$app" ]]; then plutil -create xml1 "$info"; else cp mac/helper/Info.plist "$info"; fi
        plutil -replace CFBundleExecutable -string "$exe" "$info"
        plutil -insert CFBundleIdentifier -string "$id" "$info"
        plutil -insert CFBundleShortVersionString -string "$VERSION" "$info"
        plutil -insert CFBundleIconFile -string icon "$info"
    done
    plutil -insert CFBundleVersion -string 1000 "$in_app/Info.plist"
    plutil -insert SUPublicEDKey -string "$UPDATE_PUBLIC_KEY" "$app/Info.plist"
    plutil -insert SUFeedURL -string "$FEED_URL" "$app/Info.plist"
    plutil -insert SUVerifyUpdateBeforeExtraction -bool true "$app/Info.plist"
    tar -czf "$media/box-$VERSION-aarch64-apple-darwin.tar.gz" -C "$OUT" "./bin/Kuvo Helper.app"
    frame="$app/Frameworks/Sparkle.framework"
    ditto --arch arm64 "$TEST_SPARKLE/Sparkle.framework" "$frame"
    rm -rf "$frame/XPCServices" "$frame/Versions/B/XPCServices" ;;
build-desktop-pc.sh)
    commit=$2 out=$4 release=$6
    [[ $8 == --generated && $9 == "$(dirname "$out")/generated" ]]
    target=$(basename "$release")
    version=$(basename "$release"/box-*.tar.gz)
    version=${version#box-}
    version=${version%-$target.tar.gz}
    app="$TMPDIR/$target/kuvo"
    mkdir -p "$app"
    cp -R "$release" "$app/box-release"
    if [[ $7 == windows-* ]]; then
        cp "$release/kuvo-box.exe" "$app/kuvo.exe"
        cp "$app/kuvo.exe" "$app/launcher.exe"
        {
            printf 'kuvo-app/1 %s 1\n' "$version"
            tar --format ustar -cf - -C "$app" . | zstd -q
        } > "$out/KuvoSetup-${7#windows-}.exe"
        chmod 755 "$out/KuvoSetup-${7#windows-}.exe"
    else
        cp "$release/kuvo-install-bin" "$app/kuvo"
        echo "$commit" > "$app/built-from"
        for name in kuvo.png launcher install.sh; do echo test > "$app/$name"; done
        chmod 755 "$app/launcher" "$app/install.sh"
        tar --format ustar -czf "$out/Kuvo-linux-${target%%-*}.tar.gz" -C "$(dirname "$app")" kuvo
    fi
    node scripts/app-pack.mjs "$target" "$version" "$app" "$out" "$commit" ;;
build-dmg.sh)
    python3 -I scripts/disk-image-in-time.py 120 "$DMG" hdiutil create -quiet -ov -fs HFS+ -srcfolder "$(dirname "$APP")" "$DMG" ;;
esac
