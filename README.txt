VIctory-NVIDIA-RT test build
============================

Source: https://github.com/Kemerd/VIctory-NVIDIA-RT (commit 1255519, launcher PLAY.cmd).
A fork of VIctory-NVIDIA (https://github.com/trustno1-coder/VIctory-NVIDIA), built and
released separately. If something breaks, the upstream release still works.

HOW TO USE
1. Put victory.exe, victory-win10.exe and PLAY.cmd into the folder of your own dump of the
   Xbox Series build v1.0.2.1, next to game_scarlett_master.exe.
2. Double-click PLAY.cmd. Enter starts with the recommended settings (or your
   last ones); C walks you through 10 choices: resolution (16:9, 4K, 21:9,
   32:9, any size), fullscreen or window, Series X (default), DLSS mode, frame generation 2x-6x, Reflex, HDR10,
   frame cap, interface on ultrawide, and speed (fast, plain, or experimental
   ray tracing). It remembers them. "PLAY.cmd last" starts with no questions.
   Windows may say the publisher is unknown: "More info", then "Run anyway".
3. In the game: F1 settings menu (frame generation 2x-6x, DLSS, frame cap, and
   the keyboard's keys: Enter on a key line, then press the new key), F3 stats.
4. If it crashes: send the crash-*.log and crash-*.dmp files it leaves in this
   folder. The launcher shows their names.

The first start asks once to download NVIDIA's DLSS files from NVIDIA's own
GitHub. The first run after a new build stutters while shaders are translated;
later runs load fast.

WHAT IS DIFFERENT FROM THE OFFICIAL RELEASE
- Pipelines the game builds from loose pieces now draw (graphics). If one cannot
  be translated it is refused, so the game falls back: never worse than before.
- The submitting thread works in parallel: refresh sets, title writes clearing
  only what they touch, 4 KiB page parts, sending on its own thread.
- Pipelines with static samplers are kept in the pipeline library, so loading
  no longer rebuilds about 1,100 of them every run.
- 32:9 (5120x1440) plays, with HDR10 too. The menus are still squeezed into
  the middle 16:9 band; a fix is in progress.
- NVIDIA Reflex: on with boost by default (launcher step 6); always on with
  frame generation.
- Ray tracing from the game's own builder stays off. It works, but at 5-8 fps;
  a renderer on the RTX cores is next.

NUMBERS (RTX 5090, 2560x1440, DLSS Quality, open world, no frame generation)
  median   11.8 fps -> 21.9 fps
  best     18.3 fps -> 31.9 fps

NEEDS
Windows 10: the launcher offers once to download Microsoft's newer D3D12
runtime (Agility SDK, about 35 MB, from Microsoft's NuGet) into a D3D12 folder
here, and then starts victory-win10.exe. Windows 11 needs none of that.

Windows 10/11 x64, 32 GB RAM or more, an SSD, an NVIDIA RTX card with a recent
driver. Your own dump of the game.

This package contains no game files and no NVIDIA files.
