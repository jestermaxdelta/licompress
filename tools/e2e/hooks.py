#!/usr/bin/env python3
"""The app's window paths through its test hooks (integration work-list item 6).

    python tools/e2e/hooks.py [--bin-dir DIR] [--only a,b] [--no-real-fullscreen]

Cases:
  hooks       the counters of a pinned start, the TaskbarCreated handler, the full-screen handler,
              a DPI change to 144 and 192 (canvas follows, top-left stays), and the same change in
              the middle of a drag driven by mouse messages (Loaf stays under the pointer).
  hit         with a window of the run's own directly below Loaf, WindowFromPoint at a corner of
              the canvas is that window and at the centre is Loaf.
  fullscreen  the one real full-screen check: once Loaf sleeps with no timer armed, a borderless
              topmost window of the run's own covers the monitor for at most 3 s; Loaf must hide
              while it is up and come back after, still asleep.

What these cases do not exercise is listed in docs/agents/int-app/REPORT.md: a real move between
monitors of different DPI, a real Explorer restart, the tray at logon, Explorer or a browser as
the drag source, and Windows 10.
Exit code: 0 when every case passed, else 1.
"""
import subprocess
import sys
import time

import lib
from lib import check

FULLSCREEN = r"""
import ctypes, sys, tkinter
ctypes.windll.user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
left, top, right, bottom = map(int, sys.argv[1:5])
root = tkinter.Tk()
root.overrideredirect(True)
root.configure(background="#26302b")
root.geometry(f"{right - left}x{bottom - top}+{left}+{top}")
root.attributes("-topmost", True)
root.after(100, root.focus_force)
root.after(int(sys.argv[5]), root.destroy)
root.mainloop()
"""


