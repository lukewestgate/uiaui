# UIA Inspector

A Windows inspector for the accessibility elements exposed by another app. The shared Rust core owns indexing, scheduling, inspection, highlighting, and watches. The portable CLI and the Tauri desktop app each run an independent inspection session.

## Desktop and CLI capability catalog

| Capability | Status | Desktop entry point | CLI entry point | Shared behavior and parity target |
| --- | --- | --- | --- | --- |
| Target attachment | Both | Choose a target, target switcher, **Disconnect Target** | `targets`, `attach`, `detach` | Attach to an entire process or one window. Each client owns its session. |
| Reattach and recall targets | Both | Automatic while waiting, **Recent targets** in the target chooser, **Reattach when the target reopens** and **Reopen the last target on launch** in Settings | Automatic while waiting, `attach last`, `reconnect on\|off`, `--no-reconnect` | When the target closes, the session keeps its stale index and waits. When exactly one new process or window matches the executable, AppUserModelID, window class, and title, it reattaches with new element IDs. Targets that were already running are never chosen. If several match equally well, the user chooses. |
| Pick a window | Both | **Pick window** in the target chooser or switcher | `pick window` in an interactive terminal | Outline eligible windows on hover, attach on click, and preserve the current session on Escape. |
| Pick an element | Both | **Pick elements**, then hold the key configured in Settings and click | `pick element` in an interactive terminal | Preview within the attached scope, capture the click, and retry while the branch indexes. Desktop reveals the element. CLI prints its element ID and ancestor path. |
| Browse the tree | Both | Expand or collapse branches in the tree pane | `children [selector]` | Browse indexed parent and child relationships in the attached scope. |
| Select a tree view | Both | Settings → Discovery and freshness → **UI Automation tree** | Start with `--tree-view raw\|control`. Check `status` for the active view | Raw is the default. Changing views in an attached desktop session rebuilds the index and invalidates element IDs. |
| Refresh and reconcile | Both | Target menu → **Refresh Current Scope** or **Refresh Selected Branch**. Reconciliation intervals in Settings | `refresh [selector]`, `--reconcile-min`, `--reconcile-max` | Refresh the scope or one branch. Periodic reconciliation covers changes without usable UIA events. |
| Control background discovery | Both | Target menu → **Pause/Resume Background Discovery**. **Event-driven refresh** in Settings | `pause`, `resume`, `events on\|off`, `status` | Pause automatic scans independently of event subscriptions. Explicit refresh remains available while background discovery is paused. |
| Search text and control type | Both | Search bar and **Filters** | `search`, `--name`, `--aid`, `--exact`, `--type` | Search indexed names and AutomationIds with fuzzy or exact matching. |
| Filter by window, freshness, and multiple types | Both | **Filters** | `--window ID`, `--freshness current\|stale\|unavailable`, repeatable `--type` | Values within the type or window category combine with OR. Different categories combine with AND. Window IDs belong to the current session. |
| Filter visibility | Both | **Visibility** filter | `--visibility on-screen\|off-screen\|unknown` | Match indexed visibility. Unknown means the provider did not supply a usable value. |
| Sort search results | Both | Result sort menu | `search --sort relevance\|name\|aid\|type` | Relevance is the default. Text sorts use the Windows locale and compare numbers numerically. |
| Inspect live properties and patterns | Both | Select a row to open **Details** | `inspect <selector> --details` | Read available UIA properties and supported patterns. |
| Highlight elements | Both | Hover rows, check rows, or enable **Follow selection** | `highlight <selector> [--hold]`, `unhighlight` | Outline elements where the target provides drawable bounds. Held outlines track the chosen elements. |
| Style outlines and pin highlights incrementally | Planned gap (lower priority) | Highlighting settings and row checkboxes | A highlight command replaces the previous set | Desktop settings control border color, thickness, and labels. Rows can be added to or removed from the checked set independently. |
| Watch property changes | Both | Select an element to watch its properties in **Details** | `watch`, `unwatch` | Track property changes on the original element identity and pulse its outline when values change. |
| Status and diagnostics | Both | Status bar and View → **Diagnostics** | `status`, `diagnostics` | Report coverage, freshness, timings, event activity, and recent errors. |
| Layout and automatic selection | Client-specific | Pane layout, **Reveal in tree**, and selection after an element pick | — | Desktop workspace behavior. |
| Paged output, tree dumps, and redirection | Client-specific | — | `more`, `dump [selector]`, `> file` | CLI output and scripting behavior. |

When adding a shared capability, add its entry point to both clients or record the gap here in the same change.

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

Desktop preferences are stored per user. If the target closes, the inspector waits for it to reopen and reattaches. Desktop restores the selected element and checked highlights when it finds them in the new tree. Recent targets are listed in the target chooser. Choose a process or window to open its collapsed UIA tree. Double-click a branch to expand or collapse it. Use the top-left switcher to change applications. Search shows matches in the tree pane, and **Reveal in tree** opens the hierarchy around a match.

Hover an element to preview its outline on the target. **Follow selection** keeps the current element outlined until you select another one. Check any number of tree rows to keep their outlines visible as you browse. Selecting an element opens Details and automatically watches its readable properties, including values inside supported patterns. Changes update the displayed values and pulse the target outline twice. Settings and Diagnostics are available from the application menu.

## Run the CLI on Windows

Use a stable Rust toolchain for Windows and the Microsoft C++ Build Tools with the Windows SDK. From a terminal in this directory, run:

