# Changelog

The major user-facing changes in each version of Rusterino. Full release
notes (every merged pull request) are on the
[Releases page](https://github.com/svnday/rusterino/releases).

Versions are listed newest first. **Unreleased** changes are already in the
beta builds (Settings > General > Beta > Receive beta updates) and will ship
in the next stable release.

## Unreleased

- **Pings stay out of your way** (both renderers): while Rusterino is minimized,
  a ping flashes the taskbar button and the window stays closed. When the
  taskbar or another program answers the flash by opening the window, Rusterino
  now stays minimized, and the keyboard stays with the game or program you are
  in. A click on the taskbar button, Alt+Tab and the Windows key open it as
  always. Only a hotkey tool that opens windows for you has to wait a few
  seconds after a ping. As in Chatterino, just the taskbar button flashes now,
  not the window's title bar too. In the legacy renderer it stops flashing after
  about 5 seconds and stays lit, unless you set it to go on until Rusterino is
  focused.

## 0.4.2

Mostly bug fixes, about 100 of them. The ones that matter most come first.

**One change to know about:** two different hotkeys on the same keys, such as
one for the window and one for the split, now run neither, as in Chatterino.
Before, both ran. If a hotkey stopped working, give it other keys in Settings >
Hotkeys.

- **Damaged files no longer start you over** (both renderers): when the file
  with your settings, tabs, commands or user notes was damaged, for example by a
  power cut, Rusterino started with an empty one and later wrote over the
  damaged file and the backups of your settings. Now it takes the newest good
  backup, tells you, and keeps the damaged file next to it. Tabs, commands and
  user notes have backups from this version on, as the settings already had. A
  file that another program holds no longer uses up the backups, a file that is
  a link stays one, and a power cut can't damage your saved YouTube or Kick
  sign-in any more.
- **Typing goes where you expect** (both renderers): after Whisper, Mention or
  Reply in a user card, or Mention in a search or reply window, you type in the
  message box that got the text. Only a reply you had begun in a reply window
  keeps the keys. Before, the rest of a whisper could go to the chat you were
  looking at. Back in a tab with several splits, the split you used last has the
  keys. Changing a split's channel ends a reply you had begun, so your next
  message isn't sent as a reply to the old chat.
- **Your hotkeys work in more places** (both renderers): the message box, user
  cards and reply windows kept most of their built-in keys, whatever Settings >
  Hotkeys said. They follow your hotkeys now, with the ones that came over from
  Chatterino. Hotkeys with a sign that needs Shift, such as `Shift+|`, often
  didn't run, and those of two key presses, such as `Ctrl+J, T`, never did. Both
  work now, and moderation mode's hotkey works in Kick and YouTube chats too.
  Not yet: undo, redo and searching your sent messages in GPUI's message box,
  and scrolling or moving to another split by hotkey in the legacy renderer.
- **Ctrl+Enter** (GPUI) sends a message and keeps it in the box, as in
  Chatterino, and Shift+Enter sends it like Enter. Neither did anything before.
- **Merged splits** (both renderers): with a long scrollback, Reply did nothing
  on older messages, older YouTube messages couldn't be deleted, and a late
  message could get lost or show twice. The split now also shows the pinned
  message (egui), polls and predictions, and mods can open the room modes, of
  the chat it sends to.
- **Less CPU with many busy chats** (GPUI): messages in tabs you aren't looking
  at redrew the whole window, more than 10 times a second with many busy chats.
  Now they do so once a second at most, except while a user card, search or
  similar window is open. A tab you open is up to date at once. Mentions,
  highlight sounds and tab colors from the other tabs can come up to a second
  later than before.
- **Emotes come back** (both renderers): closing a channel and opening it again
  left its BTTV, FFZ and 7TV emotes as plain text.
- **Nicknames show in chat** (both renderers): the ones from Settings >
  Nicknames, or brought over from Chatterino, never did. They replace the name
  in front of messages and in replies, and the search finds messages by them.
- **Cancel in the settings** (both renderers) no longer undoes what you changed
  in the main window while the settings were open, such as names you hid with
  `/hide`, highlights from `/importchatty`, chats you muted, live notifications,
  the tab visibility, "Lock Tab Layout" or the color of a renamed tab group.
- **YouTube chats** (both renderers): after a connection problem, "Can't reach
  the YouTube chat right now" stayed as the last word although the chat worked
  again, and later problems weren't mentioned. A scheduled stream opened by its
  link could stay "not live" for the whole stream. Mods can delete a message
  that is greyed out as similar to another one, and `/hide` takes names with
  spaces, also for hiding the messages that tag that person.
- **YouTube quota** (both renderers): "Quota today" counts what you did right
  before closing, and what a second copy of the app used.
- **Kick chats** (both renderers): F5 and "Reload channel emotes" load the 7TV
  emotes again. The message box no longer says "Banned" or "Timed out" after a
  mod lifted it while the chat was disconnected, and separate log files per
  stream start with the stream.
- **Names in Kick and YouTube chats** (both renderers): completing a name after
  `@` offered the streamer as `kick:name`, which mentions nobody. Channel names
  in filters, in the search's `in:` and in the list of logged channels now match
  those chats by the name in their link, such as `xqc` or `@handle`, so filters
  from Chatterino7 work. For a Kick name with a `_`, which is a `-` in the link,
  both work. Highlights imported for one Twitch chat stay in it, also when a
  Kick chat has the same name.
- **Mentions tab** (both renderers): messages that were deleted, or whose author
  was timed out, are greyed out or hidden there as in the chat. With a long
  scrollback, that now also reaches the older messages there and in merged
  splits.
- **Low splits** (both renderers): a pinned message, polls and predictions could
  cover the whole chat, and in GPUI the message box too. Now a few lines of chat
  stay in view, and the banners scroll.
- **Tabs in the background** (both renderers) are only marked for messages that
  pass their split's filters.
- **Your own commands** (both renderers) can use `{stream.title}` and, in Twitch
  chats, `{stream.game}` while the stream is live. Commands and buttons that
  send a text and pin it, such as `/pin Please read the rules`, come over from
  Chatterino too: click **Import settings from Chatterino** in Settings >
  General again to add them.
- **Moderation mode** (GPUI): while you have no moderation buttons, its button
  above the chat now opens the settings for them. Before, a click seemed to do
  nothing.
- **Zoom** (both renderers): Ctrl+wheel zooms over a chat, a user card, a search
  and the settings, as in Chatterino. The zoom you set with the wheel or the
  keyboard is kept when you close the app.
- **Zoom reaches more** (GPUI): moderation buttons and client icons grow with
  it, and the message box can get taller. Emotes and badges in the overlay grow
  with the overlay's own zoom, and the wheel no longer scrolls the overlay away
  from the newest messages.
- **Emote list** (both renderers): the wheel scrolls the list of emotes and
  names. Before, it jumped back to the picked one (egui) or scrolled the chat
  behind it (GPUI).
- **Emojis in the emote picker's search** (both renderers): it only looked
  through emotes. Now it finds emojis by their name too, as in Chatterino.
- **Menus and emote picker** (GPUI): menus in a short window are no longer cut
  off by the title bar, and the emote picker fits into a low split.
- **Long messages in the message box** (GPUI): their first lines were cut off.
  The box scrolls to the cursor now.
- **Selecting text** (both renderers): a selection stays where it is when the
  message it ends at changes, such as a timeout that becomes "(2 times)".
  Before, it took all the messages above (GPUI) or lost that line (egui).
- **Selecting text** (GPUI): it often failed while another split showed an
  animated emote, and in search results, user cards and reply windows it could
  pick another message. A double click in a text field selects the word, and a
  triple click on a message leaves out the time and the name, except where the
  chat's name stands in front, such as in Mentions.
- **"Go to message"** (GPUI) is now in the menu of messages in search results,
  user cards and reply windows. In a search or reply window it takes the place
  of "Reply to message", as in Chatterino. It also brings the window with the
  message to the front. From these windows it finds older messages of a chat
  with a long scrollback too (both renderers).
- **Searching several chats** (GPUI) says which chat each result is from.
- **Tab groups**: a new group with one chat disappeared as soon as you closed
  another tab, and could take over the color you had picked for an old group
  with the same name. "Lock Tab Layout" now also holds for the chats in a group
  (both renderers). Dragging an open group by its header did nothing, and pinned
  chats you had hidden with a group's arrow came back by themselves while a
  popup window was open (GPUI).
- **Only show live tabs**: Ctrl+1 to 8 open the tab you count in the tab bar
  (each chat of a group counts) and Ctrl+9 the last one, also when the open tab
  is offline. Ctrl+PgUp and Ctrl+PgDown pass over a group's hidden chats (both
  renderers). Ctrl+Tab and closing a tab no longer land on hidden tabs, "Close
  Group" leaves the group's hidden chats open and says so, and a click on a tab
  no longer moves or groups it (GPUI).
