#!/bin/bash
# SPDX-FileCopyrightText: 2026 Rusterino contributors
# SPDX-License-Identifier: CC0-1.0
#
# Clicks through the real GPUI app under Xvfb, against the fake Twitch server,
# and checks what the interactions did (through the clipboard, and the saved
# window layout). It catches the "this view has no select / copy / menu" gaps
# that unit tests can't, because they need a window and a pointer.
#
#   cargo build -p chatterino-app -p chatterino-twitch --bins --examples
#   scripts/gpui-e2e.sh
#
# Needs: Xvfb xdotool xclip (and Vulkan, e.g. mesa-vulkan-drivers).
set -uo pipefail

cd "$(dirname "$0")/.."
BIN=${BIN:-target/debug}
export DISPLAY=${DISPLAY:-:99}
export HOME=$(mktemp -d)
export XDG_CONFIG_HOME=$HOME/.config XDG_DATA_HOME=$HOME/.local/share XDG_CACHE_HOME=$HOME/.cache
LOG=${LOG:-$HOME/app.log}
failures=0
pids=()

cleanup() { kill "${pids[@]}" 2>/dev/null; }
trap cleanup EXIT

rm -f "/tmp/.X${DISPLAY#:}-lock"
# -noreset: when the app is started again, Xvfb would otherwise reset because its
# last client left, and drop the new app if it connects just then.
Xvfb "$DISPLAY" -screen 0 1280x800x24 -noreset >/dev/null 2>&1 &
pids+=($!)
sleep 2
FAKE_LOG=$HOME/fake.log
"$BIN/examples/fake_twitch" >"$FAKE_LOG" 2>&1 &
fake=$!
pids+=("$fake")
sleep 1
CHATTERINO_IRC_URL=ws://127.0.0.1:6680 CHATTERINO_MIRROR=http://127.0.0.1:6681 \
  CHATTERINO_RENDERER=gpui TWITCH_LOGIN=tester TWITCH_TOKEN=x \
  TWITCH_USER_ID=1 TWITCH_CLIENT_ID=fake \
  "$BIN/rusterino" demo >"$LOG" 2>&1 &
app=$!
pids+=("$app")

# A window by (part of) its title, once it exists.
wait_window() {
  local id
  for _ in $(seq 60); do
    id=$(xdotool search --onlyvisible --name "$1" 2>/dev/null | tail -1)
    [ -n "$id" ] && { echo "$id"; return 0; }
    sleep 0.5
  done
  return 1
}

# x y width height of a window.
geometry() {
  eval "$(xdotool getwindowgeometry --shell "$1")"
  echo "$X $Y $WIDTH $HEIGHT"
}

