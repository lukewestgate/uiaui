# UIA Inspector

A Windows inspector for the accessibility elements exposed by another app. The shared Rust core owns indexing, scheduling, inspection, highlighting, and watches. The portable CLI and the Tauri desktop app each run an independent inspection session.

## Desktop app and downloads

Build both Windows x64 downloads from the repository root:

```powershell
.\scripts\package-windows.ps1
```

The script uses the Windows Rust toolchain, Microsoft C++ Build Tools, and Node.js with npm. It writes the downloads to `target/dist/`.

| Download | Contents |
| --- | --- |
| `uiaui-cli-windows-x64.zip` | Extract and run `uiaui.exe` directly from a terminal. |
| `uiaui-desktop-windows-x64-setup.exe` | Installs UIA Inspector for the current user. Select **Install command-line tool** to install the same CLI and add it to the user PATH for new terminals. |

The desktop installer provisions WebView2 when needed. The local builds are unsigned. Run the desktop app in development with `npm ci` followed by `npm run tauri dev` from `desktop/`.

Desktop preferences are stored per user. Choose a process or window to open its collapsed UIA tree. Double-click a branch to expand or collapse it. Use the top-left switcher to change applications. Search shows matches in the tree pane, and **Reveal in tree** opens the hierarchy around a match.

Hover an element to preview its outline on the target. **Follow selection** keeps the current element outlined until you select another one. Check any number of tree rows to keep their outlines visible as you browse. Selecting an element opens Details and automatically watches its readable properties, including values inside supported patterns. Changes update the displayed values and pulse the target outline twice. Settings and Diagnostics are available from the application menu.

## Run the CLI on Windows

Use a stable Rust toolchain for Windows and the Microsoft C++ Build Tools with the Windows SDK. From a terminal in this directory, run:

```powershell
cargo run --locked
```

Or build the standalone executable with `cargo build --locked --release` and run `target\release\uiaui.exe`.

At the prompt, type:

```text
targets
attach 2
status
search text editor
dump
inspect 17 --details
highlight 17
```

Use a selector from your own `targets` output and the number from an element's `[#id]` label. Process selections follow the process's top-level windows. Window selections stay scoped to the chosen window.

To search by AutomationId, type `search SaveButton` with the ID you want. Search checks both Name and AutomationId and puts exact AutomationId matches first.

Use `--aid`, `--name`, and `--type` to narrow results. All supplied filters must match. Name and AutomationId use fuzzy matching by default. Add `--exact` for full case-insensitive text matches. Control types such as `Button` always match the full type.

```text
search --aid SaveButton --type Button --exact
highlight --name Save --type Button --exact
inspect --aid SaveButton --exact --details
dump --name "Settings window" --exact > settings.txt
```

`highlight` outlines all matching elements together and reports any it cannot draw. `inspect`, `children`, `dump`, and `refresh` accept the same filters. When several elements match, they list the element IDs so you can choose one.

Use `h 17 --hold` to keep the outline visible as the element moves or resizes. It hides when the pinned element is off-screen and returns when that same element is drawable again. Use `unhighlight` to clear it, or issue another highlight without `--hold` for a new two-second outline.

Quote filter values that contain spaces. Use `search -- --literal` to search for text that starts with `--`.

Shortcuts are case-insensitive. Use `s` for search, `h` for highlight, `i` for inspect, `c` for children, `d` for dump, `r` for refresh, and `m` for more. Use `t` for targets, `a` for attach, `dt` for detach, `st` for status, `diag` for diagnostics, `?` for help, and `q` for quit. For example, `h --aid SaveButton --exact` works like the full highlight command.

`inspect <id> --details` reads the selected element's exposed UIA properties, including bounds, IDs, accessibility metadata, and readable pattern values. It lists supported patterns separately. The properties available depend on the target's UIA provider.

`dump` prints the full indexed tree and `dump <id>` prints just that subtree. `children` lists indexed roots and `children <id>` shows one level beneath an element. `more` pages through the last search or children listing. Run the command again to pick up updates. `help` lists every command and `quit` exits.

Live operations return a request number in an interactive terminal. Their replies arrive under that number while the prompt stays available. Up and Down recall commands from the current run. The shell also accepts one command per line on redirected stdin and waits up to 15 seconds for each live reply in that mode.

Use `>` at the inspector prompt to save the formatted output as UTF-8 text. Quote paths that contain spaces. A successful write replaces the file. Live commands save their output when the reply arrives.

```text
dump > tree.txt
search text editor > "search results.txt"
more > "search page 2.txt"
inspect 17 --details > element.txt
```

Search and `more` save one page per command. Use `dump` for the entire indexed tree.

Indexed rows show a compact `aid=` label for AutomationId. The plain-text tree uses two spaces per level, so VS Code can fold each branch when you open a dump such as `tree.txt`.

### Watch property changes

`watch 17` pins an element and compares its readable UIA properties about once a second. It prints only changed fields with their old and new values. Watch by element ID or by a selector that matches one element. A watch keeps the original element identity even if the target creates a similar control.

```text
watch 17
watch 23 --fields bounds,selected
watch --aid Item42 --exact --fields selected,visible --interval 250 > changes.txt
watch
unwatch 23
unwatch all
```

With `--fields`, the default interval is 500 ms. Use `--interval` in milliseconds, with a minimum of 100. Field names are case-insensitive and accept `bounds`, `selected`, `visible`, or UIA property names such as `IsEnabled`. Running `watch` again on an element replaces its settings and starts a new baseline.

Redirecting a watch replaces the log when the watch starts and appends changes until the watch ends. Keep the CLI input stream open for ongoing updates when driving it with redirected stdin.

## Coverage and freshness

Search covers the exposed raw UI Automation tree of the selected target. Results appear as discovery progresses. `Current` means there are no outstanding refreshes. Virtualized or otherwise unexposed items may be absent. If the target closes, the last snapshot remains searchable as stale until you detach or attach to another target.

Provider events normally trigger refreshes of the affected branch. Reconciliation covers changes that produce no usable events. Its default interval is 10–120 seconds per window. For faster feedback while debugging a provider, run:

```powershell
cargo run --locked -- --reconcile-min 2 --reconcile-max 10
```

Use `refresh` for the whole scope or `refresh <id>` for a branch. Use `diagnostics` to see first-result latency, initial coverage, local search and live request timings, event counts, and recent errors.

## Verify

Run `cargo test --locked` for focused unit tests. To smoke-test the native integration, attach to a running standard Windows app, find an element, inspect it, and highlight it. Change an exposed control in the target and search again to see the refreshed results. Close the target and check that `status` reports it unavailable and a new search labels the retained results stale.
