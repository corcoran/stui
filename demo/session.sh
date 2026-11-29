#!/usr/bin/env bash
# session_start / session_stop / stui_start / stui_stop. Source after lib.sh.

session_start() {
    rm -rf "$SESSION_DIR"; mkdir -p "$SESSION_DIR"; chmod 700 "$SESSION_DIR"
    env -u DISPLAY -u WAYLAND_DISPLAY -u NIRI_SOCKET -u SWAYSOCK \
        XDG_RUNTIME_DIR="$SESSION_DIR" WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 \
        sway -c "$DEMO/sway.conf" >"$SESSION_DIR/sway.log" 2>&1 &
    echo $! > "$SESSION_DIR/sway.pid"
    wait_for 15 "headless sway" bash -c "ls \"$SESSION_DIR\"/wayland-* 2>/dev/null | grep -v lock"
    basename "$(ls "$SESSION_DIR"/wayland-* | grep -v lock | head -1)" > "$SESSION_DIR/display"
}

session_stop() {
    [ -f "$SESSION_DIR/sway.pid" ] && kill "$(cat "$SESSION_DIR/sway.pid")" 2>/dev/null || true
}

# With STUI_DEBUG_DIR set, stui runs with --debug, writes its log to $STUI_DEBUG_DIR/tmp/stui-debug.log
# and keeps its cache in $STUI_DEBUG_DIR/cache, so each run starts without a saved event ID.
stui_start() {
    local cache="$RUN/cache" envs=() args=()
    if [ -n "${STUI_DEBUG_DIR:-}" ]; then
        mkdir -p "$STUI_DEBUG_DIR/cache" "$STUI_DEBUG_DIR/tmp"
        cache="$STUI_DEBUG_DIR/cache"; envs=(TMPDIR="$STUI_DEBUG_DIR/tmp"); args=(--debug)
    fi
    rm -f "$KITTY_SOCK"
    in_session_bg "$SESSION_DIR/kitty.pid" kitty --config "$DEMO/kitty.conf" --class stui-demo \
        --listen-on "unix:$KITTY_SOCK" \
        env XDG_CACHE_HOME="$cache" "${envs[@]}" "${STUI_BIN:-$REPO/target/release/stui}" \
        --config "$DEMO/stui.yaml" "${args[@]}" \
        >"$SESSION_DIR/kitty.log" 2>&1
    wait_for 15 "kitty socket" test -S "$KITTY_SOCK"
    sleep 3   # stui initial load
}

stui_stop() {
    kill "$(cat "$SESSION_DIR/kitty.pid")" 2>/dev/null || true
    sleep 1
}