# The app's window as text (dark to light), for logs that can't show pictures.
ascii_window() {
  import -window root -crop "${mw}x${mh}+${mx}+${my}" +repage -resize 110x56! -colorspace Gray \
    -depth 8 gray:- 2>/dev/null | python3 -I -c '
import sys
data = sys.stdin.buffer.read()
chars = " .:-=+*#%@"
for y in range(56):
    print("".join(chars[data[y * 110 + x] * 10 // 256] for x in range(110)))
'
}

# What a person reading a failed run needs: the app's log and the windows.
dump_debug() {
  echo "--- app log (tail)"; tail -40 "$LOG" | cut -c1-240
  echo "--- app log (gpu lines)"; grep -i "vulkan\|wgpu\|gpu\|adapter\|error\|panic" "$LOG" | head -10 | cut -c1-240
  echo "--- how many colors the app's window shows (1 = blank)"
  import -window root -crop 420x640+432+80 +repage "$HOME/win.png" 2>/dev/null \
    && identify -format "%k colors\n" "$HOME/win.png" 2>/dev/null
  echo "--- the window"; ascii_window
  echo "--- fake twitch log (head)"; head -15 "$FAKE_LOG" | cut -c1-200
  echo "--- windows"
  for w in $(xdotool search --name "" 2>/dev/null); do
    echo "$w [$(xdotool getwindowname "$w" 2>/dev/null)] $(xdotool getwindowgeometry "$w" 2>/dev/null | tr '\n' ' ')"
  done
  echo "--- focus: $(xdotool getwindowfocus 2>/dev/null)"
  shot "final ${1:-}"
}
die() { echo "$*"; failures=$((failures + 1)); dump_debug; exit 1; }

# A picture of the screen, for the person reading a failure.
shot() {
  [ -n "${SHOTS:-}" ] || return 0
  mkdir -p "$SHOTS"
  import -window root "$SHOTS/$(echo "$1" | tr -c 'a-zA-Z0-9' _).png" 2>/dev/null
}

clear_clipboard() { printf CLEARED | xclip -selection clipboard -i; }

# The clipboard must come to contain $2, within a few seconds.
expect_clip() {
  local got=""
  for _ in $(seq 20); do
    got=$(xclip -o -selection clipboard 2>/dev/null)
    case "$got" in *"$2"*) echo "ok   $1"; return 0 ;; esac
    sleep 0.25
  done
  echo "FAIL $1: wanted [$2], the clipboard has [$got]"
  failures=$((failures + 1))
  shot "$1"
}

click() { xdotool mousemove "$1" "$2"; sleep 0.15; xdotool click "${3:-1}"; sleep 0.3; }
multi_click() { xdotool mousemove "$1" "$2"; sleep 0.15; xdotool click --repeat "$3" --delay 90 1; sleep 0.3; }
copy() { xdotool key ctrl+c; sleep 0.3; }

main=$(wait_window "Rusterino") || die "the app has no window"
xdotool windowfocus --sync "$main" 2>/dev/null
read -r mx my mw mh <<<"$(geometry "$main")"
# Wait until the app has joined (the fake server logs its PubSub topics), then
# for the demo chat to play its messages; a slow machine takes longer.
for _ in $(seq 240); do
  grep -q "PubSub: LISTEN" "$FAKE_LOG" 2>/dev/null && break
  sleep 0.5
done
grep -q "PubSub: LISTEN" "$FAKE_LOG" || die "the app never connected to the fake Twitch"
sleep 20

# Is the pointer where we put it, and do clicks arrive? (For a failed run.)
if command -v xinput >/dev/null 2>&1; then
  timeout 6 xinput test-xi2 --root >"$HOME/xi.log" 2>&1 &
  sleep 1
  xdotool mousemove $((mx + mw / 2)) $((my + mh - 60)); sleep 0.3
  xdotool click 1; sleep 0.5
  echo "pointer: $(xdotool getmouselocation | tr '\n' ' ')"
  echo "xi2 events seen: $(grep -c 'RawButtonPress\|ButtonPress' "$HOME/xi.log")"
fi

# The main chat: a triple click picks the last message; Ctrl+C (the input
# has the keys) copies it, without its time and name.
for _ in 1 2 3 4 5 6; do
  clear_clipboard
  multi_click $((mx + mw / 2)) $((my + mh - 60)) 3
  copy
  case "$(xclip -o -selection clipboard 2>/dev/null)" in *" "*) break ;; esac
  sleep 10
done
expect_clip "chat: triple click selects, Ctrl+C copies" " "

# Search for one sender, so the list is short and sits at the bottom.
click $((mx + mw / 2)) $((my + mh - 18))
xdotool key ctrl+f
search=$(wait_window "Searching in") || die "the search didn't open"
sleep 1
xdotool windowfocus --sync "$search" 2>/dev/null
xdotool type --delay 40 "from:newviewer"
sleep 1.5
read -r sx sy sw sh <<<"$(geometry "$search")"
row_y=$((sy + sh - 14))

# Drag over the last result, then Ctrl+C with the query box focused.
clear_clipboard
xdotool mousemove $((sx + 6)) "$row_y"
xdotool mousedown 1; sleep 0.1
xdotool mousemove $((sx + 200)) "$row_y"; sleep 0.1
xdotool mousemove $((sx + 380)) "$row_y"; sleep 0.1
xdotool mouseup 1; sleep 0.3
copy
expect_clip "search: drag selects and Ctrl+C copies" "NewViewer: hello everyone"

# Triple click: the whole message.
clear_clipboard
multi_click $((sx + 230)) "$row_y" 3
copy
expect_clip "search: triple click selects the message" "hello everyone, first time here"

# Double click: one word ("hello" starts right after the name).
clear_clipboard
multi_click $((sx + 150)) "$row_y" 2
copy
expect_clip "search: double click selects a word" "hello"

# Ctrl + right click opens the message menu in the search window; its
# first entry copies the message. A click first drops the selection (which
# would add a "Copy selection" entry above it).
click $((sx + sw - 6)) "$row_y"
clear_clipboard
xdotool mousemove $((sx + 200)) "$row_y"
xdotool keydown ctrl; sleep 0.2
xdotool click 3; sleep 0.2
xdotool keyup ctrl; sleep 0.6
# The menu opens at the pointer, kept inside the window: three 24 px entries
# under a 4 px padding. Pick "Copy message" (the first one).
menu_top=$row_y
[ "$menu_top" -gt $((sy + sh - 82)) ] && menu_top=$((sy + sh - 82))
click $((sx + 230)) $((menu_top + 4 + 12))
expect_clip "search: the right-click menu opens and copies" "hello everyone, first time here"

# A name opens the user card (also from a dialog); its messages select too.
click $((sx + 80)) "$row_y"
card=$(wait_window "NewViewer") || { echo "FAIL the user card didn't open"; failures=$((failures + 1)); shot user_card_open; }
if [ -n "${card:-}" ]; then
  sleep 3
  # No window manager here: the keys go where we say.
  xdotool windowfocus --sync "$card" 2>/dev/null
  read -r cx cy cw ch <<<"$(geometry "$card")"
  clear_clipboard
  multi_click $((cx + 230)) $((cy + ch - 14)) 3
  copy
  expect_clip "user card: triple click selects, Ctrl+C copies" "hello everyone, first time here"
fi

# Dragging a split, in a fresh app with its own folder and window layout.
# Whatever happens in the middle of a drag, the split has a place in the saved
# layout: the tab it came from, until it's dropped.
[ "$failures" -eq 0 ] || dump_debug chat # While the app that failed is here.
kill "$app" 2>/dev/null
wait "$app" 2>/dev/null
export HOME=$HOME/drag
export XDG_CONFIG_HOME=$HOME/.config XDG_DATA_HOME=$HOME/.local/share XDG_CACHE_HOME=$HOME/.cache
layout=$XDG_DATA_HOME/rusterino/Settings/window-layout.json
mkdir -p "$(dirname "$layout")"
cat >"$layout" <<'JSON'
{"windows": [{"type": "main", "x": 40, "y": 40, "width": 900, "height": 520, "tabs": [
  {"title": "B", "selected": true, "splits2": {"type": "horizontal", "items": [
    {"type": "split", "data": {"type": "twitch", "name": "b1"}},
    {"type": "split", "data": {"type": "twitch", "name": "b2"}}]}},
  {"title": "C", "splits2": {"type": "split", "data": {"type": "twitch", "name": "c1"}}}]}]}
JSON
LOG=$HOME/app.log
CHATTERINO_IRC_URL=ws://127.0.0.1:6680 CHATTERINO_MIRROR=http://127.0.0.1:6681 \
  CHATTERINO_RENDERER=gpui "$BIN/rusterino" >"$LOG" 2>&1 &
app=$!
pids+=("$app")

# The saved tabs with their splits; a star marks the selected tab.
saved_layout() {
  python3 -I -c '
import json, sys
def names(node):
    if node.get("type") == "split":
        return [node["data"].get("name", "?")]
    return [name for item in node.get("items", []) for name in names(item)]
tabs = json.load(open(sys.argv[1]))["windows"][0]["tabs"]
print(" ".join("%s%s[%s]" % ("*" if t.get("selected") else "", t.get("title", ""),
                             " ".join(names(t.get("splits2") or {}))) for t in tabs))
' "$layout" 2>/dev/null
}
# The saved layout must come to be $2, within a few seconds.
expect_layout() {
  local got=""
  for _ in $(seq 20); do
    got=$(saved_layout)
    [ "$got" = "$2" ] && { echo "ok   $1"; return 0; }
    sleep 0.25
  done
  echo "FAIL $1: wanted [$2], the saved layout is [$got]"
  failures=$((failures + 1))
  shot "$1"
}

main=$(wait_window "Rusterino") || die "the app has no window for the split drag"
xdotool windowfocus --sync "$main" 2>/dev/null
read -r mx my mw mh <<<"$(geometry "$main")"
sleep 5

# Grabs the split on the right by its header, below the tabs.
grab_split() {
  xdotool mousemove $((mx + mw * 58 / 100)) $((my + 45)); sleep 0.3
  xdotool mousedown 1; sleep 0.2
  for d in 4 10 16 24; do xdotool mousemove $((mx + mw * 58 / 100 + d)) $((my + 45 + d / 2)); sleep 0.15; done
}
# Goes along the tabs until the pointer opens the tab $1.
hover_tab() {
  for _ in 1 2 3 4 5 6; do
    for x in $(seq 16 8 120); do
      xdotool mousemove $((mx + x)) $((my + 12)); sleep 0.25
      case "$(saved_layout)" in *"*$1["*) return ;; esac
    done
  done
}
# To the right side of the shown tab's splits.
move_right() {
  for x in $((mw / 2)) $((mw - 60)) $((mw - 20)); do xdotool mousemove $((mx + x)) $((my + mh / 2)); sleep 0.3; done
}
close_tab_keys() { xdotool keydown ctrl keydown shift key w keyup shift keyup ctrl; sleep 1; }

