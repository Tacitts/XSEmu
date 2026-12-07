# XSEmu Launcher on Linux

The launcher builds and runs on Linux (Qt 6, X11 or XWayland). Every catalog runner is a Windows
program, so on Linux the launcher starts it through Proton or Wine, in a Wine prefix that belongs to
that runner. This page says what runs, how a run starts, and what is still untested.

**Status.** Nothing here has been run on a Linux PC with a real GPU by the launcher's makers. The
launch path is tested on Linux CI against stand-ins for umu-run, Proton, Wine and winetricks
(`launcher/tests/tst_winelauncher.cpp`); whether a given runner plays a game is what its own
maintainers report.

## Which runners

The catalog's `linux` block (`runners/catalog.json`, schema in `runners/catalog.schema.json`) gives
each runner a support level:

| Level | What the launcher does |
|---|---|
| `supported` | Installs it, recommends it for the GPU vendors its `recommendFor` names. |
| `experimental` | Installs it; its card and the install dialog open with the block's `note` as a warning. Never recommended. |
| `none` (or no block) | Not installable on Linux; the card says why (`note`). |

Today larp (Community) is `supported`, with the Linux package its maintainers publish
(`v1.2.3-linux.1`, `larp-v1.2.3-linux.1-linux-FULL.zip`, a test channel); larp, larp (AMD),
larp (GIMZZY), SandBar and Darner are `experimental` with their Windows packages; victory-lite is
`none` (it builds from source with Visual Studio's C++ tools). Custom runners are `none`.

On Linux the launcher applies the block to the entry (`RunnerSpec::forLinux`): the block's own pin
(`releaseTag`, `assetName`, `assetSha256`, optional `assetUrl`, `executable`, `fileSha256`)
replaces the Windows one, setup steps listed in `wine.skipSetup` are dropped (larp's NVIDIA driver
profile writes a Windows driver setting that means nothing under vkd3d-proton), and the
recommendation uses the block's `recommendFor`. The Windows launcher ignores the block. The daily
pin bump (`scripts/pin_runners.py`) moves only the Windows pin; a Linux pin moves by hand.

## How a run starts

`EmulatorController::startRunner` and `WarmupController` build the runner's program, arguments and
environment as on Windows. When the program is a Windows program (it starts with `MZ`;
`WineLauncher::isWindowsProgram`), `WineLauncher::wrap` turns that into one `/bin/sh` process:

1. **The tool** (`WineLauncher::choose`, Settings › Linux): Automatic takes `umu-run` when it is
   installed, else a Proton build run directly (`proton run`, no container), else `wine`. The
   player can pick one, a Proton folder, and their own `umu-run` or `wine` program.
2. **The Proton build** (`WineLauncher::pickProton`), from each Steam install's
   `compatibilitytools.d`, its libraries' `steamapps/common/Proton*` (`libraryfolders.vdf`) and
   `/usr/share/steam/compatibilitytools.d`: on NVIDIA, Proton - Experimental; on AMD, the newest
   GE-Proton or proton-cachyos (they can upgrade to FSR 4), else Proton - Experimental. GE-Proton
   builds older than 11-16 are never picked on their own: 11-3 crashed RADV once host ray tracing
   started (larp's release notes). With umu-run and no Proton found, umu-run fetches its own.
3. **The prefix**: `<launcher data>/prefixes/<runner id>`, one per runner, because runners need
   different recipes (larp wants Microsoft's `d3dcompiler_47`, SandBar's docs say not to install
   it). The Wine prefix itself is `pfx/` inside it. The first run, and any run after the recipe or
   the tool changed, sets it up before the runner starts: create it (`cmd /c exit 0` through the
   tool), run the block's `wine.winetricks` verbs (system `winetricks` with Proton's own `wine`, or
   `umu-run winetricks` when umu-run brings its own Proton), then put each `wine.prefixFiles` entry in
   `drive_c` from its pinned download (checked against its SHA-256; a cabinet's member through
   `cabextract`; only over a file whose SHA-256 is in `replaces`). larp's entry upgrades the 2013
   `d3dcompiler_47.dll` that some winetricks versions install to the Windows SDK's, as larp's own
   `linux/setup.sh` does. The prefix's `xsemu-prefix` file records the recipe it was set up with.
   A failed verb ends the run with an `Error:` line; a failed file download is a warning and the
   next run tries again.
4. **The environment**: `WINEPREFIX`, `GAMEID=umu-default` and `PROTONPATH` for umu-run;
   `STEAM_COMPAT_DATA_PATH` and `STEAM_COMPAT_CLIENT_INSTALL_PATH` for Proton; `WINEPREFIX=<prefix>/pfx`
   for Wine. Under umu-run, `PRESSURE_VESSEL_FILESYSTEMS_RW` names the game folder, the runner's
   install and home, the mods folder and the prefix when they are outside the home folder (the
   container shares the home). Then the block's `wine.environment`, plus `wine.nvidiaEnvironment` or
   `wine.amdEnvironment` for this GPU (larp's from its `linux/run.sh`: `VKD3D_CONFIG`,
   `PROTON_FORCE_NVAPI`, `AMD_VULKAN_ICD=RADV`, `PROTON_FSR4_UPGRADE`, the NVIDIA shader cache folder).
5. **exec** the tool with the runner's program and arguments.

Before Play, the launch check says what to install when no tool is found, or when the prefix's
first setup needs `winetricks`, `curl`, `sha256sum` or `cabextract` and they are missing. The run
log's first line names the tool, the Proton build and why, and the prefix.

## Tracking and stopping a run

A Wine run is not one process: umu-run starts pressure-vessel, which starts Proton's wine, which
starts `wineserver`, which detaches into a session of its own. On Linux `ProcessTree` puts
`XSEMU_TREE=<launcher pid>-<n>` in the run's environment, which every process it starts inherits,
and counts as the tree the first process, every process with that tag and all their descendants
(`ProcessTree::treeMembers`, read from `/proc`). So memory, the game window search
(`_NET_WM_PID`; pressure-vessel shares the host's pid namespace) and Stop see all of it. Stop asks
the game window to close (before there is one, it sends SIGTERM to every process in the tree, so a
prefix's first setup ends with its winetricks and downloads), waits the runner's grace time, then
kills every process in the tree, wineserver included. The running-emulator scan reads a Wine process's Windows-style `argv[0]`
(`Z:\...\name.exe`) by its last path part.

## Not in this version

- The game opens in a window of its own with the launcher's game bar; it is not embedded in the
  launcher's window, and there is no Steam Deck Game Mode (gamescope) support.
- Game, save and mod paths are passed as host paths; mapping them to `Z:\` form is the next step.
- The GPU is read from sysfs; a Vulkan device query (name, driver, VRAM) is the next step.
- No Linux release package yet: build from source (launcher/README.md).

## Sources

larp (Community)'s Linux scripts and notes (`linux/run.sh`, `setup.sh`, `common.sh` in its
`v1.2.3-linux.1` package; [larpcity/larp](https://github.com/larpcity/larp)), SandBar's
[docs/linux-proton.md](https://github.com/SandBar-developer/VIctory-SandBar/blob/main/docs/linux-proton.md),
and [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher)'s manual. Behaviour was
ported, not code.
