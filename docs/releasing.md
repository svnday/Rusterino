# Releasing

The app has two update channels, both on the
[GitHub releases page](https://github.com/svnday/rusterino/releases):

| Channel    | Where it comes from                                                      | Who gets it                                                          |
| ---------- | ------------------------------------------------------------------------ | -------------------------------------------------------------------- |
| **Stable** | A release you make on purpose by pushing a `rust-v*` tag                 | Everyone, by default                                                 |
| **Beta**   | The rolling `nightly` pre-release, rebuilt after every merge to `master` | People who tick **Receive beta updates** (Settings > General > Beta) |

Both are built by `.github/workflows/rust-release.yml`. Every release carries
an `update.json` that the app's updater reads (`crates/chatterino-session/src/updates.rs`):

- stable reads `releases/latest/download/update.json`,
- beta reads `releases/download/nightly/update.json`.

The app checks when it starts, when the beta setting changes and, while it
stays open, every hour until 2026-12-26, then every 6 hours (or right away
with **Settings > About > Check for updates**). If the build online is from a
newer commit than the running one, an update button appears in the tab bar. **Install** downloads the installer,
closes the app, installs and starts it again. A portable copy downloads the
portable zip instead and replaces its own files while it runs (`updates/portable.rs`),
then restarts. Settings are kept. A build is never "updated" to an older commit, so
someone who leaves beta stays on their build until stable catches up.

There is nothing to do for beta: merging to `master` publishes it.

## Making a stable release

1. Pick the new version, e.g. `0.2.0` ([semver](https://semver.org): bump the
   last number for fixes, the middle one for new features).
2. Add a section for the new version to [`CHANGELOG.md`](../CHANGELOG.md):
   move what is under **Unreleased** into a `## 0.2.0` heading and tidy it
   into the few changes users will notice (not every pull request; GitHub's
   generated notes already list those). Leave an empty **Unreleased** section.
3. Set it in the root `Cargo.toml` (`[workspace.package]` `version = "0.2.0"`)
   and run `cargo check` so `Cargo.lock` follows. Open a pull request with the
   change (together with the changelog) and merge it.
4. Tag the merged commit and push the tag. In PowerShell, from your clone:

   ```powershell
   git checkout master
   git pull
   git tag rust-v0.2.0
   git push origin rust-v0.2.0
   ```

   Or on GitHub: **Releases > Draft a new release > Choose a tag**, type
   `rust-v0.2.0`, target `master`, paste the new changelog section as the
   notes, then **Publish release**. The workflow adds the files, and puts the
   download help and the list of pull requests below your notes. Until it is
   done, the README's download links don't work, because the new release has
   no files yet.

5. Wait for the **Rust release** workflow
   ([Actions tab](https://github.com/svnday/rusterino/actions/workflows/rust-release.yml))
   to finish, about 15 minutes. It checks that the tag matches the Cargo version
   (it fails if you skipped step 3), builds the installer and portable zip, and
   publishes the release as **Latest** with generated release notes.

Within 6 hours (or on their next start) everyone on stable sees the update
button. You can edit the release notes on GitHub afterwards. If you pushed the
tag from PowerShell, paste the new changelog section there.

## If something goes wrong

- **The workflow failed on "Check the tag matches the Cargo version"**: delete
  the tag (`git push origin :refs/tags/rust-v0.2.0` and `git tag -d rust-v0.2.0`),
  do step 3, then tag again.
- **A release is broken**: publish a fixed one with a higher version. To pull
  a bad release back right away, delete it on the releases page; stable then
  falls back to the previous release, and people who already installed the
  broken one stay on it until the fix is out.
- **Updating failed on someone's PC**: the error is in
  `%APPDATA%\Rusterino\Misc\update-log.txt` (`%APPDATA%\Chatterino2-Rust\...`
  while they are still on 0.1.0) (portable copies: `Misc`
  inside their folder). After 0.4.0 the update popup shows the last error too.
  They can always download the installer or the zip again by hand.