- **Several windows** (GPUI): the channel picker, the quick switcher and new
  splits stay in the window and tab you used, and Ctrl+U hides the tabs of that
  window only.
- **Closing Rusterino** also closes overlays that were still open (GPUI), and
  closing it while it asks about switching the renderer no longer counts as a
  yes (both renderers).
- **Starting Rusterino a second time before its first window was open** (GPUI)
  opened the second one with the legacy renderer.
- **Chats docked over the browser** (both renderers) can't be closed or split by
  a button, menu or hotkey any more, as in Chatterino. Closing one left an empty
  window that no longer followed the browser's channel.
- **Legacy renderer** (egui): after changing the tab, you had to click in the
  chat before you could type. New keys for search, settings and zoom had no
  effect, and a hotkey like Alt+X also typed its letter. A chat opened from a
  user card, a search or a link has the keys once its window is in front.
  Zooming in, or making a window or split smaller, could stop a chat from
  following new messages. Selecting text in merged splits left out lines of the
  other chat, or took hundreds of lines above. In a narrow window or with a big
  zoom, the list of sections in the settings was squeezed to a few letters.
  Logging in again with the same account takes effect at once, not only after a
  restart.

## 0.4.1

**Updating a portable copy to this version** still works the old way, for the
last time: click Install, then wait about 10 seconds until Rusterino opens
again by itself. Opening it yourself before that cancels the update.

