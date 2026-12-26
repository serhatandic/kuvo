# Sourced by release.sh. The image rented computers start from, made from a published release
# (account/boat-template/build.mjs) and checked before it replaces the one in use. The release is out
# by then: nothing here fails it, and the last good image stays in use until a new one is ready.
IMAGE_KEY_SERVICE="Kuvo rental image key"
IMAGE_KEY_ACCOUNT=boat
IMAGE_MINUTES=45

# Every beta before 0.8.0; from 0.8.0 on, full releases only.
image_due() { [[ "$LANE" == before || "$VERSION" != *-beta.* ]]; }

# Ends with 1, and a last line that says why and what to do, where no image was made.
make_image() {
    local key status=0 build options=() vars=() again="scripts/release.sh image $VERSION${TEST:+ --test $TEST}"
    # (A locked Keychain asks for its password, and nobody may be there: a minute, then on.)
    key=$(perl -e 'alarm shift; exec @ARGV' "${KUVO_TEST_KEYCHAIN_SECONDS:-60}" \
        security find-generic-password -s "$IMAGE_KEY_SERVICE" -a "$IMAGE_KEY_ACCOUNT" -w 2>/dev/null) || status=$?
    if ((status && status != 44)); then
        say "No new rental image: the login Keychain didn't give \"$IMAGE_KEY_SERVICE\". Unlock it, then run $again"
        return 1
    fi
    if [[ -z "$key" ]]; then
        say "No new rental image: the login Keychain has no \"$IMAGE_KEY_SERVICE\". Add it (account/README.md, \"The template\"), then run $again"
        return 1
    fi
    mkdir -p "$BUILD_HOME/releases" "$R/done"
    if ! /usr/bin/shlock -f "$BUILD_HOME/releases/image.lock" -p $$; then
        say "No new rental image: another one is being made. After it, run $again"
        return 1
    fi
    options=(--release "$VERSION" --minutes "$IMAGE_MINUTES")
    vars=(BOAT_API_BASE=https://boat.dev/api/v1)
    if [[ -n "$TEST" ]]; then
        options+=(--feed "$ADDRESS/download/v$VERSION/$(lanes staged "$VERSION" boxes)")
        vars=(BOAT_API_BASE="$BOAT_API_BASE" KUVO_TEST_TEMPLATE_KEY="$(json "$TEST/keys.json" release)")
    fi
    # In the background, so a signal to this script alone reaches it too: it clears up at Boat, then ends.
    (export "${vars[@]}" BOAT_BUILD_KEY="$key"; exec node account/boat-template/build.mjs "${options[@]}") </dev/null &
    build=$!
    trap 'kill -TERM "$build" 2>/dev/null || true' INT TERM HUP
    while :; do
        status=0
        wait "$build" || status=$?
        kill -0 "$build" 2>/dev/null || break
    done
    trap : INT TERM HUP
    rm -f "$BUILD_HOME/releases/image.lock"
    if ((status)); then
        say "No new rental image (above). Rentals start from the last good one. To try again, run $again"
        return 1
    fi
    date -u +%FT%TZ > "$R/done/image"
    say "The rental image is ready: new rentals start with Kuvo $VERSION."
}

# The release's last step: it's published and has said so.
image_after_release() {
    [[ -z "$TEST" || -n "${BOAT_API_BASE:-}" ]] || return 0
    image_due || return 0
    # It holds up no other release, and a Ctrl-C from here on isn't the release's.
    rm -f ${PUBLISH_LOCK:+"$PUBLISH_LOCK"} ${BUILD_LOCK:+"$BUILD_LOCK"} ${SHIP_LOCK:+"$SHIP_LOCK"}
    PUBLISH_LOCK="" BUILD_LOCK="" SHIP_LOCK="" SHIPPING=0
    trap : INT TERM HUP
    trap '' PIPE # (A Ctrl-C also ends a `tee` this prints to.)
    # (What couldn't be printed stays in bash's buffer and would come out in front of the key it reads next.)
    phase image 2>/dev/null || { exec >/dev/null; echo; }
    make_image || true
}

image() {
    release_of "$@"
    [[ ${#REST[@]} -eq 0 ]] || usage
    [[ -z "$TEST" || -n "${BOAT_API_BASE:-}" ]] || die "a test release's image needs a stand-in for Boat (BOAT_API_BASE)."
    image_due || die "from 0.8.0 on only full releases get a rental image: $VERSION is a beta."
    make_image
}

image_status() {
    image_due || return 0
    if [[ -e "$R/done/image" ]]; then say "  ✓ image  $(cat "$R/done/image")"; else say "  · image (scripts/release.sh image $VERSION)"; fi
}
