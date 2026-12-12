# Zdroid backlog

Remaining Android feature gaps, device reports and unfixed review findings. Every item was rechecked against the code on 2026-11-12, and the ones marked "seen" were reproduced that day on the tablet with 0.17.0.

## Complete native Zed AI integration

The app initializes upstream `agent_ui` and `acp_tools`, including the agent panel and context-server UI; `agent`, `acp_thread`, and `context_server` are transitive dependencies.

Since 0.9.17 the app also runs Zed's model providers (`copilot_chat::init`, `language_model::init`, `language_models::init`, `web_search::init`, in the order of Zed's `main()`), so the native agent and the inline assistant work with your own API keys, including OpenAI-compatible endpoints (a LiteLLM gateway, for example). An Android-gated edit to `language_models::register_language_model_providers` leaves out the local model servers (Ollama, LM Studio, llama.cpp); a remote one can be added as an OpenAI-compatible provider. The gate has to be at registration: user-defined compatible providers can share those IDs, so unregistering afterwards would remove them too. Zed accounts stay out: the app skips `client::init` (sign-in actions), `RefreshLlmTokenListener`, `web_search_providers::init` and `copilot_ui::init`, and three Android-gated edits to Zed's crates hide the rest: `language_models::register_language_model_providers` skips the Zed-hosted provider (constructing it needs `RefreshLlmTokenListener`, which panics when it isn't registered), `ai_onboarding::AgentPanelOnboarding` shows only the API-key setup, and `AgentPanel::should_render_new_user_onboarding` ignores empty history. Zed doesn't call `language_models::init_extension_proxy` at v1.32.0, so extension-provided model providers stay off here too; enable them when Zed does.