If you renamed `rusterino.exe`, or kept only the exe without the zip's other
files, get this version by hand once: close Rusterino, download
`Rusterino.Portable.zip` and put only the `rusterino.exe` from it in place of
yours, under the name yours had. Your settings stay, and from then on updates
work by themselves.

- **Portable copies update themselves reliably** (both renderers): from this
  version on, the app swaps in the new version while it is still open and
  restarts right away. Before, it closed for several seconds first, and opening
  it again in that time silently cancelled the update. Copies with a renamed
  exe, or with only the exe, can update themselves now too.
- **Updates that fail say why**, installed or portable, and can be tried again
  from the update popup.
- **Updates with a space in the Windows user name**: a Rusterino installed only
  for that user couldn't update itself. To get this version, download
  `Rusterino.Installer.exe` and run it once, without uninstalling first. Your
  settings stay, and after that updates work by themselves.
- **Your settings come over from Chatterino, Chatterino7 and Moltorino** (both
  renderers): so far only the tabs did. Now the first start also brings your
  timeout and moderation buttons, highlights, ignores, filters, nicknames,
  commands, hotkeys, user notes, themes and other settings. Already using
  Rusterino? The **Import settings from Chatterino** button in Settings >
  General adds what's missing and never changes what you've set up. For a
  portable Chatterino, use **Import from another folder** next to it. Both tell
  you first what they will add, and which buttons, commands, hotkeys,
  highlights, filters and themes can't come over. They don't bring tabs.
  Accounts, the image uploader and Streamlink's options are never copied,
  because they can hold passwords.
- **Moltorino's tab groups** come over with the tabs on the first start, with
  their names and the closest of Rusterino's group colors, and so do its always
  visible tabs and YouTube chats. Chats that are only open in a muted group are
  muted here too.
- **Click anywhere in a split to type in it** (both renderers): with several
  splits open, a click on the messages, the pinned message, a poll or the edge
  of the message box now moves the typing there, as in Chatterino. Before, only
  the header and the text line itself did (GPUI), and a click on the messages
  left no split to type in (egui).
- **Ctrl+C copies what you selected last** (both renderers): with text still
  selected in the message box, selecting messages and pressing Ctrl+C copied
  the box's text. Typing after it no longer replaces what you had written.
- **Tabs, title bar and chat headers follow the zoom setting** (GPUI): Zoom
  (Settings > General, or Ctrl +/-) only changed the size of the chat. Now the
  tabs, the title bar and the bar above each chat (with the pinned message and
  polls under it) grow and shrink with it too, as in Chatterino.
- **Tab groups without a color** (both renderers): right-click a group and pick
  Group Color > None, or turn off "Show tab group colors" in the General
  settings for all groups at once. Their line then looks like any other tab's.