def canvas_px(dip, dpi):
    """compurr_mascot::canvas_px: round(dip x 128 / 96 x dpi / 96)."""
    return (dip * 128 * dpi + 96 * 96 // 2) // (96 * 96)


def hooks(args):
    app = lib.App(args.exe, "hooks", settings=lib.PLACE)
    try:
        check(lib.wait_until(lambda: app.q(lib.VISIBLE) == 1, 5), "Loaf is not visible")
        check(app.q(lib.FIRST_VISIBLE_US) > 0 and app.q(lib.REDRAWS) > 0, "no first frame counted")
        dpi = lib.user32.GetDpiForWindow(app.loaf)
        check(app.q(lib.CANVAS) == canvas_px(96, dpi), f"canvas {app.q(lib.CANVAS)} at {dpi} dpi")
        check(app.q(lib.SUSPENDED) == 0 and app.q(lib.TRAY) == 1, "suspended, or no tray icon")

        check(app.op(lib.OP_TASKBAR) == 1 and app.q(lib.TRAY) == 1,
              "the tray icon is not there after TaskbarCreated")

        check(app.op(lib.OP_FULLSCREEN, 1) == 1 and app.q(lib.VISIBLE) == 0,
              "a full-screen notice did not hide and suspend Loaf")
        check(app.op(lib.OP_FULLSCREEN, 0) == 0 and app.q(lib.VISIBLE) == 1,
              "Loaf did not come back after the full-screen app closed")

        left, top = app.q(lib.LEFT), app.q(lib.TOP)
        for new in (144, 192):
            n = app.op(lib.OP_DPI, new)
            check(n == canvas_px(96, new) == app.q(lib.CANVAS), f"canvas {n} at {new} dpi")
            check((app.q(lib.LEFT), app.q(lib.TOP)) == (left, top), f"top-left moved at {new} dpi")
            check(app.q(lib.TRAY_PX) == 16 * new // 96, f"tray icon {app.q(lib.TRAY_PX)} px")
        check(app.op(lib.OP_DPI, dpi) == canvas_px(96, dpi), "canvas after the way back")

        for new in (144, 192):
            n = app.q(lib.CANVAS)
            x0, y0 = app.q(lib.LEFT), app.q(lib.TOP)
            gx, gy = x0 + n // 2, y0 + n // 2
            app.mouse(lib.WM_LBUTTONDOWN, gx, gy)
            app.mouse(lib.WM_MOUSEMOVE, gx - 30, gy - 20)
            check((app.q(lib.LEFT), app.q(lib.TOP)) == (x0 - 30, y0 - 20), "the drag did not move Loaf")
            n2 = app.op(lib.OP_DPI, new)
            px, py = gx - 60, gy - 40
            app.mouse(lib.WM_MOUSEMOVE, px, py)
            fx, fy = (px - app.q(lib.LEFT)) / n2, (py - app.q(lib.TOP)) / n2
            check(abs(fx - 0.5) < 0.02 and abs(fy - 0.5) < 0.02,
                  f"pointer at ({fx:.3f}, {fy:.3f}) of Loaf after {new} dpi mid-drag")
            app.mouse(lib.WM_LBUTTONUP, px, py)
            app.op(lib.OP_DPI, dpi)
        return f"native {dpi} dpi; 144 and 192 dpi, also mid-drag; taskbar and full-screen handlers"
    finally:
        app.close()


def hit(args):
    app = lib.App(args.exe, "hit", settings=lib.PLACE)
    back = None
    try:
        check(lib.wait_until(lambda: app.q(lib.VISIBLE) == 1, 5), "Loaf is not visible")
        left, top, n = app.rect()
        back = lib.Backdrop.around(app, 40)
        at = lambda x, y: lib.user32.WindowFromPoint(lib.wt.POINT(x, y))
        corners = [at(left + 1, top + 1), at(left + n - 2, top + 1),
                   at(left + 1, top + n - 2), at(left + n - 2, top + n - 2)]
        centre = at(left + n // 2, top + n // 2)
        for c in corners:
            check(c == back.hwnd, f"a canvas corner is a {lib.class_of(c)!r} window, not the one below")
        check(centre == app.loaf, f"the centre is a {lib.class_of(centre)!r} window, not Loaf")
        return "four canvas corners pass through to the window below; the centre is Loaf"
    finally:
        if back:
            back.close()
        app.close()


def fullscreen(args):
    app = lib.App(args.exe, "full", settings=lib.PLACE)
    window = None
    try:
        check(lib.wait_until(lambda: app.q(lib.VISIBLE) == 1, 5), "Loaf is not visible")
        asleep = lambda: app.mood() == "sleep" and app.q(lib.TIMER_ARMED) == 0
        check(lib.wait_until(asleep, 90, 0.5), f"Loaf did not fall asleep (mood {app.mood()!r})")
        left, top, n = app.rect()
        (ml, mt, mr, mb), _ = lib.monitor_at(left + n // 2, top + n // 2)
        arms = app.q(lib.TIMER_ARMS)
        window = subprocess.Popen([sys.executable, "-c", FULLSCREEN, str(ml), str(mt), str(mr),
                                   str(mb), "2500"])
        began = time.monotonic()
        hidden = False

        def hidden_or_gone():
            # The wait lasts as long as the window's process: a loaded machine can take seconds
            # to start Python and tkinter. Loaf hid if VISIBLE was 0 at a poll before it ended.
            nonlocal hidden
            hidden = app.q(lib.VISIBLE) == 0
            return hidden or window.poll() is not None

        lib.wait_until(hidden_or_gone, 30, 0.02)
        hid_after = time.monotonic() - began
        suspended = app.q(lib.SUSPENDED)
        try:
            window.wait(10)
        except subprocess.TimeoutExpired:
            window.kill()
            window.wait()
        back = lib.wait_until(lambda: app.q(lib.VISIBLE) == 1, 5, 0.02)
        check(hidden, "Loaf stayed visible while a full-screen window covered its monitor")
        check(suspended == 1, "the hidden Loaf was not suspended")
        check(back, "Loaf did not come back after the full-screen window closed")
        time.sleep(1.0)
        check(asleep(), f"after coming back Loaf is {app.mood()!r} with timer armed "
                        f"{app.q(lib.TIMER_ARMED)}, not asleep with none")
        return (f"hidden {hid_after:.2f} s after the window's process was started, back after "
                f"it closed, asleep throughout ({app.q(lib.TIMER_ARMS) - arms} timer arms)")
    finally:
        if window and window.poll() is None:  # a topmost full-screen window must never stay
            window.kill()
            window.wait()
        app.close()


def main():
    args = lib.arguments(__doc__.split("\n")[0], lambda p: p.add_argument(
        "--no-real-fullscreen", action="store_true",
        help="leave out the case that covers the monitor for up to 3 s"))
    cases = lib.Cases("hooks", args.only)
    with lib.GuiLock():
        cases.run("hooks", lambda: hooks(args))
        cases.run("hit", lambda: hit(args))
        if args.no_real_fullscreen:
            cases.skip("fullscreen", "left out with --no-real-fullscreen")
        else:
            cases.run("fullscreen", lambda: fullscreen(args))
    return cases.finish()


if __name__ == "__main__":
    sys.exit(main())
