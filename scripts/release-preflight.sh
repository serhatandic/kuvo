# Sourced by release.sh. Probe the same tools, account and keys the release will use.
notary_credentials() {
    local key=${KUVO_NOTARY_KEY:-} id=${KUVO_NOTARY_KEY_ID:-} issuer=${KUVO_NOTARY_ISSUER:-}
    if [[ -z "$key$id$issuer" ]]; then
        NOTARY_ARGS=(--keychain-profile "$NOTARY_PROFILE")
        return
    fi
    [[ "$key" == /* && -r "$key" && -s "$key" && -n "$id" && -n "$issuer" ]] ||
        die "Notarization needs a readable KUVO_NOTARY_KEY (.p8 absolute path), KUVO_NOTARY_KEY_ID and KUVO_NOTARY_ISSUER."
    key=$(node -e 'console.log(require("fs").realpathSync(process.argv[1]))' "$key")
    [[ "$key" != "$root/"* ]] || die "Keep the notarization key outside the checkout."
    NOTARY_ARGS=(--key "$key" --key-id "$id" --issuer "$issuer")
}

check_sparkle() {
    local folder signature want
    folder=$(./scripts/sparkle.sh) || die "Couldn't prepare Sparkle's sign_update."
    # Exercise the actual Keychain reader, including older keys. Never export a private key.
    local probe="$here/release-version.mjs"
    if [[ -n "$TEST" ]]; then
        want=$(json "$TEST/keys.json" sparkle)
        signature=$("$folder/bin/sign_update" --ed-key-file - -p "$probe" < "$TEST/sparkle.seed" 2>/dev/null) ||
            die "Sparkle sign_update can't use the test key (sparkle.seed)."
    else
        want=$(sed -n 's/^REAL_UPDATE_PUBLIC_KEY="\(.*\)"$/\1/p' scripts/build-desktop-app.sh)
        signature=$("$folder/bin/sign_update" -p "$probe" 2>/dev/null) ||
            die "Sparkle sign_update can't use the login Keychain key for https://sparkle-project.org (ed25519). Unlock it or restore the original key."
    fi
    printf '%s' "$signature" | node -e '
const crypto = require("node:crypto"), fs = require("node:fs");
const key = Buffer.concat([Buffer.from("302a300506032b6570032100","hex"), Buffer.from(process.argv[1], "base64")]);
const ok = crypto.verify(null, fs.readFileSync(process.argv[2]), {key, type:"spki", format:"der"}, Buffer.from(fs.readFileSync(0,"utf8"),"base64"));
process.exit(ok ? 0 : 1)' "$want" "$probe" 2>/dev/null || die "Sparkle key doesn't match the app's SUPublicEDKey. Restore the original key."
}

windows_signing() {
    local certificate=${KUVO_WIN_CERT_SHA1:-unsigned} packed=unsigned
    [[ -z "${KUVO_WIN_CERT_SHA1:-}" || "$certificate" =~ ^[a-fA-F0-9]{40}$ ]] ||
        die "KUVO_WIN_CERT_SHA1 needs the certificate's 40 hex digits."
    if [[ -f "$R/done/packs" ]]; then
        [[ ! -f "$R/packs/windows-signing" ]] || packed=$(cat "$R/packs/windows-signing")
        [[ "$certificate" == "$packed" ]] || die "Windows certificate changed. Resume with the original setting."
    fi
    if [[ "$certificate" == unsigned ]]; then
        say "Windows signing skipped. No certificate configured (KUVO_WIN_CERT_SHA1)."
    fi
}

# Repository write access alone doesn't let us replace an immutable release asset.
# A retry between deletion and rename can have just the checked .next file.
check_latest_appcast() {
    "$GH" api "repos/$REPO/releases/latest" | node -e '
const latest = JSON.parse(require("node:fs").readFileSync(0, "utf8"));
const feed = latest.assets?.some(a => ["appcast.xml", "appcast.xml.next"].includes(a.name) && a.state === "uploaded");
process.exit(latest.tag_name === "v0.7.2" && latest.immutable === false && !latest.draft && !latest.prerelease && feed ? 0 : 1);
' 2>/dev/null || die "Before 0.8.0, gh needs access to the editable appcast.xml on v0.7.2 as Latest."
}

preflight() {
    local id
    if [[ -z "$TEST" ]]; then
        id=$(identity)
        cp /usr/bin/true "$R/tmp/probe"
        codesign --force --dryrun --sign "$id" --timestamp=none "$R/tmp/probe" >/dev/null 2>&1 ||
            die "Can't use the Developer ID Application private key. Check access in the login Keychain."
        ./scripts/helper-requirement.sh --identity "$id" ||
            die "Kuvo Helper signed with this identity couldn't read the Keychain items of the Macs that run Kuvo."
        notary_credentials
        xcrun notarytool history "${NOTARY_ARGS[@]}" --output-format json </dev/null >/dev/null 2>&1 ||
            die "Apple couldn't verify notarization credentials (${KUVO_NOTARY_KEY_ID:-$NOTARY_PROFILE}). Check the credentials and connection."
    fi
    check_release_key
    check_sparkle
    "$GH" auth status --hostname github.com >/dev/null 2>&1 || die "Sign in to github.com with gh auth login."
    # Account access and the token's scopes are separate. GitHub reports scopes
    # for OAuth and classic tokens. Fine-grained tokens have no scopes header.
    "$GH" api "repos/$REPO" --include 2>/dev/null | node -e '
const response = require("node:fs").readFileSync(0, "utf8");
const [headers, body] = response.split(/\r?\n\r?\n/, 2);
const scopes = /^x-oauth-scopes:([^\r\n]*)/im.exec(headers);
const repo = JSON.parse(body);
const writable = repo.permissions?.push && !repo.archived && !repo.disabled;
process.exit(writable && (!scopes || scopes[1].split(",").some(s => ["repo", "public_repo"].includes(s.trim()))) ? 0 : 1);
' 2>/dev/null || die "gh needs release rights on $REPO (Contents write)."
    if [[ "$LANE" == before ]]; then check_latest_appcast; fi
    [[ -n "${KUVO_WIN_HOST:-}" ]] || die "Set KUVO_WIN_HOST to the Windows build PC."
    local host=$KUVO_WIN_HOST
    [[ "$host" == *@* ]] || host=kuvo@$host
    [[ "$host" == kuvo@* ]] || die "Use the PC's kuvo account."
    ssh -n -o BatchMode=yes -o ConnectTimeout=10 -i "${KUVO_WIN_KEY:-$HOME/.ssh/id_ed25519_wintest}" "$host" \
        'wsl.exe -d Ubuntu-kuvo-build -u kuvo -- true' ||
        die "Can't reach the build PC and Ubuntu-kuvo-build. Check KUVO_WIN_HOST and KUVO_WIN_KEY."
    if [[ -n "${KUVO_WIN_CERT_SHA1:-}" ]]; then
        windows_signing
        ./scripts/heavy.sh pc bash scripts/desktop-pc/sign-native.sh --check ||
            die "Check the Windows signing certificate and SignTool on the PC."
    fi
    say "✓ preflight"
}
