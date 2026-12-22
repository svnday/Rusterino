<img src="resources/icon.png" width="96" align="right" alt="Rusterino logo">

# Rusterino

A chat client for Windows for Twitch, YouTube and Kick, rebuilt in Rust from
[Chatterino 2](https://github.com/Chatterino/chatterino2) and its
[Chatterino7](https://github.com/SevenTV/chatterino7) fork. It aims to work
and look like Chatterino7 while using far less memory and CPU, even with many
channels and long scrollback.

Rusterino is an **unofficial** project, made just for fun as a test for some
friends. It is not made by or affiliated with the Chatterino or 7TV teams, so
please report its bugs here, not to them.

What it shares with Chatterino is a port, not a reimagining: each feature was
built by reading the C++ code that implements it and reproducing its behavior.
`PARITY.md` lists those features with the C++ files they came from.

## Download

**[⬇ Download the installer for Windows](https://github.com/svnday/rusterino/releases/latest/download/Rusterino.Installer.exe)**
(64-bit Windows 10 or 11)

1. Run `Rusterino.Installer.exe`.
2. Windows may say **"Windows protected your PC"**, because the app is not
   code-signed. Click **More info**, then **Run anyway**.
3. Click through the installer, then start **Rusterino** from the Start menu.

Other downloads:

- **Portable** (no install, settings stay in its folder):
  [Rusterino.Portable.zip](https://github.com/svnday/rusterino/releases/latest/download/Rusterino.Portable.zip).
  Right-click it, **Extract All**, then run `rusterino.exe` from the extracted
  folder.
- **Beta**: the newest build of `master`, rebuilt after every change and
  untested: [nightly installer](https://github.com/svnday/rusterino/releases/download/nightly/Rusterino.Nightly.Installer.exe),
  [nightly portable](https://github.com/svnday/rusterino/releases/download/nightly/Rusterino.Nightly.Portable.zip).
- Every version and its release notes: [Releases](https://github.com/svnday/rusterino/releases).
  A shorter summary of what changed in each version is in the
  [changelog](CHANGELOG.md).

**Updates** come by themselves: when a newer version is out, an update
button appears at the top right of the window; click it, then **Install**.
To get beta builds instead of stable releases, tick **Settings > General >
Beta > Receive beta updates**.

**Your Chatterino settings are safe.** Rusterino never writes to Chatterino's
folder (`%APPDATA%\Chatterino2`), and it installs to its own program folder, so
Chatterino itself is untouched and can run beside it. Rusterino only _reads_
from Chatterino's folder: its image cache (to avoid re-downloading emotes) and
what you set up there.

**Coming from Chatterino, Chatterino7 or Moltorino?** On its very first start,
Rusterino brings over your tabs and your settings by itself: timeout and
moderation buttons, highlights, ignores, filters, nicknames, commands, hotkeys,
user notes, themes and the rest. If you already use Rusterino, or your
Chatterino is a portable one, click **Import...** or **Choose folder...** under
**Settings > General > Import from Chatterino**. That adds what's missing and
leaves what you've already set up as it is; your tabs stay the same. It first
tells you what it will add, and what Rusterino has no place for. Anything that
can hold a password is never copied, so sign in again under **Settings >
Accounts**, and set up the image uploader and Streamlink's options again if you
use them.

Where Rusterino keeps its own data:

- **Installed**: `%APPDATA%\Rusterino` (versions up to 0.1.0 used
  `%APPDATA%\Chatterino2-Rust`; newer versions move it over by themselves).
- **Portable**: the `Settings`, `Cache` and `Logs` folders next to
  `rusterino.exe`. Nothing goes to `%APPDATA%`.
- **Sign-ins** (both): Windows Credential Manager, not a file.

Moving from portable to installed: install Rusterino, close it, then copy the
portable `Settings` folder over `%APPDATA%\Rusterino\Settings` (Win + R, type
`%APPDATA%\Rusterino`). Start Rusterino again. The portable copy keeps working
on its own. For maintainers: [making a release](docs/releasing.md).

## Uninstall

- **Installed**: open **Settings > Apps > Installed apps** (on Windows 10:
  **Apps & features**), find **Rusterino**, click **...** (or the app)
  and **Uninstall**.
- **Portable**: close the app and delete its folder. That removes everything
  except your sign-ins, settings included.

Uninstalling keeps your settings, accounts and logs in case you install it
again. To remove those too, press **Win + R**, type `%APPDATA%`, press Enter,
and delete the `Rusterino` folder (and `Chatterino2-Rust`, if it is still
there from an old version). To remove your sign-ins, do it in the app before
you uninstall it: under **Settings > Accounts**, **YouTube** and **Kick**.

## Features

Everything you use in Chatterino7:

- Tabs, splits and popup windows with Chatterino's layout and hotkeys
- Twitch, BTTV, FFZ and 7TV emotes and badges, including 7TV name paints,
  personal emotes and animated avatars
- Highlights, ignores, filters, mentions and whispers
- Emote picker, tab completion, reply threads and chat commands
- User cards, user notes, pronouns and moderation tools (AutoMod, moderation
  buttons)
- Live notifications, chatter list, search, chat logging, streamer mode and
  themes
- Kick chats ([more below](#youtube-and-kick))

And some things it doesn't have:

- **Much lighter**: a stored chat message takes about 360 bytes, and with a
  long scrollback limit the older lines move to a file on disk, so 100,000
  lines of scrollback cost about 4 MB of memory. Only the messages on screen
  are laid out, so an idle window uses next to no CPU.
- **YouTube live chat**, also merged with Twitch and Kick chats in one split
  ([more below](#youtube-and-kick)).
- **Tab groups**: gather tabs under one tab that opens like a folder, pin the
  chats you want at hand, or view a whole group side by side. Ctrl+click picks
  several tabs at once.
- **Overlay window**: a see-through, always-on-top chat for streaming or games
  (split menu > Popup overlay).
- **[Technorino](https://github.com/2547techno/technorino) extras**: client
  detection (opt-in), Markdown in chat, uploading any file (not just images),
  `#channel` links and `/mods`, `/vips`, `/founders` for any channel.
- **Replace Twitch chat in the browser**: with the Chatterino browser
  extension (Chrome, Edge, Firefox, Helium), a Rusterino split docks over
  Twitch's own chat on twitch.tv and follows the tab you watch.
- **[Moltorino](https://github.com/EEVA-inc/Moltorino) extras**: an activity feed split
  (subs, gifts, cheers, raids, redemptions from all your channels in one
  place), read-only poll and prediction banners, and on the user card a
  previous-names ("aka") list, a logs view and optional profile banners.
- **Extra third-party badges** (FFZ:AP, Homies, Bluzyrino, JilChat, BadgeHQ,
  Wydios), each with its own toggle (off by default).
- **Hidden users** (`/hide`, `/unhide`), import of Chatty highlight lists
  (`/importchatty`), hiding connection messages, and user cards that stay open
  when you click away.
- **Built-in updater** with a stable and a beta channel.
- **Looks and themes** (GPUI): eleven looks, a color and font customizer,
  Windows 11 Mica, a see-through window with optional blur, rounded popup
  windows, three message densities, and smooth scrolling (up to 144 Hz).

### YouTube and Kick

Add a chat with the "+" button or the split picker: pick the site and type the
channel's name (an @handle on YouTube), or paste a link. Reading needs no
account on either site. To send messages and moderate, sign in:

- **Kick**: Settings > Kick > **Sign in with Kick**. You sign in on Kick's own
  page. Kick only lets apps with a server do that, so the sign-in passes
  through [a small one](server/README.md) that keeps nothing. Messages and mod
  actions go straight to Kick.
- **YouTube**: Settings > YouTube has a step-by-step guide to connect a Google
  project of your own. It's free and takes about five minutes. Google gives
  each project a daily quota, and the page shows what is left of it. Timeouts
  on YouTube can't be undone, and Rusterino can only lift bans you made in
  Rusterino.

For a streamer who is live on more than one site, the split picker's "Multi"
page merges their chats into one split. Replies and mod actions go to the chat
the message is from.

Both are new and **experimental**: some things may be missing or not work
right, and a change on the site's side can break them until Rusterino is
updated.

### Renderers

Rusterino draws its windows with one of two renderers. Pick one under
**Settings > GPUI > Renderer** (changing it restarts the app):

- **GPUI** (default): built on the toolkit of the Zed editor. Text is drawn
  by Windows (DirectWrite), idle chats cost almost no CPU, and it can do
  things egui can't: a see-through blurred window, soft shadows, rounded
  floating panels and smooth scrolling. It has the same features as egui.
- **egui (legacy)**: the older renderer. Everything works here too, but
  nothing new is built just for it. If you chose egui before 0.2.0, you stay
  on it.

Both renderers share the same chat, settings and accounts, so nothing is lost
when you switch (**Switch to egui** is in the GPUI settings, and egui has a **Switch to GPUI** button in its title bar). Bug fixes and
features land in both. If GPUI can't start, or the app crashed, Rusterino
falls back to egui for that run.

**GPUI looks.** Settings > GPUI Customization > Theme: Classic, Ember,
Obsidian Cards, Studio Rail, Prism (see-through and frosted), Porcelain
(light), OLED Black, Neon, Mono Terminal, PowerShell and High Contrast. The
same page changes any color with a wheel or hex code, lets you pick or import
fonts, and saves themes by name or as a share code.

## Support

- **Bugs**: [open a bug report](https://github.com/svnday/rusterino/issues/new?template=bug_report.yml).
  It asks for your app version (Settings > About) and Windows version.
- **Questions and ideas**: [open an issue](https://github.com/svnday/rusterino/issues/new),
  or message `sundei` on Discord.

## Building

Install [Rust](https://rustup.rs) (stable), then from the repository root:

```powershell
cargo run --release -p chatterino-app
```

Run the checks that CI runs:

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

On Linux, the sound backend needs the ALSA headers (`libasound2-dev`).

## Layout

| Path              | What it holds                                               |
| ----------------- | ----------------------------------------------------------- |
| `crates/`         | The Cargo workspace: app, core, Twitch, YouTube, Kick       |
| `resources/`      | Images, sounds, themes, emoji and TLD data for the app      |
| `server/`         | The small server that Kick sign-ins pass through            |
| `.CI/`            | Windows installer and portable zip packaging                |
| `docs/rust-port/` | Screenshots of the port                                     |
| `scripts/`        | Refreshes the emoji, TLD and badge data; tests the GPUI app |
| `PARITY.md`       | Feature inventory against the C++ app                       |
| `RUST_ROADMAP.md` | How the port was planned and built                          |

The C++ source used as the reference was removed after parity. It stays in
git history: commit `c24d898` has it.

## Credits

Rusterino is based on the work of the
[Chatterino 2](https://github.com/Chatterino/chatterino2) contributors and the
[Chatterino7](https://github.com/SevenTV/chatterino7) team. Its behavior,
resources (images, sounds, themes) and much of its design come from those
projects. The people who built Chatterino are listed in the app under
Settings, About.

## License

MIT, see [LICENSE](LICENSE). Third-party licenses are in `LICENSES/` and
`resources/licenses/`, and are shown in the app under Settings, About.