grab_split
hover_tab C
expect_layout "split drag: a hovered tab opens, the split still has its place" "B[b1 b2] *C[c1]"

close_tab_keys
expect_layout "split drag: a hotkey doesn't close a tab" "B[b1 b2] *C[c1]"

move_right
shot "split drag: over the right side of tab C"
xdotool key Escape; sleep 0.5
xdotool mouseup 1; sleep 0.5
expect_layout "split drag: Escape leaves the split where it was" "B[b1 b2] *C[c1]"

click $((mx + 14)) $((my + 12))
expect_layout "split drag: a click opens the tab again" "*B[b1 b2] C[c1]"
grab_split
hover_tab C
move_right
xdotool mouseup 1
expect_layout "split drag: the split moves where it's dropped" "B[b1] *C[c1 b2]"

# The same keys as during the drag, now that it's over.
close_tab_keys
expect_layout "split drag: hotkeys work again after it" "*B[b1]"

# Commands run by a moderation button and by the message menu's "Execute
# command", in a chat where only we talk. What a command asks the window for
# (the clipboard, a user card) must come right away, not with the next line sent.
[ "$failures" -eq 0 ] || dump_debug "split drag" # While the app that failed is here.
kill "$app" "$fake" 2>/dev/null
wait "$app" "$fake" 2>/dev/null
export HOME=$HOME/commands
export XDG_CONFIG_HOME=$HOME/.config XDG_DATA_HOME=$HOME/.local/share XDG_CACHE_HOME=$HOME/.cache
settings=$XDG_DATA_HOME/rusterino/Settings
mkdir -p "$settings"
cat >"$settings/window-layout.json" <<'JSON'
{"windows": [{"type": "main", "x": 40, "y": 40, "width": 700, "height": 520, "tabs": [
  {"title": "D", "selected": true, "splits2":
    {"type": "split", "moderationMode": true, "data": {"type": "twitch", "name": "demo"}}}]}]}
