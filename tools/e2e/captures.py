#!/usr/bin/env python3
"""Pictures of the real app on a backdrop window of the run's own (integration work-list item 4).

    python tools/e2e/captures.py [--bin-dir DIR] [--work-root DIR] [--out DIR] [--only a,b]
                                 [--motion default|full|minimal] [--theme light|dark] [--publish]
                                 [--gif FILE] [--input DIR] [--scale 1|2] [--page RRGGBB]

Every picture is the rectangle of the run's own plain backdrop window (the README's page colour,
#F3F6EE, or #0E1512 with --theme dark, as CONTRACTS.md 14 says; larger than Loaf's canvas,
directly below Loaf) copied from the screen. Before a picture is kept, every
pixel outside Loaf's canvas must be the backdrop's colour, so the desktop, the taskbar, other
windows and real file names cannot be in it. Jobs use generated files with neutral names in the
work folder. No pointer or keyboard input is made.

Cases:
  states  a pinned Loaf: idle, working (the ring fills while packing), checking (the second part
          of the ring), done, warning (a folder with a junction in it) and failed (a damaged
          archive), each saved as <state>.png in --out. Each is also checked from the outside:
          the mood the app reports, the report flags, and the colour of the ring.
  tray    tray-only mode: Loaf after a tray click, on a backdrop kept inside the work area
          (tray.png).

The hover state needs a drag and is captured by realdrop.py, the one script that moves the pointer.

--publish --theme light|dark writes the README's pictures of that theme: <state>-<theme>.png and
demo-<theme>.gif in assets/readme/captures, 400 x 400, drawn at 192 dpi on GitHub's page colour.
--gif FILE records the job of `states` (drop, kneading, checking, done) into a GIF; needs Pillow.
--input DIR packs a copy of a real folder in `states` and in the GIF instead of the generated files.
--scale 2 has the app draw itself at 192 dpi (the test hook), for pictures that stay sharp when halved.
--page sets the backdrop's colour, so a picture can sit on GitHub's own page colours.
--motion sets the app's Motion setting for the run (default: the app's own default, which follows
the Windows animation setting).
Exit code: 0 when every case passed, else 1.
"""
import os
import shutil
import subprocess
import sys
import time

import lib
from lib import check

MOSS, DEW_SHADE = (0x1F, 0x7A, 0x54), (0x8E, 0xD0, 0xAE)  # packing and checking arcs (art.rs)
RING_C, RING_R, RING_SPLIT = (64.0, 62.0), 54.0, 0.7      # in the canvas's 128 units
MOTION = {"full": 1, "minimal": 2}
PUBLISH = (200, 200)  # before --scale
CAPTURES = os.path.join(lib.REPO, "assets", "readme", "captures")


PAGE = {"light": (0xF3, 0xF6, 0xEE), "dark": (0x0E, 0x15, 0x12)}  # the README's page colours
GITHUB = {"light": (0xFF, 0xFF, 0xFF), "dark": (0x0D, 0x11, 0x17)}  # what --publish draws on


def near(a, b, limit=36):
    return sum((x - y) ** 2 for x, y in zip(a, b)) <= limit * limit


def ring_share(app, back, pic, colour, lo, hi):
    """The share of the ring between the turn fractions `lo` and `hi` that has `colour`."""
    import math
    left, top, n = app.rect()
    ox, oy = left - back.rect[0], top - back.rect[1]
    hits = total = 0
    f = lo
    while f < hi:
        a = -math.pi / 2 + 2 * math.pi * f
        x = ox + round((RING_C[0] + RING_R * math.cos(a)) * n / 128)
        y = oy + round((RING_C[1] + RING_R * math.sin(a)) * n / 128)
        total += 1
        hits += near(pic.at(x, y), colour)
        f += 0.01
    return hits / total


