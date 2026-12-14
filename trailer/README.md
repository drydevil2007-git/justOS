# justOS trailer

The 50-second launch trailer for justOS. It is 1920x1080 at 60 fps and is made in code with
[Remotion](https://www.remotion.dev) (React + TypeScript).

This folder stands on its own. Nothing here is part of the OS build: `make` never looks at it,
and the trailer never reads from the rest of the repository at render time.

Every name, number, log line and screenshot comes from this repository:

- Screenshots are in `public/shots/` (copied from `docs/screenshots/readme/`).
- The logo, the Allo typeface and the colours come from justos.dev.
- Numbers are in `src/facts.ts`.
- Boot log lines are in `src/bootlog.ts`.

## Commands

You need Node.js 18 or newer.

```bash
cd trailer
npm install
```

Open the Remotion Studio to preview the trailer and scrub through it:

```bash
npm run preview
```

Render the final video to `out/justos-trailer.mp4`:

```bash
npx remotion render JustOSTrailer out/justos-trailer.mp4
```

Render one frame as an image. This is a quick check that takes a few seconds:

```bash
npx remotion still JustOSTrailer out/still.png --frame=1200
```

The first render downloads Chrome Headless Shell (about 100 MB). If you already have a Chromium,
add `--browser-executable=/path/to/chrome` to either command.

`npm run render` and `npm run still` are short forms of the two commands above.

## Scenes

| Time    | Scene         | File                           | What is on screen |
| ------- | ------------- | ------------------------------ | ----------------- |
| 0–7 s   | Hook          | `src/scenes/Hook.tsx`          | The chat with the dare ("Good luck with that! 💀"), a glitch cut, the real boot log, then "Seven weeks later. It boots." |
| 7–16 s  | Architecture  | `src/scenes/Architecture.tsx`  | The eight layers, from JustBoot up to the apps, each with the folder it lives in. Then "Written from scratch in Rust." |
| 16–25 s | Desktop       | `src/scenes/Desktop.tsx`       | The desktop, tilted in 3D, with three badges: Figma, own windowing and compositor, package formats. |
| 25–35 s | Compatibility | `src/scenes/Compatibility.tsx` | Linux (Firefox, GIMP, LibreOffice) on the left and Windows (Excel, the .exe setup, the AutoCAD installer) on the right. |
| 35–43 s | Philosophy    | `src/scenes/Philosophy.tsx`    | "A human idea, built with AI, not by AI.", the 73% bar, the stats, and who made it. |
| 43–50 s | Outro         | `src/scenes/Outro.tsx`         | The logo builds itself, then the repository with its star counter, justos.dev, the QEMU command and the license. |

Scene lengths are in `src/timeline.json`. Neighbouring scenes overlap by a 24-frame spring
transition. If you change a length, every later scene and its sound cues move with it.

## Use a real recording for scenes 3 and 4

By default, scenes 3 and 4 show screenshots. To show justOS running instead, record it in QEMU
and save the recording as `public/demo-boot.mp4`. The trailer finds it on its own; there is
nothing to change in the code.

Scene 3 plays the recording from its start. Scene 4 shows it on the Linux side, starting
9 seconds in, while the Windows side keeps its screenshots.

**1. Build the ISO, or download the latest one.** To build it, run this from the root of the
repository:

```bash
make
```

To download the latest release instead:

```bash
curl -LO https://github.com/justapps-it/justOS/releases/latest/download/justos.iso
```

**2. Boot it in a 1920x1080 window.** The `-display` flag is needed only on Linux, so that the
window is not scaled:

```bash
qemu-system-x86_64 -m 2G -smp 4 -cdrom justos.iso -vga virtio -display gtk,zoom-to-fit=off
```

**3. Record the QEMU window.** Use OBS (set the canvas and the output to 1920x1080 at 60 fps),
or ffmpeg on an X11 desktop:

```bash
ffmpeg -f x11grab -framerate 60 -video_size 1920x1080 -i :0.0+0,0 -c:v libx264 -crf 16 -pix_fmt yuv420p raw.mp4
```

On macOS, use the built-in screen recorder or OBS.

**4. Cut the take and save it in the trailer.** A good take is about 20 seconds: the boot, the
lock screen, the desktop, and then Firefox or another Linux program from second 9 onwards.

```bash
ffmpeg -ss 00:00:03 -t 20 -i raw.mp4 -vf "scale=1920:1080,fps=60" -an -c:v libx264 -crf 16 -pix_fmt yuv420p public/demo-boot.mp4
```

**5. Choose where scene 4 starts in the recording** with `compatVideoFrom` (in seconds). You can
set it in the Studio's props panel, or when you render:

```bash
npx remotion render JustOSTrailer out/justos-trailer.mp4 --props='{"stars":49,"compatVideoFrom":12,"showCues":false}'
```

To go back to the screenshots, delete `public/demo-boot.mp4`. The recording is listed in
`.gitignore`, so it never ends up in the repository by accident.

## Sound

The trailer is silent until you give it sound. There are two ways, and you can use both:

- **Music:** put `public/music.mp3` (or `.wav`, `.m4a`) in place. It fades in at the start and
  fades out over the last 1.5 seconds.
- **Sound effects:** put `public/sfx/<kind>.wav` in place, and it plays at every cue of that
  kind. The kinds are `pop`, `tick`, `glitch`, `pulse`, `hit`, `whoosh`, `riser`, `drop`,
  `breakdown` and `end`. You only need the ones you want.

The cues are listed in `src/cues.json`. Each cue is tied to a frame inside a scene. To get them
as timecodes for whoever writes or cuts the music, run this command. It prints the list and also
writes `out/cues.csv`:

```bash
npm run cues
```

To see the cues while you time the music, render `JustOSTrailerCues`. It is the same film with
each cue shown in green in the corner:

```bash
npx remotion render JustOSTrailerCues out/cues-preview.mp4
```

## Changing the content

| To change                         | Edit |
| --------------------------------- | ---- |
| Commits, lines, stars, %, version | `src/facts.ts` (stars can also be set with `--props`) |
| The boot log                      | `src/bootlog.ts`. It follows the kernel's real format from `system/kernel/src/console/mod.rs`. |
| Colours and fonts                 | `src/theme.ts` |
| Screenshots                       | `public/shots/`, and the file names in the scene |
| Timing                            | `src/timeline.json` for scenes, and the `T` / delay constants in each scene |

## License

The trailer's code is under GPL-3.0-or-later, like the rest of justOS.

- **Allo:** SIL Open Font License, in `public/fonts/Allo-OFL.txt`.
- **IBM Plex Mono:** SIL Open Font License, in `public/fonts/IBMPlexMono-OFL.txt`.
- **Remotion:** free for individuals and companies of up to three people. Larger companies need
  a [company license](https://www.remotion.pro/license).