JSON
# "hh:mm" keeps the buttons in place: with the standard "h:mm", every time before
# 10:00 is a digit shorter.
cat >"$settings/settings.json" <<'JSON'
{"appearance": {"messages": {"timestampFormat": "hh:mm"}},
 "moderation": {"actions": [
  {"pattern": "/copy from the button", "icon": ""},
  {"pattern": "/usercard buttonuser", "icon": ""}]}}
JSON
cat >"$settings/commands.json" <<'JSON'
{"commands": [
  {"name": "/menucopy", "func": "/copy from the menu", "showInMsgContextMenu": true},
  {"name": "/menucard", "func": "/usercard menuuser", "showInMsgContextMenu": true}]}
JSON
FAKE_LOG=$HOME/fake.log
FAKE_MS=3600000 "$BIN/examples/fake_twitch" >"$FAKE_LOG" 2>&1 &
pids+=($!)
sleep 1
LOG=$HOME/app.log
CHATTERINO_IRC_URL=ws://127.0.0.1:6680 CHATTERINO_MIRROR=http://127.0.0.1:6681 \
  CHATTERINO_RENDERER=gpui TWITCH_LOGIN=tester TWITCH_TOKEN=x \
  TWITCH_USER_ID=1 TWITCH_CLIENT_ID=fake \
  "$BIN/rusterino" >"$LOG" 2>&1 &