```powershell
cargo run --locked
```

Or build the standalone executable with `cargo build --locked --release` and run `target\release\uiaui.exe`.

The CLI uses the Raw UI Automation tree by default. To use Control view, start with `uiaui --tree-view control` or `cargo run --locked -- --tree-view control`. Run `status` to see the active view. The startup choice applies to every target you attach to in that CLI run.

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

In an interactive terminal, run `pick window` to attach by pointing at a window. Hover to preview its outline and click to attach. The CLI clears the outline, prints the target name and PID, and returns to the prompt. Press Escape to return to the prompt with your current session intact.

With a target attached, run `pick element`, then hover over and click an element in that target. The CLI clears the preview and prints the picked element ID and its path from the tree root. Use the numeric ID with `inspect`, `dump`, `highlight`, or `watch` in the same session. Press Escape to cancel, including while the clicked branch is indexing.

To search by AutomationId, type `search SaveButton` with the ID you want. Search checks both Name and AutomationId and puts exact AutomationId matches first.

Use `--aid`, `--name`, `--type`, `--window`, and `--freshness` to narrow results. Different filter categories must all match. Repeat `--type` or `--window` to match any value in that category. Name and AutomationId use fuzzy matching by default. Add `--exact` for full case-insensitive text matches. Control types such as `Button` always match the full type, ignoring case.

Run `children` to find the root element IDs for `--window` in the current session. Use `--freshness current` for indexed elements with no known staleness, `--freshness stale` for elements awaiting revalidation, or `--freshness unavailable` for retained results after the target closes. Desktop live checks can also mark individual elements unavailable.

Use `--visibility on-screen`, `--visibility off-screen`, or `--visibility unknown` to filter by indexed visibility. The index uses UI Automation's off-screen property and treats hidden or minimized windows as off-screen. Use `refresh` to update the index when the provider's visibility changes.

Use `search --sort name`, `--sort aid`, or `--sort type` to choose the order before results are paged. The default `--sort relevance` keeps the best matches first.

```text
search --aid SaveButton --type Button --exact
search --window 1 --type Button --type Edit --freshness current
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

`watch 17` outlines an element and compares its readable UIA properties about once a second. When a value changes, the outline pulses twice and the CLI prints the old and new values. Each active watch has its own outline when drawable. Use `unwatch 17` to remove that watch and its outline, or `unwatch all` to stop all watches. `unhighlight` clears regular highlights while watches continue. Watch by element ID or by a selector that matches one element. A watch keeps the original element identity even if the target creates a similar control.

```text
watch 17
watch 23 --fields bounds,selected
watch --aid Item42 --exact --fields selected,visible --interval 250 > changes.txt
watch
unwatch 23
unwatch all
```

With `--fields`, the default interval is 500 ms. Use `--interval` in milliseconds, with a minimum of 100. Field names are case-insensitive and accept `bounds`, `selected`, `visible`, or UIA property names such as `IsEnabled`. Running `watch` again on an element replaces its settings and starts a new baseline.

The outline follows the element between property samples. A new value or a change to the outline's bounds interrupts an active pulse.

Redirecting a watch replaces the log when the watch starts and appends changes until the watch ends. Keep the CLI input stream open for ongoing updates when driving it with redirected stdin.

## Coverage and freshness

Search covers the selected target's exposed UI Automation tree in the active view. Raw shows the broadest exposed hierarchy. Control uses the provider's control view. Results appear as discovery progresses. `Current` means there are no outstanding refreshes. Virtualized or otherwise unexposed items may be absent. If the target closes, the last snapshot remains searchable as stale until you detach or attach to another target.

Provider events normally trigger refreshes of the affected branch. Reconciliation covers changes that produce no usable events. Its default interval is 10–120 seconds per window. For faster feedback while debugging a provider, run:

```powershell
cargo run --locked -- --reconcile-min 2 --reconcile-max 10
```

Use `refresh` for the whole scope or `refresh <id>` for a branch. Use `diagnostics` to see first-result latency, initial coverage, local search and live request timings, event counts, and recent errors.

At the CLI prompt, use `pause` to suspend automatic scans and `resume` to let queued background work continue. Use `events off` to disable event-driven refresh or `events on` to re-enable it. Periodic reconciliation continues when discovery is running. `refresh` still queues an explicit scan while paused. These settings apply to new attachments in the same CLI run. Use `status` to check the current settings.

## Verify

Run `cargo test --locked` for focused unit tests. To smoke-test the native integration, attach to a running standard Windows app, find an element, inspect it, and highlight it. Change an exposed control in the target and search again to see the refreshed results. Close the target and check that `status` reports it unavailable and a new search labels the retained results stale.

On an interactive Windows desktop, run `cargo test --locked -p uiaui-core native_picker_smoke -- --ignored` to exercise the shared pickers with a temporary Windows Forms target. The test supplies click and Escape events directly to the picker callbacks and uses native UI Automation for hit testing and indexing.

For a picker smoke test, leave an exposed part of the target visible behind the inspector or terminal. In both clients, start window picking, hover to check the preview, then press Escape and verify the previous session is intact. Start another pick and click to attach. While a branch is still indexing, pick a control in that branch and verify the click is captured without activating the control. Desktop should reveal the picked row. The CLI should clear the preview, print the ID and path, and return to the prompt. Repeat the CLI element pick with Escape during indexing to verify it cancels and keeps the session.