- **Center tab names** (both renderers): Settings > General > Interface has a
  new switch that puts names in the exact middle of their tabs, unless a name
  is too long for that. Without it, names can sit a little to the left to leave
  room for the close button.
- **Long tab names** (GPUI): a name too long for its tab lost its start as well
  as its end. Now only the end is cut. With the compact tab style, the close
  button no longer touches the name.
- **Smaller gaps around emotes** (GPUI): emotes made their line, and the space
  above the message, taller than Chatterino does. Now they overlap their line
  a little, as in Chatterino, so messages sit closer together.
- **"Limit message height"** (GPUI): a message could be cut through the middle
  of a line even when it wasn't too long, if it had an emote or if the message
  density was "Comfortable". Now its lines are counted, as in Chatterino.
- **Links open privately when you asked for it** (GPUI): with "Open links in
  incognito/private mode" on, clicking a link in chat opened it in a normal
  window. "Open player in browser" in the Followed Channels window did too, and
  its menu now also has "Open link incognito".
- **`/copy` and `/usercard` from moderation buttons and the message menu**
  (GPUI): they did nothing until the next message you sent. Now they work right
  away.
- **Hotkeys that run a command** (`runCommand`) work now (both renderers).
- **Kick and YouTube chats can be muted** (both renderers): "Mute highlight
  sounds" is in their split menu too, under More.
- **Two new things for filters** (both renderers): `author.self` is true for
  your own messages, and `author.login` is the account name where `author.name`
  is the display name.
- **"Do not filter my own messages"** (both renderers) works in Kick and
  YouTube chats too. It only knew your Twitch name, so a split's filters could
  hide what you wrote there.
- **`/completeprediction --choice`** finds the outcome in any case, and by its
  first letters when only one fits (both renderers).
- **Popup windows** (GPUI): their title bar showed the main window's account
  and settings buttons, and the main window lost its own while a popup was the
  window last clicked.
- **Tabs that didn't light up**: a message that arrived together with a chat's
  history, or was replaced right away, didn't mark its tab.
- **Huge animated images** (GPUI): an image whose frames would take more than
  20 MB of memory isn't shown any more, as in Chatterino. A small GIF file
  could take gigabytes. In chat, an emote that big uses a smaller size instead,
  or shows its name if it has none.
- **Menus and dialogs with several splits open** (egui): the right-click menu
  on a message closed right away. And when a dialog, a menu or a question
  closes, the split you were in has the typing again, without a click.

## 0.4.0

YouTube and Kick support is new and experimental. Reading, signing in and
sending have been tried on the real Kick. Mod actions on Kick, and everything
that needs a YouTube sign-in, haven't been tried on the real sites yet.

- **YouTube live chat** (both renderers): add a YouTube chat with the "+"
  button or the split picker by typing an @handle or pasting a channel or
  stream link. Reading needs no Google account. The tab waits for the
  channel's next stream and joins its chat by itself (the link of a scheduled
  stream opens only that stream). It shows badges and emotes, Super Chats,
  Super Stickers, memberships and gifts, and what moderators remove.
  Highlights, ignores, filters and logs work as they do for Twitch.
- **Kick live chat** (both renderers): add a Kick chat the same way, by
  typing the channel's name or pasting its link. Reading needs no Kick
  account, and works without a stream. It shows Kick's badges and emotes, the
  channel's 7TV emotes, replies, subscriptions and gifts, rewards, Kicks,
  hosts, pins, chat modes, and what moderators remove.
- **Chat and moderate on Kick** (both renderers): sign in under Settings >
  Kick to send messages and replies. You sign in on Kick's own page, so
  Rusterino never sees your password. The emote picker and completion have
  Kick's global emotes, but not a channel's own Kick emotes yet. Mods can use
  the user card, moderation mode and `/timeout`, `/ban`, `/unban` and
  `/delete`. Timeouts on Kick last from 1 minute to 7 days.
- **Chat and moderate on YouTube** (both renderers): connect a free Google
  project of your own under Settings > YouTube, with a step-by-step guide,
  then sign in to send messages and use the same mod tools. The page shows how
  much of the day's YouTube quota is left. YouTube can't undo a timeout, and
  Rusterino can only lift bans you made in Rusterino.