app=$!
pids+=("$app")
main=$(wait_window "Rusterino") || die "the app has no window for the commands"
xdotool windowfocus --sync "$main" 2>/dev/null
read -r mx my mw mh <<<"$(geometry "$main")"

# A line of our own is the last message, right above the input: sent after the
# two channel point rewards, the last lines the fake server adds by itself.
for _ in $(seq 120); do
  grep -q "PubSub: reward-redeemed 1" "$FAKE_LOG" && break
  sleep 0.5
done
grep -q "PubSub: reward-redeemed 1" "$FAKE_LOG" || die "the fake Twitch never sent its rewards"
sleep 1
click $((mx + mw / 2)) $((my + mh - 18))
xdotool type --delay 40 "a line of ours"
xdotool key Return
for _ in $(seq 20); do
  grep -q "a line of ours" "$FAKE_LOG" && break
  sleep 0.25
done
sleep 1
row_y=$((my + mh - 50))

expect_window() {
  if wait_window "$2" >/dev/null; then echo "ok   $1"; return 0; fi
  echo "FAIL $1: no window [$2]"
  failures=$((failures + 1))
  shot "$1"
}
# Runs the custom command $1 (0 or 1) from the message's right-click menu.
# "Execute command" is its last entry, at the bottom of the window; the
# commands then show in its place, 24 px each.
menu_command() {
  xdotool mousemove $((mx + 30)) "$row_y"; sleep 0.15
  xdotool keydown ctrl; sleep 0.2
  xdotool click 3; sleep 0.2
  xdotool keyup ctrl; sleep 0.6
  click $((mx + 90)) $((my + mh - 17))
  click $((mx + 90)) $((my + mh - 41 + 24 * $1))
}

clear_clipboard
click $((mx + 65)) "$row_y"
expect_clip "commands: a moderation button's /copy copies" "from the button"
click $((mx + 85)) "$row_y"
expect_window "commands: a moderation button's /usercard opens the card" "buttonuser"
clear_clipboard
menu_command 0
expect_clip "commands: /copy from the message menu copies" "from the menu"
menu_command 1
expect_window "commands: /usercard from the message menu opens the card" "menuuser"

# Which of two splits typing goes to: the one clicked last, wherever in it the
# click was. What is typed is sent, and the fake server logs its channel.
[ "$failures" -eq 0 ] || dump_debug commands # While the app that failed is here.
kill "$app" 2>/dev/null
wait "$app" 2>/dev/null
export HOME=$HOME/focus
export XDG_CONFIG_HOME=$HOME/.config XDG_DATA_HOME=$HOME/.local/share XDG_CACHE_HOME=$HOME/.cache
settings=$XDG_DATA_HOME/rusterino/Settings
mkdir -p "$settings"
cat >"$settings/window-layout.json" <<'JSON'
{"windows": [{"type": "main", "x": 40, "y": 40, "width": 900, "height": 520, "tabs": [
  {"title": "F", "selected": true, "splits2": {"type": "horizontal", "items": [
    {"type": "split", "data": {"type": "twitch", "name": "left"}},
    {"type": "split", "data": {"type": "twitch", "name": "right"}}]}}]}]}
