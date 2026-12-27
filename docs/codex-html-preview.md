# Local Codex HTML preview

Select a local `.html`, `.htm` or `.xhtml` in the Codex source pane. The pane
shows the file as text. Press `o` with that pane focused or double-click the tab
filename to render the page in a separate WebKitGTK window. Rendering runs
JavaScript. Closing the window leaves the original source and CLI session open.

## Read and navigate

| Action | Key or control |
| --- | --- |
| Find text in the rendered page | `Ctrl+F` |
| Next or previous match, wrapping at either end | `Enter` or `F3`, with `Shift` for previous |
| Match case while Find is open | **Aa** or `Ctrl+I` |
| Match at the start of a word while Find is open | **Ab…** or `Ctrl+B` |
| Zoom in or out | `Ctrl++`, `Ctrl+=` or `Ctrl+-` |
| Restore 100% | `Ctrl+0` |
| Reload | `Ctrl+R` or `F5` |
| Pause or resume automatic reloads | **Live** or `Ctrl+Shift+R` |
| Back or forward through local pages | `Alt+Left` or `Alt+Right` |
| Open the original file in the system browser | **Open in browser** or `Ctrl+O` |
| Dismiss the zoom menu, Find, then the window | `Esc` |
| Close the window directly | `Ctrl+W` |

Find ignores case by default. Word starts match `alpha` in `alphabet` and
skip `xalpha`. Combine both options to also skip `Alpha`. The query is limited
to 1,024 characters. Shorten an overlong paste before searching. The counter
shows `1000+ matches` above 1,000 and updates as you step through text added
by page scripts. `F3` reopens the last query for this document. Navigating to
another document clears the query and options.

Zoom stays between 30% and 300%. The numeric keypad also works. Anvil, Forge,
Ember and Aether use 15% changes and show zoom controls in the title bar.
Click the percentage to reset. Frost opens a menu from the percentage and
steps through fixed levels, including 100%, 110% and 125%. The browser button
keeps its icon when the window is too narrow for the label.

## Saving changes

**Live** starts enabled. Saving the page or a loaded local asset schedules a
reload after 300 ms of quiet. Saves during a load wait for it to finish.
Reloading runs scripts again and can reset form inputs. Pause Live while
interacting with a form. Use `F5` to pick up edits made during a pause.

For a stable reading position give the visible section a unique HTML `id`.
When Live reloads, the viewer tries to keep that section at the same screen
offset even if content above it changed. It falls back to the old scroll
offset, or to WebKit's own restoration on older installations. Open Find
queries are recounted without jumping to the first match. A new search or an
explicit direction entered during reload applies after position restoration.

When an editor moves the page aside, Live keeps the last rendered copy and
waits for the replacement. If a reload happens during the gap, the viewer
keeps your search options and accepts edits without searching the error text.
Once the page returns, previously served styles and scripts can recover
independently when the same document requests them again. A fragment change
stays within that document. A changed query string starts a new one.

The viewer watches up to 128 files per page, including files awaiting a
replacement. Use Reload for additional files. A previously unseen missing
file needs a manual reload after creation.

## Runtime and local resources

The host embeds [the Python helper](../src/codex_preview/html_preview.py) and
starts `/usr/bin/python3 -I` in a separate process. On Debian or Ubuntu the
optional packages are `python3-gi`, `gir1.2-gtk-3.0` and `gir1.2-webkit2-4.1`.
The host selects `JTERM_PREVIEW_ZOOM=steps` for Frost and
`JTERM_PREVIEW_ZOOM=percent` for the other hosts.

Each window uses an ephemeral WebKit context. A private URI scheme serves
supported regular files up to 64 MiB apiece from the selected directory and
its subdirectories. Hidden assets, symbolic links and paths outside this tree
are excluded. The explicitly selected document may itself be hidden.
Local scripts may read permitted neighboring resources. There is no terminal
bridge or HTTP listener. The preview blocks external pages, remote resources,
downloads, file selection and WebKit permission requests.

Use the system browser for pages that need external resources or a different
origin. The browser opens the original file even after local navigation. If
the embedded viewer is unavailable, the launcher tries the system browser
and then the desktop opener. Those applications use their own settings.

## Verification

Run the headless checks in the core checkout with
`python3 -I scripts/test-codex-html-preview.py`. Each product has a matching
entry point which finds the exact core source through Cargo metadata.
With dependencies cached, set `CARGO_NET_OFFLINE=true` to run it offline.

Run the native checks on a private X display using the system Python and its
GTK bindings. The suite exercises both zoom profiles and checks that 12 loads
of a page with 63 stylesheets create only 64 file monitors in total.

```sh
(
  set -eu
  profile=$(mktemp -d)
  trap 'rm -r -- "$profile"' EXIT
  mkdir -m 700 "$profile/runtime"
  env -i PATH=/usr/bin:/bin LANG=C.UTF-8 HOME="$profile" \
    XDG_RUNTIME_DIR="$profile/runtime" GDK_BACKEND=x11 \
    WEBKIT_DISABLE_DMABUF_RENDERER=1 LIBGL_ALWAYS_SOFTWARE=1 CODEX_TEST_WEBKIT=1 \
    xvfb-run -a -s '-screen 0 1600x1200x24 -nolisten tcp' \
    dbus-run-session -- /usr/bin/python3 -I scripts/test-codex-html-preview.py
)
```

For end-to-end coverage, the [native sidebar smoke](../scripts/native-codex-sidebar-smoke.py)
uses a disposable CLI profile, a loopback Responses fixture and a private
display. Run it in an isolated Linux test environment with only loopback
networking, a locally installed Codex CLI, Pillow and the frontend binaries.
X11 needs Xvfb, xauth, xdotool and ImageMagick. Set `BIN` to the directory
containing the built binaries and use a new output directory for each run.

```sh
python3 scripts/native-codex-sidebar-smoke.py --html-preview \
  --output /tmp/html-preview-x11 --codex "$(command -v codex)" \
  --responses-fixture ../frost/scripts/native_codex_responses_fixture.py \
  anvil="$BIN/anvil" forge="$BIN/forge" ember="$BIN/ember" frost="$BIN/frost" \
  aether="$BIN/tauri-terminal-lab"
```

For Wayland add `--backend wayland --pointer-client /path/to/native-pointer`
and choose a new output directory. This uses headless Sway with Xwayland
disabled, `wtype`, `grim` and the compiled virtual pointer fixture.
The smoke checks that the first click opens the source only. It then opens
the real viewer with `o`, measures a 200 px marker at the host's zoom level,
finds the only case-sensitive word-start match, replaces the stylesheet
atomically and checks the updated marker at the reading position. The
screenshots and `summary.json` record those checks and the return to source.