Still unverified on a device: streamed responses and tool calls through an OpenAI-compatible endpoint, inline edits, API keys surviving a restart (Android Keystore), Copilot Chat's GitHub sign-in, and local MCP servers in the Ubuntu runtime (including the sandbox fallback), as opposed to servers on an SSH host. Copilot edit prediction is not initialized. Android's API-key card in a native agent thread has no dismiss button (Zed's card has one through `ZedAiOnboarding`), so it stays until a provider is configured.

**External agents under the Ubuntu runtime.** Codex comes from the ACP registry as an npm package, which Zed installs with its managed Node into `external_agents/registry/npx/` under its data directory (`LocalRegistryNpxAgent` in `agent_server_store.rs`). The managed Node is a Linux build that runs in the runtime, so npm picks the glibc `linux-arm64` build of its CLI, which reads the runtime's `/etc/resolv.conf` and CA certificates. By 2026-11-19 the registry gave Claude Agent as a `linux-aarch64` archive instead (adapter 0.108.1, with its own `claude`), which Zed unpacks into `external_agents/registry/claude-acp/` and which runs through the loader in the runtime with root's home (0.19.0 on the tablet). A local Claude thread needs a Claude login in the runtime's `/root/.claude`. The tablet had none, so its threads ended with "Authentication required" (as they had since at least 2026-11-12, with the npm adapter), and logging in with the panel's Authenticate button is unverified. Codex's command sandbox doesn't start locally, as the release caveats say.

## Scrolling a full-window editor runs at 65–85 fps on the 120 Hz panel

Seen on 2026-11-12: a 3-second finger drag (`adb shell input swipe`) over `uv.lock`, with the editor filling the window, presented 70–85 frames a second, and 39–68% of the gaps between frames were longer than one refresh. With the terminal panel taking the bottom half, the same drag ran at 115 a second with one late frame in 125, so the cost grows with the text on screen. On 2026-11-30, with 0.21.1 (Zed v1.30.2, which reworked gpui's wgpu renderer), the same drag over the zoomed editor presented 65 frames a second in each of three runs, with 84% of the gaps longer than one refresh. The tablet was on battery with Battery Saver off, thermal status 0 and the panel at 120 Hz; no build from before 1.30 could run beside it for an A/B, since installing an older `versionCode` needs an uninstall. On 2026-12-12, with 0.22.0 (Zed v1.32.0, which keeps layout nodes and measured layouts between frames), the same drag under the same conditions presented 74–75 frames a second in each of three runs, with 60–62% of the gaps longer than one refresh.

A profile on 0.9.21 (2026-10-29) found `android_main` spending about 12.5 ms of CPU per frame on the prime core at its maximum clock, so the CPU scheduler can't help; a performance hint session changed nothing (`crates/gpui_android/docs/workarounds/choreographer-vsync.md`). Each frame's main-thread time split into painting glyphs (24%: `TextSystem::raster_bounds` 12.6% and `WgpuAtlas::get_or_insert_with` 8.6% of the thread's own time, two locked hash lookups per glyph per frame), the editor's layout (about 20%), sorting sprites and uploading them to the GPU (about 10%), and stack switching (7%), the only part desktop doesn't pay. 0.9.23 removed the stack switching (`crates/gpui_android/docs/workarounds/stacker-android-stack-limit.md`). The per-glyph lookups, unchanged at Zed v1.32.0, are the largest remaining cost, and reducing them means changing gpui's glyph caching.

## 0.19.1 device checks

0.19.1 merges Zed v1.29.3 and renames the remote server Zdroid installs on an SSH host. On the tablet on 2026-11-21, Zdroid downloaded `zed-remote-server-zdroid-1.29.3`, removed an unused older `zdroid-1.29.1` and kept a running `zdroid-1.29.0` and a newer `zdroid-1.30.0`; desktop Zed's 1.29.3 server, started while Zdroid was disconnected, removed a `stable-1.29.1` placeholder and kept Zdroid's binary, and Zdroid then reconnected without downloading; the text finder's list emptied when the query stopped matching. On 2026-11-22 with 0.20.0, a new Claude Agent thread and a new Codex thread in an SSH project on that host each answered, the server's agents running on the host, and Zdroid reconnected to its `zdroid-1.29.3` binary without downloading it again.

## 0.20.0 device checks

0.20.0 merges Dylan's 0.4.4: his release of this fork's 0.18.1 with his own fixes. On the tablet on 2026-11-22:

- **Settings → Android → Reset Runtime** asked in the Settings window, and **Cancel** left Settings open with nothing changed. The same question from **zdroid runtime: reset runtime** in the command palette asked in the main window and fit it, text wrapped and both buttons full width; Cancel there changed nothing too. The palette has no match for **reset runtime confirmed**.
- **Open with** opened the file in a new tab, both for a `file://` link and for a `content://media/…` link (sent with `am start` to `OpenFileActivity`; 0.19.1 ignored the same handoff).
- A finger drag that started 20 px (logical) beside the divider between two panes moved it, keeping the finger's offset; 0.19.1's 16 px area wouldn't have reached. One that started 40 px beside it left the divider in place.
- The environment a new terminal's shell gets from Zdroid has no `PWD`, `OLDPWD`, `SHLVL` or `LD_*`, its `SHLVL` is 1, and a login shell in the home folder shows `~`.
- A tap with the S Pen's side button held opened the context menu, as a right-click does (checked by the tablet's owner).

## 0.21.2 device checks

0.21.2 merges Dylan's re-release of 0.4.5, his release of this fork's 0.21.1. Still to check:

- In split screen and in a DeX or freeform window, the agent threads sidebar's header and the agent archive's header keep the same edge padding as in full screen.

## 0.22.0 device checks

0.22.0 merges Zed v1.32.0. On the tablet on 2026-12-12:

- An SSH project had downloaded `zed-remote-server-zdroid-1.32.0` to the host, and no older `zdroid-*` server was left beside it.
- Text, icons and a JPEG drew as before in the editor, the terminal and the Settings window, and a flag emoji drew in color. Other emoji drew nothing; 0.22.1 fixes that (`crates/gpui_android/docs/workarounds/colrv1-emoji.md`).
- A drag over `uv.lock` in the zoomed editor presented 74–75 frames a second, up from 65 with 0.21.1 (see "Scrolling a full-window editor" above).
- In **Clone Repository**'s folder picker, `./` listed the project folder the picker opened in, and `../` the folder above it.

Still to check:

- A new Claude Agent and a new Codex thread answer in an SSH project.
- A local agent from the registry (Claude Agent, Codex) still installs, starts and updates: since 1.32 Zed locks an agent's version folder while the agent runs (`Fs::lock_file`, an `flock`) and removes only versions no running agent holds.
- `./` in the project panel's **Download** picker, which opens with the file's name in its query, lists the folder the picker opened in.

## 0.22.1 device checks

0.22.1 loads Android's system fonts as Android lists them and leaves out the COLRv1-only Noto Color Emoji. On the tablet on 2026-12-12:

- Emoji drew in color, in Samsung's style, in the editor and the terminal, including flags, keycaps and skin tones. The editor drew joined sequences such as 👨‍👩‍👧 and 👩‍💻 as one glyph. The terminal drew them, and a thumb with a skin tone, as their parts side by side, because Zed's terminal gives each emoji its own cells (`crates/terminal_view/src/terminal_element.rs`).
- Latin with Turkish letters, CJK, Arabic, Hebrew, Devanagari, Thai, Greek, Cyrillic, math, `❯`, `✻` and box drawing still drew. ⚡ drew as a plain symbol: cosmic-text's fallback list names "Noto Sans Symbols" before the emoji fonts, and Android's `NotoSansSymbols-Regular-Subsetted2.ttf`, in that family, has ⚡.
- logcat returned no lines from the app's buffer that day, so the app's "fonts: loaded …" line couldn't be read. A probe running the same code on the tablet printed "loaded 236 of Android's 237 font files …, leaving out ["/system/fonts/NotoColorEmoji.ttf"]". It took 7.5–8 ms per run once the files were cached, against 2.2–2.6 ms for the old `/system/fonts` scan, so startup is about 5 ms longer.
- Three cold starts took 329–426 ms to the first frame (`am start -W`, `TotalTime`), and the app came back with its project open.

Still to check: emoji in the agent panel.

## Open from the 0.21.1 checks, 2026-11-30

- **In split screen, the status bar covers the top of Zdroid's window (seen).** Android doesn't let an app in multi-window mode hide the status bar, and a split-screen window starts under it: the main window reported a top safe area of 45 px and drew its menu row beneath the status bar. The inset reaches gpui as `Window::insets().safe_area`, but `AndroidWindowState::layout_bounds` (`crates/gpui_android/src/window.rs`) moves the layout only for the keyboard, and Zed's workspace doesn't read the insets. A freeform window, which sits below the status bar, reported no top inset.

## Open findings from the 2026-10-26 and 2026-10-27 reviews

The Android audit, the review of that week's PR stack and the two upstream-divergence audits found these.

- **Restoring the last session picks the main window by timestamp.** gpui_android doesn't implement `Platform::window_stack`, so the restore in `lib.rs` takes the window whose workspace was saved last. That column has one-second precision, so two windows saved in the same second come back in no fixed order, and the main Activity can restore the other window's workspaces. The app restores only that one window, with all of its workspaces, so in DeX a second window doesn't come back after a force-stop, and Zed 1.28's fix for two windows on the same SSH host, ported in 0.17.0, only matters once more than one window is restored. Fix: implement `window_stack()` with the main window first, or persist the main window's id. Tablet check: in DeX, open a second workspace window, edit in both, force-stop and relaunch; the main window must come back with its own workspace.

## Open after the 2026-11 merge review

- **Terminal touch scrolling moves by whole rows.** A finger drag on the terminal scrolls the grid a row per row of travel, because `Terminal::determine_scroll_lines` (`crates/terminal/src/terminal.rs`) turns pixels into whole lines. That reads as stepping next to the editor's pixel scrolling. A sub-row variant would keep a fractional offset in the terminal element and round it at paint. Deferred: correct as it is, and the editor's touch scrolling is where the time went.

## Open after the 2026-12 merge review

- **Window controls are a third platform kind on Android, and gpui has no question for it.** Upstream's `platform_title_bar` decides between OS-drawn controls (macOS: leave room for the traffic lights) and app-drawn controls (Linux and Windows) with `cfg!(target_os = "macos")`, while the port makes `PlatformStyle::platform()` answer Mac on Android for menus and shortcut glyphs. Android has neither kind: a DeX window's title bar lies outside the surface and split screen has none. Since `is_fullscreen()` became "not in multi-window mode" (0.4.6), every site that splits the world by `cfg!` needs an Android gate; `PlatformTitleBar::render` and `SidebarWindowControls::new` carry one today. The adapter-shaped fix is a `Window` query the platform answers (OS-drawn, app-drawn, none) that those sites consult, with gpui_android answering none. Worth proposing upstream, since mobile is a target they build APIs for and the class recurs with every new site.

## Show the app version inside the app (2026-12-02)

- **Nothing in Zdroid says which version is running.** The menu bar leaves out Zed's About window on purpose (`menu_bar.rs`), the Android settings page shows the rootfs image but not the app, and the "Updated to Zdroid X" toast appears once. Dylan had to open Android's app info to confirm the 0.4.4 to 0.4.5 update, and the issue template asks reporters for the APK version. Cheap fix: a line on Settings > Android (app version from `updater::current_version`, the Zed release from `zed_release_version`, the rootfs image from the installer's sentinel, the loader path) and an "About Zdroid" palette action showing the same; Zed 1.30's `open_about_window` centers on a display and is not copied by the app, so a workspace modal or a notification is the fitting form.

## Local backup and restore (idea, 2026-12-02)

- **Export and import the whole runtime from Settings.** Born from the 0.4.5 gate, where the dev tablet was wiped for a clean-install check and the environment came back only by hand (`tar` from the terminal into `/sdcard/Download`). A snapshot is independent of the app version: the rootfs carries its own packages, the farm and the loader link are rebuilt at every boot, and Zed migrates its own config and database forward. **Export** writes one `tar.zst` of `files/rootfs` (home, SSH keys, tool logins, toolchains, everything apt and cargo installed) plus Zed's `files/{config,db,home,threads,prompts,external_agents,etc}` to a folder the user picks (the app already holds All files access, so a path under `/sdcard` works without the document picker), with an option to leave out build output (`target/`, `.cargo/registry`, `.rustup/toolchains` are the bulk: 5 GB of 11 on the dev tablet). **Import** on a fresh install goes through the installer's existing machinery: stop the children, extract into `rootfs.staging` with the same walker the bundled image uses (relative symlinks, modes, hard links as copies, device nodes skipped), swap, re-seed resolv and the time zone, refresh the farm, restart. Pieces in the tree: `zdroid_runtime::install` (the walker and the staging swap), `tar` and `flate2` as dependencies, `zstd` in the workspace (gzip is too slow for 11 GB on a tablet; zstd at a low level keeps up with the flash). Open questions: absolute symlinks inside home that name the files dir (`~/projects` does) and whether to rewrite them on import, and whether to back up `.rustup` by default since a wiped device re-downloads it in minutes. Deferred until asked; until then the manual recipe from the gate is the way (BACKLOG entry above, `review-pr31/REPORT.md` section 7 of the 0.4.5 round).

## Findings from the 0.4.5 gate, 2026-12-02

- **A relative path that crosses into a binding resolves inside the rootfs.** From the guest root, `tar czf x.tgz data/user/0/com.zdroid/files/config` found no such file while `ls /data/user/0/com.zdroid/files/config` listed it. Relative paths are handed to the kernel as they are, against the host cwd (the translated guest cwd), so `data/user/...` lands in the dummy mount chain the installer seeds inside the rootfs instead of in the files-dir binding. Absolute paths and `tar -C <absolute dir>` work. A fix would translate a relative path whose leading components reach a binding's guest path whenever the cwd lies above that binding, at the cost of a component compare per relative path syscall.
- **`/etc/timezone` is gone after the essentials job.** The installer seeds it beside `/etc/localtime`, and Ubuntu 26.04's tzdata postinst removes the legacy file when the package installs, so a fresh install ends without it. `/etc/localtime` is what tzdata and `date` use, so the seed is moot once the essentials are in; the release gate checks `readlink /etc/localtime`. Drop the seed or leave it.

## Open from the final pass, 2026-10-31

Seen on the tablet while testing 0.11.0, none of them caused by that release:

- **Alt reads "option" in shortcut hints (seen).** `PlatformStyle::platform()` in `crates/ui` treats every OS it doesn't know as Mac, and `keybinding.rs` names Alt from it, so the command palette shows `ctrl-option-j`. gpui's own `display_modifiers` already says "alt" on Android. Changing `PlatformStyle` needs a look at its other uses.

Not checked on the tablet:

- **Choose from Local Folders in the agent archive.** It only appears for an archived thread with no folder. None existed, and an empty window's agent panel has no message box to start one, so the keep-alive in `open_local_folder` has only been compiled.
- **Dragging a scrollbar thumb with a finger, and pressing its track.** 0.14.0's merge conflicted in the code that claims these touch drags. Resizing a dock by dragging its edge with a finger works (seen). On 2026-11-12 the editor's minimap covered its scrollbar, and the touch drag there scrolled the text.

Considered and left as they are:

- **The status bar's buttons are hard to press.** In fullscreen with gesture navigation on One UI, Android's mandatory gesture area is the bottom 38 px and the status bar lies inside it, so presses there go to One UI's `TaskbarWindow` rather than Zdroid. A finger's press only works on the one pixel row above that area, and a mouse's or trackpad's on about the buttons' top 10 px (2026-11-01). Keeping the window out of `mandatorySystemGestures` avoids it at the cost of strips at the screen's top and bottom. A test build of 0.13.0 did that, and the owner preferred a window that fills the screen (2026-11-01).
- **A trackpad pinch does nothing.** gpui has `PinchEvent`, which the image viewer zooms with, and `translate_motion` could make one from `CLASSIFICATION_PINCH`'s two fake fingers. Nothing else in Zed uses it, and pinches never worked here.
- **A mouse's Back button does nothing.** On One UI it reached the window as a key event with no pointer event, and Zed's navigate-back needs the pointer's `BUTTON_BACK` (virtual mouse, 2026-11-01). It didn't work with pointer capture either.
- **A very fast two-finger flick can do nothing.** On a virtual trackpad, half the pad's height in 100 ms didn't scroll 2 times in 10, with the cursor hidden or visible. At 150 ms and slower it never missed, in 30 tries (2026-11-01). The cause wasn't looked into, and nothing like it has been reported on the real pad.
- **A second mouse button pressed while one is held does nothing.** Only `ACTION_DOWN` and `ACTION_UP` press and release a button in `events/mouse.rs`, which is all a chord would need `ACTION_BUTTON_PRESS` and `MotionEvent.getActionButton` for. Nothing in Zed uses chords.
- **A long press doesn't vibrate.** Android's views call `performHapticFeedback(LONG_PRESS)` when a long press does something, so a drag starting from one would too. gpui has no call for it, and the reference tablet reports no vibrator capabilities and has touch feedback off, so it couldn't be felt or checked there.
- **Paste in the terminal with an image on the clipboard sends Ctrl+V (since 0.12.0, from Zed's code).** Zed does this so that terminal agents can read the system clipboard themselves, which they can't on Android. In a shell, it makes the next key literal. Changing it would need an Android-only edit to `terminal_view.rs`.
- **Zed's path picker answers every path prompt.** It takes one path, doesn't filter by file or folder and doesn't show the caller's title, so the agent's Add Images attaches one image per pick and Clone Repository's picker doesn't say what it's for. A Download from a project on a Windows host also gets that host's path rules in a picker for this device's paths (read in the code, not seen). Fixing these means changing Zed's `OpenPathDelegate`. See `crates/gpui_android/docs/workarounds/path-prompts-use-zed-picker.md`.
- **Android's "pasted from" toast.** `readClipboardText` calls `getPrimaryClip`, which on Android 12 and later can show the system's clipboard-access toast when the clip came from another app, and Zed reads the clipboard to enable Paste in menus. Reading `getPrimaryClipDescription` instead for those checks would need gpui to tell the two reads apart. Tablet check: copy text in another app, come back to Zdroid and open a menu; a toast there is this.
- **R8 stays off** (`isMinifyEnabled`). `classes.dex` is 5.8 MB of a 108 MB APK, mostly AndroidX and Kotlin's standard library, so shrinking would save about 4 MB. Rust and GameActivity's native code reach classes by name over JNI, and a missed keep rule fails only at runtime, on whichever path it hits.
- **`ureq` in the updater.** `updater.rs` downloads with its own HTTP client instead of the app's. Moving it to `cx.http_client()` would drop a dependency, but a mistake there can't be fixed by an update, so it stays unless `ureq` becomes a problem.
- **Vulkan pre-rotation.** wgpu always asks for an identity `preTransform`, so in landscape the compositor rotates each frame from the panel's portrait frame. Android recommends rendering rotated instead, which needs changes in wgpu and gpui's renderer. Measure composition with `dumpsys SurfaceFlinger` on the tablet first.

## Findings from 0.10.0 on the tablet, 2026-10-29

Logcat of 0.10.0 (versionCode 65) on the tablet, from a fresh install through an SSH remote project, and the owner's use of it.

- **Google Antigravity doesn't start locally (can't be fixed here).** The registry's only Linux build, `agy_acp_server.par` for `linux-aarch64`, links Google's tcmalloc, which aborts with `CHECK in AllocSlow: FATAL ERROR: Out of memory trying to allocate internal tcmalloc data ... is something preventing mmap from succeeding (sandbox, VSS limitations)?`. The tablet's kernel is built with `CONFIG_ARM64_VA_BITS=39` (`/proc/config.gz`, 5.15.189-android13), and tcmalloc places its memory at addresses that need a 48-bit address space, so the kernel ignores its placement hints. The engine doesn't trap `mmap` (`bpf.rs` test `untrapped_syscalls_pass_anywhere`). It works on SSH remotes; locally it needs a Google build for 39-bit kernels.
- **Letters with two stacked accents lose one (0.19.0, 2026-11-19).** In the editor, `ố` and `ế` draw as `ô` and `ê`, whether the file holds the precomposed letter (U+1ED1) or o + U+0302 + U+0301, and `ệ` typed as e + U+0323 + U+0302 draws with a misshapen accent. Lilex builds `ố` as a composite of `o` and a `circumflexacute` component shifted 300 units, and its outline has the acute at the upper right. A precomposed letter is one glyph, so Zed 1.29's change to place marks by HarfBuzz's offsets (`cosmic_text_system.rs`) didn't cause it; single marks on letters with no precomposed form, such as v + U+0304, now draw over their letter, and Thai draws correctly. Not compared with desktop Linux, which uses the same text system (cosmic-text, with swash rasterizing at `hint(true)`).
- **A project's own tool versions don't reach its language servers.** The app loads root's login shell environment once at launch, in the home folder (`runtime_setup::load_login_environment`), and the project environment is that one (`project/src/environment.rs`'s Android gate). Desktop Zed loads another login shell in each project's folder, so a version a project pins in `mise.toml` or `.nvmrc` reaches its language servers there; here it applies only in the terminal. The gate could run the same `util::shell_env::capture` in the project's folder, but its PATH would have to reach that project's spawns as their own `ZD_GUEST_ENV`: `util::command::Command::envs` sets PATH through `zdroid_hooks::guest_env_for_path`, which starts from the process's `ZD_GUEST_ENV`, and the farm would have to mirror each project's folders.

## Engine review of 2026-10-29 (`zd_engine_core`, `zd_loader`)

A read of Dylan's engine as merged in 0.10.0. Fixes in Dylan's crates go to him as well (FORK.md, "Syncing Dylan's repo").

- **Blocking calls the handler makes for the guest can't be interrupted (seen).** Since `c28dd018d5` the SIGSYS handler blocks every other signal while it runs (`zd_loader/src/handler.rs:119`). `connect`, `accept4`, `sendto` (glibc's `send`), `sendmsg`/`recvmsg`, `openat` on a FIFO and the `linkat` copy fallback therefore ignore signals while they block: `timeout 2 cat` on a FIFO with no writer ignored the SIGTERM and needed `timeout`'s SIGKILL, Ctrl+C on `python3 -m http.server` waits for a request, and `alarm()` timeouts don't fire. The mask exists so a Go signal handler never sees the loader's registers; fixing this needs a design from Dylan.
- **`..` across a binding edge resolves on the host (seen).** `translate.rs` picks the binding on the clamped, not normalized, path (`translate.rs:90` and `:99`), so `ls /tmp/../etc` lists the runtime's marker folder instead of the guest's `/etc`, and `/usr/../tmp` reaches the rootfs's own `/tmp`. Relative paths go to the kernel unclamped (`translate.rs:70-72`): from `/`, `ls ..` lists the app's files folder (`rootfs`, `zd-runtime`, `external_agents` and the rest). `rewrite_symlink_target` already does the needed `tree_of`/`escapes` check for symlinks.
- **Exec limits below Linux's (seen).** The rebuilt argument vector must fit 256 KiB (`VECTOR_GAP`, `main.rs:40`) against the kernel's ~2 MiB, and `execve` never returns E2BIG: 60,000 short arguments (about 350 KB) fail with `zdload: argument vector too large` and exit 126, so `rm *` over ~30k files does too. A guest `PATH` of 4096 bytes or more makes every exec fail with `zdload: an engine variable exceeds 4096 bytes` (`config.rs:52`); the PATH is only needed for symlink-farm lookups.
- **Smaller ones (reviewers, rechecked in the code).** Exec failures after the preflight end the process with exit 127 for a missing file and 126 otherwise, where `execve` would return ENOENT or ENOEXEC (`main.rs:376-420`); guest pointers other than null fault in the handler instead of returning EFAULT (`cstr_bounded`); `setuid(-1)`/`setfsuid(-1)` under fake root store `u32::MAX` (`identity.rs`); `sigaction(SIGSYS, &sa, &sa)` writes the old action before it reads the new one, so the guest's new SIGSYS action is dropped (`handler.rs:1520-1538`); `PT_GNU_STACK` is ignored (`load.rs`); ET_EXEC segments are mapped `MAP_FIXED` without a check against the loader window (`load.rs`, `map_segment`); `#!/bin/bash\r` scripts run where Linux refuses them (seen; `shebang.rs`); the scratch pool can overflow a small alternate signal stack with 64 threads blocked in trapped calls (`scratch.rs:69`).
- **Soundness (reviewers).** `config::get_mut()` and `identity_mut()` hand out `&mut` to globals that other threads read (`config.rs:435`, `handler.rs:794`), which is undefined behavior in Rust; `identity_mut` is used while the guest runs, against `get_mut`'s own safety comment. The practical effect is torn reads such as `getgroups` racing `setgroups`.
- **Build and CI.** CI tests `zd_engine_core` only with its `std` feature and never lints or tests `zd_loader`; the build container has no clippy. Clippy on the host found one deny-level error (`not_unsafe_ptr_arg_deref` on `zd_main`) and four warnings, and rustc warns that `outline-atomics` is an unstable target feature. The loader ships 477 KiB of DWARF in its 620 KiB (`debug = "limited"`, `strip = false`); split it into the symbols artifact. The image base is written in `.cargo/config.toml`, `zd_engine_core.rs` and `verify.sh`, and `verify.sh` checks only against its own copy.

## Input review of 2026-10-26: open findings

An audit of `crates/gpui_android`'s input code found 22 problems; these are still open. The first found, captured trackpad and mouse events dropping the modifier keys, sat unrecorded until it showed up as "Ctrl+click on a link does nothing"; that is why the rest are listed here.

**Mouse and trackpad**

4. **Gpui is never told when the pointer leaves a window.** Android sends `HOVER_EXIT` before every press too, so it doesn't mean that. The hover-status callback is stored but never called, and `is_hovered` returns false, so hover highlights can stay after the pointer leaves.

**Touch**

- **A long press outside the editor and the terminal ends as a tap when the finger lifts.** Only those two claim gpui's `LongPressEvent`.

**Keyboard and IME**

11. **The IME doesn't know where the caret is.** `update_ime_position` is empty and `ZdroidInputConnection` doesn't implement `requestCursorUpdates`, so floating keyboards and handwriting input can't position themselves.
12. **InputConnection contract gaps:** `setComposingRegion` and `performContextMenuAction` aren't implemented, and `newCursorPosition` is ignored. `setSelection` records the IME's selection for its next edit, without moving the editor's.
13. **The keyboard hides by polling** `input_handler.is_some()`, with a `text_for_range(0..1)` probe and a selection poll, instead of when focus leaves the text field. (Text fields show it through `request_virtual_keyboard`; see `crates/gpui_android/docs/ahead-of-upstream.md`.)

## Upstream follow-ups

Left from the 2026-08-07 merge, which brought upstream's mobile APIs, and upstream bugs seen on the tablet. Recheck these at each Zed sync.

- **Back handler and text input configuration.** gpui_android doesn't implement `set_back_handler` or `set_text_input_configuration`. Nothing in Zed v1.32.0 calls the first, and gpui forwards the second but no Zed crate supplies a configuration. `crates/gpui_android/docs/ahead-of-upstream.md` says what to grep for at each sync.
- **Embedded run loop and dispatcher.** `Application::run_embedded` still invokes `Platform::run`, and `ThreadedDispatcher` is gated to tests and benchmarks at v1.32.0, so neither replaces the Android event loop or dispatcher. Recheck if upstream adds a production mobile dispatcher.
- **`spawn_when_idle`.** `AndroidDispatcher` doesn't implement `dispatch_on_main_thread_when_idle` or `idle_time_remaining`, so `ForegroundExecutor::spawn_when_idle` falls back to a low-priority main-thread task and ignores its timeout. Nothing in Zed v1.32.0 calls it.
- **Audit git CLI spawn sites.** git2 is gone; `crates/git/src/repository.rs` and `project/src/git_store.rs` spawn `git` per operation through the farm and the engine loader (verified working on-device for status/trust). Sweep for spawn sites that assume desktop git semantics (pager, hooks, credential helpers) under the runtime's git.
- **The `sandbox` crate on Android.** The app pulls it in through `agent`, `acp_thread` and `agent_ui`, and on Android its `wrap()` returns `SandboxError::UnsupportedPlatform`. Check which agent tool calls reach it and what the user sees then. Zed 1.30's Linux sandbox (`sandbox_linux`) can't fill in: it starts each command in new user, mount and network namespaces, and creating a user namespace fails on the tablet (`unshare -U` returns EINVAL, which is also why Codex's bubblewrap doesn't start).
- **Idle remote connections stop sending heartbeats.** In `crates/remote/src/remote_client.rs::heartbeat`, a successful ping takes the `continue` branch, which skips re-arming `keepalive_timer`, so the next ping waits until the server sends something. On the tablet (0.17.1, 2026-11-12) an idle SSH project sent nothing for minutes, and a stalled session went unnoticed until a file was opened; after that, five missed pings started the reconnect as intended. The code matches v1.32.0. Check: leave a remote project idle, `kill -STOP` its `sshd-session` on the host, and look for "No heartbeat from server" in logcat within 10 s.
- **Closing a remote project leaves its connection open.** After Close Project on an SSH project, and after Remove Server on a server connected from the Open Remote dialog, the ssh master and the server's proxy kept running (0.17.1, 2026-11-12), so something still holds the project. `multi_workspace.rs` changed in 1.30 only for the title bar and focus; not traced further. The master is Zdroid's child and ends with the app. Check: close the remote project, then `adb shell "ps -A | grep 'ssh -N'"` should list nothing.
- **System notifications.** Zed 1.32 posts an agent or terminal thread's "finished" and "needs you" notifications through gpui's `show_system_notification` (`crates/agent_ui/src/system_notifications.rs`), following `agent.notify_when_agent_waiting`. gpui_android keeps the trait's no-op, so none appear; before 1.32 they were pop-up windows, which gpui_android refuses (`AndroidPlatform::open_window`). Android's `NotificationManager` would fit, with a channel of their own next to the runtime service's and the updater's, a `PendingIntent` that brings the window back for `on_system_notification_response`, and the `POST_NOTIFICATIONS` permission the app already asks for.
- **Replacing settings.json by rename stops Zed reloading it.** On the tablet with 0.21.1 (2026-11-30), after `sed -i` replaced `<files>/config/settings.json` with a new file, later edits written in place weren't applied until Zdroid restarted. `watch_config_file` (`crates/settings/src/settings_file.rs`) watches the file itself through `fs_watcher::watch`, which Android runs as Linux does apart from the poll-watcher check, so desktop Linux likely behaves the same; not checked there.

## Open items carried over from the pre-0.4.4 backlog

The 0.4.4 merge took the contributor's rewrite of this file; these entries of ours were still open and are kept here.

- **Mouse scroll direction reversed** (device report, 2026-05-13): Samsung One UI with a Bluetooth mouse scrolls inverted in Zdroid while every other app scrolls normally. The uncaptured wheel path passes vertical deltas through since 0.4.3; verify on One UI with a Bluetooth mouse before treating the report as resolved.
- **The thermal frame cap.** `cmd thermalservice override-status 3` took effect, but `dumpsys SurfaceFlinger --latency` returned no frames for Zdroid's layer in that session, so the cap was never measured.
- **The in-app update's install.** The updater compares `versionName`; its first real run is the update from 0.4.3 to 0.4.4. Installing the release by hand keeps the data if it fails.
- **Swiping the app away during first-launch extraction.** Needs a clean install, which deletes the home folder; try it on the next wiped-device run.
- **Speed against 0.9.23**, which ran its tools natively: rust-analyzer's first diagnostics and go to definition in a Rust project under `~/projects`, `cargo build`, and `git status` in a large repository, timed on the same project with both versions.
- **Vim logs `Didn't find an action named "collab_panel::ToggleFocus"`.** Harmless: Android doesn't register that action.