- **Twitch, YouTube and Kick in one split** (both renderers): the split
  picker's "Multi" page takes YouTube and Kick chats too. Paste a link, or
  type an @handle for YouTube or `kick:name` for Kick; a plain name is a
  Twitch channel. Messages from the site you aren't sending to have its logo
  in front, and replies and mod actions go to the chat the message is from.
  The GPUI renderer now shows every chat of a "Multi" split; before, it showed
  only the selected one.
- **Platform logo on tabs** (both renderers): "Show platform logo on tabs"
  (Settings > General > Interface, off by default) puts the Twitch, YouTube
  or Kick logo beside a tab's name.
- **Filtered chats keep their messages** (both renderers): a chat with a
  filter now keeps as many matching messages as other chats keep in all, as in
  Chatterino, also in background tabs. Before, it only showed those among the
  chat's newest 1,000 messages, so in a busy chat they were gone soon. In the
  GPUI renderer, searching a filtered chat now finds only what it shows.
- **Dragging a split is safer** (both renderers): a split you're dragging
  keeps its place in its tab until you drop it. Before, closing or moving a
  tab in the middle of a drag could replace another tab's chats, and in the
  GPUI renderer, closing the app then lost the split, and its overlay window
  closed. Keys do nothing during a drag, except Escape, which cancels it. A
  dropped split now gets an equal share of the space, whatever size it had
  before, and what you type next goes to it.
- **See your own timeout or ban** (both renderers): while you're timed out or
  banned in a Twitch or Kick channel, its empty message box says so and counts
  down the time left. You can turn this off with "Show my timeout or ban in the
  message box" (Settings > General > Chat).
- **Closed pop-out windows stay closed** (GPUI): a popped-out window you
  closed could come back after every restart or update. One you closed before
  this update may open once more; close it again and it stays closed.

## 0.3.0