JSON
LOG=$HOME/app.log
CHATTERINO_IRC_URL=ws://127.0.0.1:6680 CHATTERINO_MIRROR=http://127.0.0.1:6681 \
  CHATTERINO_RENDERER=gpui TWITCH_LOGIN=tester TWITCH_TOKEN=x \
  TWITCH_USER_ID=1 TWITCH_CLIENT_ID=fake \
  "$BIN/rusterino" >"$LOG" 2>&1 &
app=$!
pids+=("$app")
main=$(wait_window "Rusterino") || die "the app has no window for the focus"
xdotool windowfocus --sync "$main" 2>/dev/null
read -r mx my mw mh <<<"$(geometry "$main")"
sleep 5

# Types $4 (the whole line, unless some is in the box) and sends the line $3: it
# must go to the channel $2. The app refuses a line within 1.1 s of the last one.
expect_sent() {
  local got="" line=$3
  xdotool type --delay 40 "${4:-$line}"
  sleep 1.2
  xdotool key Return
  for _ in $(seq 20); do
    got=$(sed -n "s/.*PRIVMSG #\([a-z]*\) :$line\r*$/\1/p" "$FAKE_LOG")
    [ "$got" = "$2" ] && { echo "ok   $1"; return 0; }
    [ -n "$got" ] && break
    sleep 0.25
  done
  echo "FAIL $1: wanted [$2], it went to [${got:-no split}]"
  failures=$((failures + 1))
  shot "$1"
}
typed=0
expect_typing() {
  typed=$((typed + 1))
  expect_sent "$1" "$2" "focus line $typed"
}
in_left=$((mx + mw / 5))
in_right=$((mx + mw * 7 / 10))
middle=$((my + mh / 2))
click "$in_left" $((my + mh - 18))
expect_typing "focus: a click in the message box" left
click "$in_right" "$middle"
expect_typing "focus: a click on the other split's chat" right
click "$in_left" "$middle"
expect_typing "focus: a click back on the first one's chat" left
click "$in_right" $((my + mh - 3))
expect_typing "focus: a click on the message box's edge" right
click "$in_left" $((my + 45))
expect_typing "focus: a click on the header" left
xdotool mousemove "$in_right" "$middle" mousedown 1; sleep 0.2
xdotool mousemove $((in_right + 60)) $((middle + 20)); sleep 0.2
xdotool mouseup 1; sleep 0.3
expect_typing "focus: selecting text in the chat" right
# Text left selected in a message box: selecting in its chat ends that, so
# Ctrl+C copies the message and typing doesn't replace the draft.
xdotool type --delay 40 "draft "
xdotool key ctrl+a
click "$in_left" "$middle"
clear_clipboard
multi_click "$in_right" $((my + mh - 60)) 3
copy
expect_clip "focus: Ctrl+C copies the chat, not the box's old selection" "focus line"
expect_sent "focus: typing after it keeps the draft" right "draft and more" "and more"
# The divider lies over the edges of both splits: resizing moves no keys.
xdotool mousemove $((mx + mw / 2 - 3)) "$middle" mousedown 1; sleep 0.2
xdotool mousemove $((mx + mw / 2 - 40)) "$middle"; sleep 0.2
xdotool mouseup 1; sleep 0.3
expect_typing "focus: dragging the divider leaves it" right

if [ "$failures" -ne 0 ]; then
  echo "$failures check(s) failed"
  dump_debug
  exit 1
fi
echo "all GPUI interaction checks passed"
if [ -n "${DUMP:-}" ]; then dump_debug; fi