class Studio:
    """One app with its backdrop; `shot` saves a picture of the backdrop's rectangle."""

    def __init__(self, args, tag, settings, app_args=(), size=None, show=None):
        self.args = args
        settings = dict(settings, SizeDip=128)
        if args.motion in MOTION:
            settings["Motion"] = MOTION[args.motion]
        self.app = lib.App(args.exe, tag, settings=settings, args=app_args)
        self.back = None
        try:
            if show:
                show(self.app)
            check(lib.wait_until(lambda: self.app.q(lib.VISIBLE) == 1, 5), "Loaf is not visible")
            if args.scale == 2:
                self.app.op(lib.OP_DPI, 192)
            left, top, n = self.app.rect()
            width, height = [args.scale * v for v in size] if size else (n + 120, n + 120)
            _, (wl, wt, wr, wb) = lib.monitor_at(left + n // 2, top + n // 2)
            x = min(max(wl, left + n // 2 - width // 2), wr - width)
            y = min(max(wt, top + n // 2 - height // 2), wb - height)
            self.back = lib.Backdrop(x, y, width, height, args.colour)
            self.back.below(self.app.loaf)
        except BaseException:
            self.close()
            raise

    def grab(self):
        return lib.capture(self.app, self.back)

    def shot(self, name):
        time.sleep(0.25)  # let the last pose settle
        pic = self.grab()
        path = pic.save(os.path.join(self.args.out, name + self.args.suffix + ".png"))
        print(f"  {name}: {path} (mood {self.app.mood()})", flush=True)
        return pic

    def close(self):
        if self.back:
            self.back.close()
        self.app.close()


def junction(link, target):
    r = subprocess.run(["cmd", "/c", "mklink", "/J", link, target], capture_output=True, text=True)
    check(r.returncode == 0, f"mklink /J failed: {r.stdout} {r.stderr}")


def write_gif(path, frames, backdrop):
    """frames: [(seconds it was on screen, Picture)]; backdrop: the page colour, kept exact.
    Needs Pillow."""
    from PIL import Image, ImageChops
    images = [Image.frombytes("RGB", (p.width, p.height), p.rgb) for _, p in frames]
    # One palette for every frame, from a sheet of evenly picked frames. All 256 colours: with
    # fewer, the done frame's small gold sparkles fall into the blush's box and turn pink.
    picked = images[::max(1, len(images) // 16)]
    sheet = Image.new("RGB", (images[0].width, images[0].height * len(picked)))
    for i, im in enumerate(picked):
        sheet.paste(im, (0, i * im.height))
    palette = sheet.quantize(256, method=Image.Quantize.MEDIANCUT, dither=Image.Dither.NONE)
    # The page colour gets its exact entry, and every page pixel that entry: median cut averages
    # its colour boxes and Pillow maps colours through a coarse cache, either of which moves the
    # page a step off the README's colour.
    colours = palette.getpalette()
    slot = min(range(len(colours) // 3),
               key=lambda k: sum((colours[3 * k + c] - backdrop[c]) ** 2 for c in range(3)))
    colours[3 * slot:3 * slot + 3] = backdrop
    palette.putpalette(colours)
    page = Image.new("RGB", images[0].size, backdrop)
    out = []
    for im in images:
        r, g, b = ImageChops.difference(im, page).split()
        exact = ImageChops.lighter(ImageChops.lighter(r, g), b).point(lambda v: 255 if v == 0 else 0)
        frame = im.quantize(palette=palette, dither=Image.Dither.NONE)
        frame.paste(slot, mask=exact)
        out.append(frame)
    durations = [max(20, round(min(s, 2.5) * 100) * 10) for s, _ in frames]
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    out[0].save(path, save_all=True, append_images=out[1:], duration=durations, loop=0,
                optimize=True, disposal=1)
    return os.path.getsize(path)


def states(args, work):
    d = work.sub("states")
    # Neutral names; large enough that both parts of the ring can be seen filling.
    src = os.path.join(d, "Sample files")
    if args.input:
        shutil.copytree(args.input, src)
    else:
        lib.mixed_folder(src, 60)
        lib.write(os.path.join(src, "long text.txt"), lib.big_text(61, args.job_mib << 20))
    studio = Studio(args, "capture", lib.PLACE, size=PUBLISH if args.publish or args.gif else None)
    app = studio.app
    try:
        check(lib.wait_until(lambda: app.mood() in ("sit", "blink"), 5), f"Loaf shows {app.mood()!r}")
        studio.shot("idle")

        frames = []          # [(seconds since the drop, Picture)], only when a GIF is recorded
        began = time.monotonic()
        if args.gif:
            frames.append((-0.8, studio.grab()))
        check(app.test_drop([src]) == 1, "the drop was not accepted")
        seen = {}
        best = {"working": 0.0, "checking": 0.0}
        moods = []
        while app.q(lib.JOBS) > 0:
            pic = studio.grab()
            mood = app.mood()
            if mood not in moods:
                moods.append(mood)
            if args.gif and (pic.rgb != frames[-1][1].rgb):
                frames.append((time.monotonic() - began, pic))
            packing = ring_share(app, studio.back, pic, MOSS, 0.02, RING_SPLIT - 0.02)
            checking = ring_share(app, studio.back, pic, DEW_SHADE, RING_SPLIT + 0.02, 0.98)
            # Keep the picture with the fullest arc of each kind that is still plainly unfinished.
            if checking == 0 and best["working"] < packing <= 0.8:
                best["working"], seen["working"] = packing, (pic, mood)
            if best["checking"] < checking <= 0.8:
                best["checking"], seen["checking"] = checking, (pic, mood)
            check(time.monotonic() - began < 900, "the job did not end within 900 s")
            time.sleep(0.05)
        for state in ("working", "checking"):
            check(state in seen, f"the ring was never seen {state} (moods {moods}); "
                                 f"a larger --job-mib gives the job more time")
            pic, mood = seen[state]
            check(mood in ("knead-a", "knead-b", "gulp"), f"Loaf showed {mood!r} while {state}")
            path = pic.save(os.path.join(args.out, state + args.suffix + ".png"))
            print(f"  {state}: {path} (mood {mood}, arc {best[state]:.0%} of its part)", flush=True)

        check(app.q(lib.FLAGS) == 0, f"report flags {app.q(lib.FLAGS)} after the job")
        check(lib.wait_until(lambda: app.mood() == "loaf", 5), f"Loaf shows {app.mood()!r} when done")
        done = studio.shot("done")
        if args.gif:
            frames.append((time.monotonic() - began, done))
            frames.append((time.monotonic() - began + 2.5, done))
            timed = [(frames[i + 1][0] - frames[i][0], frames[i][1]) for i in range(len(frames) - 1)]
            size = write_gif(args.gif, timed, args.colour)
            print(f"  gif: {args.gif} ({len(timed)} frames, {sum(s for s, _ in timed):.1f} s, "
                  f"{size} bytes)", flush=True)
            check(size < 1_500_000, f"the GIF is {size} bytes, over 1.5 MB")

        # Warning: a junction inside the folder is skipped with a warning.
        warn = lib.mixed_folder(os.path.join(d, "warn", "Linked folder"), 62)
        junction(os.path.join(warn, "shortcut to a"), os.path.join(warn, "a"))
        check(app.test_drop([warn]) == 1, "the drop was not accepted")
        check(app.wait_idle(600), "the job did not end")
        check(app.q(lib.FLAGS) == lib.F_WARNINGS, f"report flags {app.q(lib.FLAGS)}, not a warning")
        studio.shot("warning")

        # Failed: an archive with a damaged middle.
        good = os.path.join(d, "Sample files.purr")
        data = bytearray(open(good, "rb").read())
        mid = len(data) // 2
        data[mid:mid + 4096] = bytes(b ^ 0x5A for b in data[mid:mid + 4096])
        bad = lib.write(os.path.join(d, "bad", "Damaged.purr"), bytes(data))
        check(app.test_drop([bad]) == 1, "the drop was not accepted")
        check(app.wait_idle(600), "the job did not end")
        check(app.q(lib.FLAGS) == lib.F_FAILED, f"report flags {app.q(lib.FLAGS)}, not a failure")
        check(os.listdir(os.path.dirname(bad)) == ["Damaged.purr"], "a damaged archive left something")
        # A short job can end inside the drop's 90 ms gulp, so the mood is waited for.
        check(lib.wait_until(lambda: app.mood() == "sad", 1), f"Loaf shows {app.mood()!r} after a failure")
        studio.shot("failed")
        return f"idle, working, checking, done, warning, failed in {args.out}; moods of the job: {', '.join(moods)}"
    finally:
        studio.close()


def tray(args, work):
    studio = Studio(args, "capturetray", {"Pinned": 0}, app_args=["--tray"],
                    show=lambda app: (time.sleep(0.5),
                                      check(app.q(lib.VISIBLE) == 0, "Loaf is visible after --tray"),
                                      app.tray_click()))
    app = studio.app
    try:
        left, top, n = app.rect()
        _, (wl, wt, wr, wb) = lib.monitor_at(left + n // 2, top + n // 2)
        bl, bt, bw, bh = studio.back.rect
        check(wl <= bl and wt <= bt and bl + bw <= wr and bt + bh <= wb,
              "the backdrop is not inside the work area")
        studio.shot("tray")
        return (f"tray.png: Loaf {wr - left - n} px from the right and {wb - top - n} px from the "
                f"bottom of the work area")
    finally:
        studio.close()


def main():
    def extra(p):
        p.add_argument("--out", default=None, help="folder for the pictures (default: in the work folder)")
        p.add_argument("--theme", choices=tuple(PAGE), default="light",
                       help="backdrop: the README's light (#F3F6EE) or dark (#0E1512) page colour")
        p.add_argument("--motion", choices=("default", "full", "minimal"), default="default")
        p.add_argument("--job-mib", type=int, default=24, help="size of the job's large text file")
        p.add_argument("--publish", action="store_true",
                       help="write the README's captures of --theme")
        p.add_argument("--input", default=None, help="pack a copy of this folder instead of generated files")
        p.add_argument("--scale", type=int, choices=(1, 2), default=1, help="2 draws the app at 192 dpi")
        p.add_argument("--page", type=bytes.fromhex, default=None, metavar="RRGGBB",
                       help="backdrop colour (default: the colour of --theme)")
        p.add_argument("--gif", default=None, help="also record the job into this GIF (needs Pillow)")

    args = lib.arguments(__doc__.split("\n")[0], extra)
    args.colour = tuple(args.page or PAGE[args.theme])
    args.suffix = ""
    if args.publish:
        args.colour, args.scale, args.suffix = GITHUB[args.theme], 2, "-" + args.theme
        args.out, args.gif, args.motion = CAPTURES, os.path.join(CAPTURES, f"demo-{args.theme}.gif"), "full"
    cases = lib.Cases("captures", args.only)
    with lib.GuiLock(), lib.Work(args, "cap") as work:
        if args.out:
            args.out = os.path.abspath(args.out)
            os.makedirs(args.out, exist_ok=True)
        else:
            args.out = work.sub("pictures")
        cases.run("states", lambda: states(args, work))
        cases.run("tray", lambda: tray(args, work))
    return cases.finish()


if __name__ == "__main__":
    sys.exit(main())