- **Pick several tabs at once** (both renderers): Ctrl+click tabs (or chats
  in a group's panel) to pick them. Drag one to move them all, or right-click
  to move them to a group, remove them from their groups, or view them side
  by side. A bar at the bottom offers the same actions; Escape clears the
  picks.
- **View chats side by side** (both renderers): "View Together" on a group
  (or "Side by side" in its panel) opens one tab with all of the group's
  chats at once, in a row or a grid. Picked tabs can be viewed together the
  same way.
- **Faster tab group navigation** (both renderers): Ctrl+PgDown / Ctrl+PgUp
  go round the chats of the current group (rebindable in Settings >
  Hotkeys), and Ctrl+K can move the current tab into a group by typing the
  group's name.
- **Tab group hints** (both renderers): hovering a group or a chat in its
  panel explains what clicking and dragging do, and a dragged tab shows a
  small label saying what letting go will do ("Add to Group 1", "Remove from
  Group 1").
- **Popped-out windows look right** (GPUI): they now use the same backdrop
  as the main window instead of looking gray and washed out. Popping out a
  tab from a group shows the chat's own name, not the group's.
- **Smoother GPUI**:
  - Tabs slide into place when they move or close, and the selected tab's
    underline glides to the new tab.
  - Page Up / Page Down glide like the smooth mouse wheel.
  - New mentions and highlights pulse briefly when they arrive.
  - Reduce motion now also follows Windows' "Animation effects" setting.
  - The scrollbar's highlight marks cost much less in very long chats.
- **New GPUI options** (Settings > GPUI):
  - **Message density**: Compact, Normal or Comfortable spacing.
  - **Use Windows emoji in chat**: draws emoji with the Windows color emoji
    font instead of images.
  - **Animate emotes at their full frame rate**: smoother fast GIF emotes,
    at a little more CPU.

## 0.2.2

- **Tab groups, redesigned** (both renderers):
  - Make a group by dragging a tab onto another and holding it there for a
    moment (or Shift-drag to group right away). Dragged tabs now follow the
    pointer freely; drop on the middle of a tab to group, on its edge to
    reorder.
  - Click a group's name to open its panel: its chats as tab-styled rows,
    with unread colors and live dots. Drag rows to reorder them, or drag one
    out onto another tab.
  - Pick a chat in the panel to **pin** it as its own tab next to the group.
    Pinned tabs are remembered across restarts; the group's arrow (shown
    only when something is pinned) collapses them.
  - Each group gets its own color, which you can change from its right-click
    menu. A new General setting, "Tab group label", shows the total, the
    live count or both.
  - "Remove from Group" in the tab menu, or drag a tab out. A group left with
    one chat goes back to a plain tab.
- **Updates no longer roll back**: an update could undo itself when a file
  was in use (for example by the browser extension helper). The updater now
  closes every Rusterino process before installing.
- **Nicer 7TV paint glows**: strong name-paint glows now blur around each
  letter and fade out softly, instead of showing as a dark box behind the
  name.
- **Select, copy and right-click in every GPUI chat list**: search
  results, a user card's messages and the reply thread now select text
  by dragging, copy with Ctrl+C, open the message menu with Ctrl or Alt +
  right click, and send mentions, replies and jumps to the split. In all
  chat lists, double click selects a word and triple click a message.
- **GPUI fonts and themes**: a new Semi Light font weight, the font dialog
  now also updates the saved theme you are using, and importing a theme
  tells you when its font isn't installed.

## 0.2.1

- **Smooth at 120 and 144 Hz** (GPUI): the new-message slide and the input
  pulse now follow your monitor's refresh rate instead of stopping near 60.
- **Rounded popup windows** (GPUI): Settings > GPUI Customization >
  "Rounded popup windows" (off by default). User cards, search and chatter
  lists open without the Windows frame, with rounded corners, a soft shadow,
  their own header and a close button.
- **Transparency is simpler**: one Amount slider plus a "Blur what's behind"
  checkbox. The old frosted (acrylic) look tinted the whole window blue while
  focused, so it is gone; old frosted settings now read as blur. Turn blur
  off to see the desktop clearly.
- **Third-party badges are off by default** on new installs (FFZ:AP, Homies,
  Bluzyrino, JilChat, BadgeHQ, Wydios). Turn them on in Settings > General.
  Your existing choice is kept.
- **Username style now works**: the setting changes how chat names are
  written (as sent, lowercase or localized) in both renderers.
- **More settings now do something**: the Helix chat send protocol, long
  alerts and the toast app registration, plus a sweep of other settings that
  were saved but not used.
- **GPUI input**: Ctrl+Backspace deletes the previous word and Ctrl+Delete
  the next one.
- The renderer switch moved: GPUI's tab bar no longer has "Switch to egui"
  (use Settings > GPUI > Renderer); the egui title bar has "Switch to GPUI".

## 0.2.0

- **GPUI is now the default renderer.** New installs, and everyone who never
  picked a renderer, start in GPUI. egui is still there as **egui (legacy)**
  under Settings > GPUI > Renderer (it restarts the app); if you chose egui
  before, you stay on it. Every feature works in both.
- **GPUI looks**: Settings > GPUI > Look picks Classic, Ember, Obsidian
  Cards, Studio Rail, Prism (see-through, frosted), Porcelain (light), OLED
  Black, Neon, Terminal, PowerShell or High Contrast. Many have rounded tabs,
  floating split cards and a pill-shaped input.
- **GPUI Customization**: change any color of the look with a color wheel or
  hex code, with a live chat preview. Pick a font or import your own, save
  themes by name and share them as a code.
- **Smoother and softer**: smooth wheel scrolling, a Mica backdrop on
  Windows 11, rounded and fading menus, emote picker and user cards with soft
  shadows, a short slide for new messages, and a **Reduce motion** switch.
- **Less CPU**: each split's chat is drawn as its own cached view, so quiet
  chats cost almost nothing, and GPUI keeps 100,000 lines of scrollback at a
  small memory cost.
- GPUI fixes: Always on top works and applies to open windows, right-click
  @/reply, emote picker scrolling, a mentions tab highlight, contiguous text
  selection, tab groups show their arrow and member count, reply curves draw
  in front of "Replying to" lines.
- **Updater**: portable updates unpack more reliably.

## 0.1.3

- **User cards stay open** when you click outside them; close them with X.
  The old behavior is still available as "Automatically close user popup
  when it loses focus" in Settings > General.
- **User card extras from Moltorino**, in both renderers:
  - An **"aka" button** next to the user's ID lists their previous Twitch
    names with dates, from logs.zonian.dev (cached for 3 weeks).
  - A **Logs view** shows the user's logged messages in the channel by
    month, with a filter, "Search all history" and links to lurkology.
  - **Profile banners** atop the card (off by default; Settings > General;
    hidden in streamer mode).
- **Hidden users**: `/hide <user>` hides a user's messages, and messages
  that tag them, on this device only. `/unhide <user>` brings them back.
- **Chatty highlight import**: `/importchatty <file>` converts a Chatty
  highlight list into regex message highlights and reports what it skipped.

- **Activity feed split** (from Moltorino): pick "Activity" when choosing a
  split's channel to see subs, gifted subs, cheers, raids, channel point
  redemptions and watch streaks from all your open channels in one place.
  Choose which alerts show (and a minimum for cheers, only some channels,
  hidden users) in Settings > General > Activity Feed, or right-click an
  alert to hide its user or its kind. Works in both renderers.
- **More third-party badges**: FFZ:AP, Bluzyrino, JilChat, Wydios, BadgeHQ
  and Homies (supporter and custom), each with its own toggle under
  Settings > General > Badges. Wydios is off by default.
- **Hide connection messages** after a delay (or right away) in
  Settings > General.
- **Block domain highlights**: set "Your domain" so a username that is part
  of your own domain no longer highlights you.
- **Poll and prediction banners** (read-only) show a channel's running poll
  or prediction above its chat, in both renderers.
- **GPUI emote animation** is timed by the window's frames, and GPUI now has
  the same image memory budget as egui (2x images load only for tooltips).
  Both renderers hold about 200 MB flat on busy setups.
- **GPUI tabs** show the gap between tabs and highlight the one under the mouse.
- **Browser dock**: no more gap at the window's right edge.

## 0.1.2

- **Browser extension support**: install the Chatterino browser extension and
  Rusterino can replace Twitch's chat on twitch.tv. A split docks over the
  page and follows the tab you are watching. Works with Chrome, Edge,
  Firefox and Helium (set up by the installer; not in portable copies).
- **GPUI renderer reached close to egui**: nearly every feature and setting
  now works in both renderers, including message look (alternate rows,
  separators, last read line), tab highlights, emote scaling and Twitch GIFs,
  pausing on hover, the Highlights and Hotkeys pages, a custom Windows title
  bar, animated emotes in every window and 7TV name paints.
- **7TV name paints** are drawn smoothly, with image paints animated and
  soft shadows, in both renderers.
- **Lower memory use**: images get a memory budget (32 MB) with 2x images
  loaded only for tooltips, hidden tabs stop redrawing the window, and
  animation frames share one texture.
- **More settings work**: emote providers, gigantified emotes, chat settings
  (collapse long messages, ASCII art, join/part lines), input settings (hide
  empty input box, slow-mode timer), browser settings (private-mode links,
  start with Windows) and "More messages below" to jump to the newest line.
- A per-run performance log with the version and commit, and a smaller
  duplicate-message suffix that no longer shows in chat.
- The emote button now sits inside the input box.

## 0.1.1

- **Settings folder renamed** to `%APPDATA%\Rusterino`; the old
  `Chatterino2-Rust` folder is moved over on first start.
- **Windows custom title bar**, the "Go to message" jump on deleted and
  pinned lines, user card moderation hotkeys and the Moderate submenu in the
  message menu.
- **Fixes**: the timestamps setting, scrollbar dragging no longer selects
  text, frozen or missing 7TV emotes, dragged tabs no longer bounce between
  wrapped rows, and the user button toggle.
- Many chat appearance settings that were saved but never applied now work.
- **Less CPU and memory**: animations redraw less often, an image memory
  budget, and a performance log (Settings > Dev).
- EventSub opens extra connections when one reaches its subscription limit.
- Update checks run hourly for the first week after a release, then every
  six hours.
- A large part of the GPUI renderer was added: clickable chat, user cards,
  login, settings pages, popup windows, split dragging, notifications and the
  emote picker.

## 0.1.0

The first stable release: a Windows port of Chatterino7 in Rust.

- Tabs, splits, tab groups, popup windows and an always-on-top overlay window.
- Twitch, BTTV, FFZ and 7TV emotes and badges, 7TV name paints, personal
  emotes, animated avatars, cheermotes and third-party badges.
- Highlights, ignores, filters, mentions, whispers, reply threads, chat
  commands (including moderator commands, polls and predictions), emote
  picker and tab completion.
- User cards, user notes, pronouns, moderation tools and AutoMod.
- Live notifications, chatter list, followed channels, quick switcher, chat
  logging, streamer mode, Streamlink and link previews.
- Technorino extras: client detection, Markdown and file uploads (opt-in).
- Much lighter than C++ Chatterino: compact message storage, only visible
  messages laid out, old scrollback kept on disk.
- Built-in updater with stable and beta channels, and the first (experimental)
  GPUI renderer.
