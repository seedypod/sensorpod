"""The SSH login banner (scripts/login-logo): the logo on a real pseudo-terminal
(pty-run.py), login-stats against a fake sensorsd (an HTTP server here) and a
fake /proc, /sys and /run, the /etc/profile.d hook, the frames, and the
installer's part. Ported from seedypod/core's tests/scripts/login-logo.test.ts
and login-stats.test.ts. How Raspberry Pi OS's sshd and PAM reach it is checked
on the box.

    python3 -m unittest discover -s tests/login -v

Needs bash 5 (the box has it; on macOS, Homebrew's) and python3; rsvg-convert
too if the page's logo is an SVG, for the test that the frames are made of it.
"""
import base64
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import zlib
from http.server import BaseHTTPRequestHandler, SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SOURCE = REPO / "scripts" / "login-logo"
FRAMES_FILE = SOURCE / "logo.frames"
PTY_RUN = Path(__file__).resolve().parent / "pty-run.py"
# macOS ships bash 3.2; the scripts need 5, which Homebrew has.
PATH = os.pathsep.join(p for p in ["/opt/homebrew/bin" if sys.platform == "darwin" else "", os.environ["PATH"]] if p)
BASH = shutil.which("bash", path=PATH)

LINE = "Water sensors 0.1.0  http://tank.local\r\n"
SHOW_CURSOR = "\x1b[?25h"
HIDE_CURSOR = "\x1b[?25l"
# Each record ends in a carriage return, which reading as text would fold into the newline.
RECORDS = FRAMES_FILE.read_bytes().decode("utf-8").split("\n")
ROWS, TEXT_COL = (int(v) for v in RECORDS[0].split()[:2])
# Where the logo leaves the cursor: under itself, a blank line down.
BELOW = f"\x1b[{ROWS}B\r\r\n\x1b[0m{SHOW_CURSOR}"

SUMMARY = {
    "version": "0.2.0", "name": None, "status": "ok", "uptime_s": 2316, "clock_synchronized": True, "sensors": "ph ec",
    "ph_value": 6.214, "ph_unit": "pH", "ph_status": "good", "ph_flag": None, "ph_age_s": 35,
    "ph_cal_points": 3, "ph_cal_max_points": 3, "ph_cal_age_days": 12, "ph_cal_due": False,
    "ec_value": 1.413, "ec_unit": "mS/cm", "ec_status": "good", "ec_flag": None, "ec_age_s": 34,
    "ec_cal_points": 2, "ec_cal_max_points": 2, "ec_cal_age_days": 0, "ec_cal_due": False,
    "publishers": 1, "publisher_1_name": "seedypod", "publisher_1_state": "ok", "publisher_1_lag": 0,
}
# Generous deadlines, so that a loaded test machine doesn't cut the facts short.
SLOW = {"SENSORSD_API_MS": "5000", "SENSORSD_STATS_MS": "8000"}


def count(text, needle):
    return len(text.split(needle)) - 1


class Banner(unittest.TestCase):
    """A scratch copy of what scripts/install lays down, in a temporary directory."""

    maxDiff = None

    def setUp(self):
        self.assertTrue(BASH, "bash isn't on the PATH")
        self.dir = Path(tempfile.mkdtemp(prefix="sensors-login-"))
        self.addCleanup(shutil.rmtree, self.dir, ignore_errors=True)
        self.share = self.dir / "share"
        self.home = self.dir / "home"
        self.root = self.dir / "root"
        self.bin = self.dir / "bin"
        for d in (self.share, self.home, self.root, self.bin):
            d.mkdir()
        self.logo = self.share / "login-logo"
        shutil.copy(SOURCE / "login-logo", self.logo)
        # Three frames: only the tests that need the whole animation wait for it.
        (self.share / "logo.frames").write_bytes("\n".join(RECORDS[:6]).encode())
        (self.share / "version").write_text("0.1.0\n")

    def all_frames(self):
        shutil.copy(FRAMES_FILE, self.share / "logo.frames")

    def with_stats(self):
        shutil.copy(SOURCE / "login-stats", self.share / "login-stats")

    def files(self, files):
        for path, text in files.items():
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            (self.root / path).write_text(text)

    def stub(self, name, body):
        (self.bin / name).write_text(f"#!/bin/sh\n{body}\n")
        (self.bin / name).chmod(0o755)

    def env(self, extra=None):
        env = {
            "PATH": f"{self.bin}{os.pathsep}{PATH}", "HOME": str(self.home), "HOSTNAME": "tank.lan",
            "LANG": "en_GB.UTF-8", "TERM": "xterm-kitty", "SENSORSD_STATS_ROOT": str(self.root),
        }
        env.update(extra or {})
        return {k: v for k, v in env.items() if v is not None}

    def pty(self, argv=None, env=None, **spec):
        spec.update(argv=argv or ["bash", str(self.logo)], env=self.env(env))
        r = subprocess.run([sys.executable, str(PTY_RUN), json.dumps(spec)], capture_output=True, text=True, check=True)
        result = json.loads(r.stdout)
        result["out"] = base64.b64decode(result["output"]).decode("utf-8")
        result["seconds"] = (result["last"] or 0) - (result["first"] or 0)
        return result


class WithoutATerminal(Banner):
    def test_prints_nothing_and_takes_no_time(self):
        started = time.monotonic()
        r = subprocess.run(["bash", str(self.logo)], capture_output=True, text=True, env=self.env(), stdin=subprocess.DEVNULL)
        self.assertEqual((r.returncode, r.stdout, r.stderr), (0, "", ""))
        self.assertLess(time.monotonic() - started, 1)

    def test_prints_nothing_with_only_stdout_on_a_terminal(self):
        self.assertEqual(self.pty(argv=["bash", "-c", 'bash "$0" </dev/null', str(self.logo)])["out"], "")


class Animation(Banner):
    def test_plays_every_frame_in_about_half_a_second_and_ends_below_the_logo(self):
        self.all_frames()
        r = self.pty(env={"TERM": "xterm-256color", "COLORTERM": "truecolor"})
        self.assertEqual(r["status"], 0)
        self.assertTrue(r["out"].startswith(HIDE_CURSOR))
        for frame in filter(None, RECORDS[3:]):
            self.assertIn(frame, r["out"])
        self.assertIn(RECORDS[1], r["out"])
        self.assertGreater(r["seconds"], 0.35)
        self.assertLess(r["seconds"], 2)
        self.assertTrue(r["out"].endswith(BELOW), repr(r["out"][-40:]))

    def test_writes_the_version_and_the_address_beside_the_logo(self):
        out = self.pty()["out"]
        self.assertIn(f"\x1b[{TEXT_COL}C\x1b[38;5;245m0.1.0", out)
        self.assertIn(f"\x1b[{TEXT_COL}C\x1b[38;5;72mhttp://tank.local\x1b[0m", out)

    def test_names_the_port_sensorsd_says_it_listens_on_unless_it_is_80(self):
        self.files({"run/sensorsd/listen": "0.0.0.0:8080\n"})
        self.assertIn("http://tank.local:8080\x1b[0m", self.pty()["out"])
        self.files({"run/sensorsd/listen": "[::]:80\n"})
        self.assertIn("http://tank.local\x1b[0m", self.pty()["out"])
        self.files({"run/sensorsd/listen": "nonsense\n"})
        self.assertIn("http://tank.local\x1b[0m", self.pty()["out"])

    def test_leaves_the_version_out_when_none_was_installed(self):
        (self.share / "version").unlink()
        out = self.pty()["out"]
        self.assertIn("http://tank.local", out)
        self.assertNotIn("\x1b[38;5;245m", out)

    def test_recognises_truecolor_from_term_and_from_iterm2s_forwarded_lc_terminal(self):
        self.assertEqual(count(self.pty(env={"TERM": "xterm-ghostty"})["out"], RECORDS[4]), 1)
        self.assertEqual(count(self.pty(env={"TERM": "xterm-256color", "LC_TERMINAL": "iTerm2"})["out"], RECORDS[4]), 1)


class StillFallback(Banner):
    def test_draws_the_256_colour_logo_on_a_256color_terminal_without_asking_it_anything(self):
        # macOS Terminal printed an unanswered DECRQSS's "$qm" above seedypod's logo.
        r = self.pty(env={"TERM": "xterm-256color"}, replies=[["\x1b[c", "\x1bP1$r0;38:2:1:2:3m\x1b\\\x1b[?62;22c"]])
        self.assertIn(RECORDS[2], r["out"])
        self.assertNotIn(RECORDS[4], r["out"])
        for asked in ("\x1bP", "\x1b[c", "$qm"):
            self.assertNotIn(asked, r["out"])
        self.assertTrue(r["out"].endswith(SHOW_CURSOR))

    def test_prints_one_plain_line_where_the_logo_cannot_show(self):
        cases = {
            "too narrow": {"cols": TEXT_COL + len("http://tank.local")},
            "too short": {"rows": ROWS + 1},
            "of unknown size": {"rows": 0, "cols": 0},
            "TERM=dumb": {"env": {"TERM": "dumb", "COLORTERM": "truecolor"}},
            "TERM unset": {"env": {"TERM": None}},
            "NO_COLOR": {"env": {"NO_COLOR": "1"}},
            "the Linux console": {"env": {"TERM": "linux"}},
            "a non-UTF-8 locale": {"env": {"LANG": "C"}},
        }
        for name, spec in cases.items():
            with self.subTest(name):
                r = self.pty(**spec)
                self.assertEqual((r["out"], r["status"]), (LINE, 0))

    def test_leaves_out_the_blank_lines_on_a_terminal_with_no_room_for_them(self):
        self.assertIn(f"\x1b[{ROWS}B\r\x1b[0m{SHOW_CURSOR}", self.pty(rows=ROWS + 2)["out"])

    def test_fits_the_longest_it_can_at_80_columns_and_falls_back_past_that(self):
        fits = 80 - TEXT_COL - len("http://.local") - 1
        self.assertIn(f"\x1b[38;5;72mhttp://{'x' * fits}.local\x1b[0m", self.pty(env={"HOSTNAME": "x" * fits})["out"])
        self.assertNotIn("\x1b", self.pty(env={"HOSTNAME": "x" * (fits + 1)})["out"])

    def test_prints_the_line_alone_if_the_frames_are_missing(self):
        (self.share / "logo.frames").unlink()
        self.assertEqual(self.pty()["out"], LINE)


class OptOuts(Banner):
    def test_stays_out_of_the_way_of_hushlogin_and_sensorsd_no_logo(self):
        self.assertEqual(self.pty(env={"SENSORSD_NO_LOGO": "1"})["out"], "")
        (self.home / ".hushlogin").write_text("")
        self.assertEqual(self.pty()["out"], "")

    def test_stays_quiet_under_sudo_i_which_is_not_a_new_login(self):
        self.assertEqual(self.pty(env={"SUDO_USER": "pi"})["out"], "")


class Interruptions(Banner):
    # A wrapper that prints the terminal's settings after the logo.
    FRAMED = ["bash", "-c", 'bash "$0"; echo "exit=$?"; echo "tty: $(stty -a)"']
    COOKED = re.compile(r"tty: (?![\s\S]*\s-(?:echo|icanon|isig)\s)")

    def setUp(self):
        super().setUp()
        # Slowed down, so that half a second in is mid-animation on any machine.
        slow = [RECORDS[0].rsplit(" ", 1)[0] + " 0.2"] + RECORDS[1:]
        (self.share / "logo.frames").write_bytes("\n".join(slow).encode())

    def test_a_key_jumps_to_the_final_frame_and_restores_the_terminal(self):
        for name, key in (("any key", "x"), ("Enter", "\r"), ("Ctrl-C", "\x03")):
            with self.subTest(name):
                r = self.pty(argv=[*self.FRAMED, str(self.logo)], keys=[[0.5, key]])
                self.assertIn(RECORDS[1], r["out"])
                self.assertNotIn(RECORDS[-3], r["out"])
                self.assertIn(f"{SHOW_CURSOR}exit=0", r["out"])
                self.assertRegex(r["out"], self.COOKED)

    def test_takes_sigint_as_a_keypress(self):
        r = self.pty(argv=["bash", "-c", 'trap : INT; bash "$0"; echo "exit=$?"', str(self.logo)], signals=[[0.5, 2]])
        self.assertIn(RECORDS[1], r["out"])
        self.assertNotIn(RECORDS[-3], r["out"])
        self.assertIn(f"{SHOW_CURSOR}exit=0", r["out"])

    def test_restores_the_terminal_on_sigterm_below_the_logo(self):
        r = self.pty(argv=["bash", "-c", f"trap : TERM; {self.FRAMED[2]}", str(self.logo)], signals=[[0.5, 15]])
        self.assertNotIn(RECORDS[1], r["out"])
        self.assertIn(BELOW, r["out"])
        self.assertRegex(r["out"], self.COOKED)


def play(screen, data, at=None):
    """Plays terminal bytes into a grid: what each cell ended up showing, as
    (foreground, background, bold, character)."""
    at = at or [0, 0]
    fg = bg = None
    bold = False
    for csi, final, ch in re.findall(r"\x1b\[([\d;]*)([A-Za-z])|(\r|[^\x1b])", data):
        if ch == "\r":
            at[1] = 0
        elif ch:
            screen[(at[0], at[1])] = (fg, bg, bold, ch)
            at[1] += 1
        elif final == "m":
            codes = csi.split(";")
            while codes:
                code = codes.pop(0)
                if code == "0":
                    fg, bg, bold = None, None, False
                elif code in ("1", "22"):
                    bold = code == "1"
                elif code in ("39", "49"):
                    fg, bg = (None, bg) if code == "39" else (fg, None)
                elif code in ("38", "48"):
                    colour = tuple(codes[:4 if codes[0] == "2" else 2])
                    del codes[:len(colour)]
                    fg, bg = (colour, bg) if code == "38" else (fg, colour)
        elif final in "AB":
            at[0] += int(csi) * (1 if final == "B" else -1)
        elif final in "CD":
            at[1] += int(csi) * (1 if final == "C" else -1)
    return at


def drawn(screen):
    """The cells that show something, with their colours."""
    return {cell: shown for cell, shown in screen.items() if shown[3] != " "}


def glyphs(screen):
    return {cell: shown[3] for cell, shown in drawn(screen).items()}


def png(width, height, pixel):
    """An 8-bit RGBA PNG whose pixel (x, y) is pixel(x, y)."""
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    raw = b"".join(b"\x00" + b"".join(bytes(pixel(x, y)) for x in range(width)) for y in range(height))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b""))


def generated(*art):
    """generate.py's records for `art`, or for logo.png."""
    made = subprocess.run([sys.executable, str(SOURCE / "generate.py"), "--print", *art], capture_output=True, check=True)
    return made.stdout.decode("utf-8").split("\n")


class Frames(unittest.TestCase):
    def test_fit_their_budget_and_an_80x24_terminal(self):
        self.assertLess(FRAMES_FILE.stat().st_size, 150 * 1024)
        delay = float(RECORDS[0].split()[3])
        self.assertTrue(16 <= ROWS <= 22, ROWS)
        self.assertLess(TEXT_COL + len("http://sensors.local:8080"), 80)
        # Well short of seedypod's 1.35 s: every truecolor login waits for it.
        self.assertGreater(delay * (len(RECORDS) - 4), 0.3)
        self.assertLess(delay * (len(RECORDS) - 4), 0.5)

    def test_draw_the_same_logo_in_both_colour_depths_in_half_blocks(self):
        screens = []
        for line in RECORDS[1:3]:
            screen = {}
            self.assertEqual(play(screen, line), [0, 0])
            screens.append(glyphs(screen))
        self.assertEqual(screens[0], screens[1])
        mark = {cell: ch for cell, ch in screens[0].items() if cell[1] < TEXT_COL}
        self.assertGreater(len(mark), 300)
        self.assertEqual(set(mark.values()), {"▀", "▄", "█"})
        word = "".join(ch for cell, ch in sorted(screens[0].items()) if cell[1] >= TEXT_COL)
        self.assertEqual(word, "Watersensors")
        # The word, and the facts under it, start level with the top of the logo.
        self.assertEqual(int(RECORDS[0].split()[2]), 0)
        self.assertEqual(screens[0][(0, TEXT_COL)], "W")
        self.assertTrue(any(row == 0 for row, _ in mark))

    def test_land_the_animation_exactly_on_the_final_frame_from_the_corner_it_started_in(self):
        played = {}
        for frame in RECORDS[3:-1]:
            self.assertEqual(play(played, frame), [0, 0])
        final = {}
        play(final, RECORDS[1])
        # Colours and all: the still frame printed after it changes nothing on screen.
        self.assertEqual(drawn(played), drawn(final))

    def test_the_generator_trims_scales_and_animates_any_artwork(self):
        # A blue disc off-centre in a transparent 64x48 canvas.
        art = Path(tempfile.mkdtemp(prefix="sensors-login-art-")) / "disc.png"
        self.addCleanup(shutil.rmtree, art.parent, ignore_errors=True)
        art.write_bytes(png(64, 48, lambda x, y: (40, 120, 220, 255 if (x - 40) ** 2 + (y - 20) ** 2 <= 144 else 0)))
        runs = [generated(str(art)) for _ in range(2)]
        self.assertEqual(runs[0], runs[1])
        records = runs[0]
        rows, text_col = (int(v) for v in records[0].split()[:2])
        final = {}
        self.assertEqual(play(final, records[1]), [0, 0])
        mark = [cell for cell in drawn(final) if cell[1] < text_col]
        # The disc fills the rows from top to bottom, and as many columns: two pixels a row.
        self.assertEqual((min(r for r, _ in mark), max(r for r, _ in mark)), (0, rows - 1))
        self.assertEqual(max(c for _, c in mark) - min(c for _, c in mark) + 1, rows * 2)
        self.assertIn("\x1b[38;2;40;120;220m", records[1])
        played = {}
        for frame in records[3:-1]:
            play(played, frame)
        self.assertEqual(drawn(played), drawn(final))

    def test_are_what_the_generator_makes_of_the_pages_logo(self):
        made = generated()
        self.assertEqual(made[0], RECORDS[0])
        self.assertEqual(len(made), len(RECORDS))
        # Cell for cell the same picture. The colours may differ by a shade when the
        # logo is an SVG: librsvg's antialiasing isn't the same in every version.
        theirs, ours = {}, {}
        play(theirs, made[1])
        play(ours, RECORDS[1])
        self.assertEqual(glyphs(theirs), glyphs(ours))
        shade = lambda colour: [int(v) for v in colour or ()]
        for cell, (fg, bg, bold, _) in drawn(ours).items():
            for mine, other in ((fg, theirs[cell][0]), (bg, theirs[cell][1])):
                self.assertEqual(len(shade(mine)), len(shade(other)), cell)
                self.assertTrue(all(abs(a - b) <= 8 for a, b in zip(shade(mine), shade(other))), (cell, mine, other))
            self.assertEqual(bold, theirs[cell][2])


class ProfileHook(Banner):
    def setUp(self):
        super().setUp()
        self.hook = self.dir / "sensorsd-login.sh"
        self.hook.write_text((SOURCE / "sensorsd-login.sh").read_text().replace("/usr/local/share/sensorsd", str(self.share)))
        # The hook's job is deciding whether to start the logo, so count the starts.
        self.logo.write_text(f'#!/bin/sh\necho started >> "{self.dir / "starts"}"\n')
        self.logo.chmod(0o755)

    def starts(self):
        file = self.dir / "starts"
        return count(file.read_text(), "started") if file.exists() else 0

    def shell(self, rc, env=None, **spec):
        (self.dir / "rc").write_text(f'. "{self.hook}"\n{rc}\nexit\n')
        return self.pty(argv=["bash", "--noprofile", "--rcfile", str(self.dir / "rc"), "-i"], env={"PS1": "", **(env or {})}, **spec)

    def test_does_nothing_when_a_non_interactive_shell_sources_it(self):
        for sh in ("bash", "sh"):
            with self.subTest(sh):
                r = subprocess.run([sh, "-c", f'. "{self.hook}"; echo "shown=${{SENSORSD_LOGO_SHOWN:-no}}"'], capture_output=True, text=True, env=self.env())
                self.assertEqual((r.returncode, r.stdout, r.stderr), (0, "shown=no\n", ""))
                self.assertEqual(self.starts(), 0)

    def test_does_nothing_for_a_shell_running_a_command_even_on_a_terminal(self):
        # What ssh -t host cmd is.
        self.pty(argv=["bash", "-c", f'. "{self.hook}"; true'])
        self.pty(argv=["bash", "-lc", f'. "{self.hook}"; true'])
        self.assertEqual(self.starts(), 0)

    def test_does_nothing_for_an_interactive_shell_with_no_terminal(self):
        r = subprocess.run(["bash", "--noprofile", "--rcfile", str(self.hook), "-i"], input="exit\n", capture_output=True, text=True, env=self.env({"PS1": ""}))
        self.assertEqual(r.returncode, 0)
        self.assertEqual(self.starts(), 0)

    def test_starts_the_logo_once_per_login_not_again_in_a_subshell(self):
        (self.dir / "nested").write_text(f'. "{self.hook}"\nexit\n')
        self.shell(f'bash --noprofile --rcfile "{self.dir / "nested"}" -i')
        self.assertEqual(self.starts(), 1)

    def test_leaves_tmux_and_screen_panes_alone(self):
        for name, value in (("TMUX", "/tmp/tmux-1000/default,1,0"), ("STY", "1234.pts-0.sensors")):
            with self.subTest(name):
                self.shell("", env={name: value})
                self.assertEqual(self.starts(), 0)

    def test_starts_the_logo_from_sh_too(self):
        (self.dir / "env").write_text(f'. "{self.hook}"\nexit\n')
        self.pty(argv=["sh", "-i"], env={"ENV": str(self.dir / "env"), "PS1": ""})
        self.assertEqual(self.starts(), 1)

    def test_survives_the_logo_being_gone(self):
        self.logo.unlink()
        self.assertIn("after-logo", self.shell("echo after-logo")["out"])

    def test_keeps_going_through_the_startup_files_when_ctrl_c_lands_outside_the_logo(self):
        self.logo.write_text("#!/bin/sh\nsleep 1\n")
        self.assertIn("after-logo", self.shell("echo after-logo", keys=[[0.4, "\x03"]])["out"])


class FakeSensorsd(Banner):
    """login-stats' world: a sensorsd that answers as told, and a Pi 3 B+ in files."""

    def setUp(self):
        super().setUp()
        self.with_stats()
        self.files({
            "proc/uptime": "162180.55 150000.00\n",
            "proc/loadavg": "0.10 0.08 0.05 1/121 12438\n",
            "proc/meminfo": "MemTotal:         931840 kB\nMemFree:           39000 kB\nMemAvailable:     700000 kB\n",
            "proc/net/wireless": (
                "Inter-| sts-ew | Quality        | Receive tx | Discarded packets               | Missed | WE\n"
                " face | tus | link level noise |  nwid  crypt   frag  retry   misc | beacon | 22\n"
                " wlan0: 0000   58.  -52.  -256        0      0      0      0      0        0\n"),
            "sys/class/thermal/thermal_zone0/temp": "49768\n",
            "sys/fs/cgroup/system.slice/sensorsd.service/cgroup.procs": "423\n",
        })
        self.stub("df", 'echo "Filesystem 1024-blocks Used Available Capacity Mounted on"; echo "/dev/mmcblk0p2 30000000 2200584 26500000 8% /"')
        self.stub("vcgencmd", '[ "$1" = get_throttled ] && echo throttled=0x0')
        self.status = 200
        self.body = dict(SUMMARY)
        self.hang = False
        self.requests = []
        test = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                test.requests.append(f"{self.command} {self.path} Host: {self.headers.get('Host')}")
                if test.hang:
                    test.released.wait(20)
                    return
                body = json.dumps(test.body, separators=(",", ":")).encode()
                self.send_response(test.status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *args):
                pass

        self.released = threading.Event()
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.port = self.server.server_address[1]
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.stop)
        self.files({"run/sensorsd/listen": f"0.0.0.0:{self.port}\n"})

    def stop(self):
        self.released.set()
        self.server.shutdown()
        self.server.server_close()

    def env(self, extra=None):
        return super().env({"SSH_CONNECTION": "192.168.1.117 58442 192.168.2.19 22", **SLOW, **(extra or {})})

    def stats(self, env=None):
        started = time.monotonic()
        r = subprocess.run(["bash", str(self.share / "login-stats")], capture_output=True, text=True, env=self.env(env))
        self.assertEqual((r.returncode, r.stderr), (0, ""))
        self.ms = (time.monotonic() - started) * 1000
        return [line.split("\t") for line in r.stdout.splitlines() if line]

    def fact(self, label, env=None):
        found = [f[1:] for f in self.stats(env) if f[0] == label]
        return found[0] if found else None


class Stats(FakeSensorsd):
    def test_asks_sensorsd_once_under_a_name_it_answers_to_and_lists_every_fact_in_order(self):
        facts = self.stats()
        self.assertEqual(self.requests, ["GET /api/login-summary Host: localhost"])
        self.assertEqual(facts, [
            ["version", "-:0.2.0"],
            ["web", f"-:http://192.168.2.19:{self.port}"],
            ["status", "ok:sensorsd up", "dim:for 38m"],
            ["ph", "-:6.21", "dim:35s ago"],
            ["ec", "-:1.41 mS/cm", "dim:34s ago"],
            ["ph cal", "ok:3 of 3 points", "dim:12d ago"],
            ["ec cal", "ok:2 of 2 points", "dim:today"],
            ["publish", "ok:seedypod"],
            ["uptime", "-:1d 21h", "dim:load 0.10"],
            ["cpu", "-:50°C"],
            ["ram", "bar-ok:24", "-:24% 226M/910M"],
            ["disk", "bar-ok:8", "-:8% 2.0G/28.6G"],
            ["wifi", "-:-52 dBm", "dim:wlan0"],
            ["power", "ok:ok"],
        ])

    def test_finds_the_port_in_the_file_sensorsd_writes_and_assumes_80_without_it(self):
        self.assertEqual(self.fact("status")[0], "ok:sensorsd up")
        self.files({"run/sensorsd/listen": f"[::]:{self.port}\n"})
        self.assertEqual(self.fact("status")[0], "ok:sensorsd up")
        # A LAN address in the config is the one to ask, and what a browser is given.
        self.files({"run/sensorsd/listen": f"127.0.0.1:{self.port}\n"})
        self.assertEqual(self.fact("web"), [f"-:http://192.168.2.19:{self.port}"])
        (self.root / "run/sensorsd/listen").unlink()
        self.assertEqual(self.fact("web", {"SENSORSD_API": f"127.0.0.1:{self.port}"}), ["-:http://192.168.2.19"])
        self.assertEqual(self.fact("web", {"SENSORSD_API": f"127.0.0.1:{self.port}", "SSH_CONNECTION": "fe80::1 58442 fd00::7 22"}), ["-:http://[fd00::7]"])
        # Nothing listens on port 80 here.
        self.assertEqual(self.fact("status", {"SENSORSD_API_MS": "300"}), ["warn:sensorsd not answering"])

    def test_writes_plain_c_outside_a_utf8_locale(self):
        self.body.update(sensors="ph ec water_temp", water_temp_value=21.37, water_temp_unit="C", water_temp_status="good", water_temp_age_s=5)
        self.assertEqual(self.fact("water"), ["-:21.4°C", "dim:5s ago"])
        self.assertEqual(self.fact("water", {"LANG": "C"}), ["-:21.4C", "dim:5s ago"])
        self.assertEqual(self.fact("cpu", {"LANG": "C"}), ["-:50C"])

    def test_says_how_each_reading_stands(self):
        self.body.update(ph_status="suspect", ec_status="stale", ec_age_s=600)
        facts = self.stats()
        self.assertIn(["ph", "warn:6.21", "warn:suspect", "dim:35s ago"], facts)
        self.assertIn(["ec", "warn:1.41 mS/cm", "warn:stale", "dim:10m ago"], facts)
        whys = {"calibration": "being calibrated", "out_of_range": "out of range", "uncompensated": "no temperature", "clock_unset": "clock not set"}
        for flag, why in whys.items():
            with self.subTest(flag):
                self.body.update(ph_flag=flag)
                self.assertEqual(self.fact("ph"), ["warn:6.21", "warn:suspect", f"warn:{why}", "dim:35s ago"])
        self.body.update(status="degraded", ph_status="error", ph_age_s=7200, ec_status="error", ec_value=None, ec_age_s=None)
        facts = self.stats()
        self.assertIn(["status", "warn:sensorsd degraded", "dim:for 38m"], facts)
        self.assertIn(["ph", "bad:not reading", "dim:last 6.21, 2h ago"], facts)
        self.assertIn(["ec", "bad:not reading"], facts)
        self.body.update(ph_status="waiting", ph_value=None, ph_age_s=None)
        self.assertEqual(self.fact("ph"), ["dim:waiting for a reading"])

    def test_says_how_each_probe_is_calibrated(self):
        self.body.update(ph_cal_points=0, ph_cal_age_days=None, ec_cal_points=1, ec_cal_age_days=1)
        facts = self.stats()
        self.assertIn(["ph cal", "warn:not calibrated"], facts)
        self.assertIn(["ec cal", "-:1 of 2 points", "dim:1d ago"], facts)
        # A year on, Atlas says to calibrate a pH probe again.
        self.body.update(ph_cal_points=3, ph_cal_age_days=400, ph_cal_due=True)
        self.assertEqual(self.fact("ph cal"), ["ok:3 of 3 points", "warn:400d ago, due again"])
        # Until a circuit has been asked since the daemon started, only the box's record is known.
        self.body.update(ph_cal_points=None, ph_cal_age_days=12, ph_cal_due=False, ec_cal_points=None, ec_cal_age_days=None)
        facts = self.stats()
        self.assertIn(["ph cal", "-:calibrated", "dim:12d ago"], facts)
        self.assertIn(["ec cal", "warn:not calibrated"], facts)
        # Points on the circuit that the box never recorded.
        self.body.update(ec_cal_points=2)
        self.assertEqual(self.fact("ec cal"), ["ok:2 of 2 points"])

    def test_says_where_each_publisher_stands(self):
        self.body.update(publishers=0)
        self.assertEqual(self.fact("publish"), ["dim:none configured"])
        states = {"backing_off": "warn:b retrying", "unauthorized": "bad:b token refused", "rejected": "bad:b readings rejected", "failed": "bad:b not started"}
        for state, said in states.items():
            with self.subTest(state):
                self.body.update(publishers=2, publisher_2_name="b", publisher_2_state=state, publisher_2_lag=12)
                self.assertEqual(self.fact("publish"), ["ok:seedypod", said, "dim:12 behind"])
        for n in (3, 4, 5):
            self.body.update({f"publisher_{n}_name": f"p{n}", f"publisher_{n}_state": "ok", f"publisher_{n}_lag": 0})
        self.body.update(publishers=5, publisher_2_state="ok", publisher_2_lag=0)
        self.assertEqual(self.fact("publish"), ["ok:seedypod", "ok:b", "ok:p3", "dim:2 more"])

    def test_gives_the_box_its_name_when_it_has_one(self):
        self.assertIsNone(self.fact("name"))
        self.body.update(name="Lettuce tank")
        self.assertEqual(self.stats()[1:3], [["name", "-:Lettuce tank"], ["web", f"-:http://192.168.2.19:{self.port}"]])

    def test_says_when_the_clock_has_not_been_set(self):
        self.assertIsNone(self.fact("clock"))
        self.body.update(clock_synchronized=False)
        self.assertEqual(self.fact("clock"), ["warn:not synced", "dim:readings are marked suspect"])

    def test_warns_about_a_hot_pi_low_memory_a_filling_card_weak_wifi_and_power_trouble(self):
        self.files({
            "sys/class/thermal/thermal_zone0/temp": "81200\n",
            "proc/meminfo": "MemTotal: 931840 kB\nMemAvailable: 60000 kB\n",
            "proc/net/wireless": "h\nh\n wlan0: 0000   30.  -84.  -256  0 0 0 0 0 0\n",
        })
        self.stub("df", 'echo h; echo "/dev/root 1000000 950000 40000 96% /"')
        self.stub("vcgencmd", "echo throttled=0x50005")
        facts = self.stats()
        self.assertIn(["cpu", "bad:81°C"], facts)
        self.assertIn(["ram", "bar-warn:93", "warn:93% 851M/910M"], facts)
        self.assertIn(["disk", "bar-bad:96", "bad:96% 927M/976M"], facts)
        self.assertIn(["wifi", "bad:-84 dBm", "dim:wlan0"], facts)
        self.assertIn(["power", "bad:under-voltage"], facts)
        self.files({"sys/class/thermal/thermal_zone0/temp": "72000\n", "proc/net/wireless": "h\nh\n wlan0: 0000   40.  -73.  -256  0 0 0 0 0 0\n"})
        self.stub("df", 'echo h; echo "/dev/root 1000000 880000 100000 90% /"')
        self.stub("vcgencmd", "echo throttled=0x50000")
        facts = self.stats()
        self.assertIn(["cpu", "warn:72°C"], facts)
        self.assertIn(["disk", "bar-warn:90", "warn:90% 859M/976M"], facts)
        self.assertIn(["wifi", "warn:-73 dBm", "dim:wlan0"], facts)
        self.assertIn(["power", "warn:under-voltage since boot"], facts)
        # On Ethernet the wireless table has its headings and nothing else.
        self.files({"proc/net/wireless": "h\nh\n"})
        self.assertIsNone(self.fact("wifi"))

    def test_still_says_what_it_can_from_the_pi_while_sensorsd_is_down_quickly(self):
        self.stop()
        shutil.rmtree(self.root / "sys/fs/cgroup/system.slice/sensorsd.service")
        facts = self.stats()
        self.assertEqual([f[0] for f in facts], ["web", "status", "uptime", "cpu", "ram", "disk", "wifi", "power"])
        self.assertIn(["status", "bad:sensorsd down"], facts)
        # A refused connection doesn't wait out the deadline.
        self.assertLess(self.ms, 3000)

    def test_gives_up_on_a_sensorsd_that_does_not_answer_after_0_6_s(self):
        self.hang = True
        facts = self.stats({"SENSORSD_API_MS": None})
        self.assertIn(["status", "warn:sensorsd not answering"], facts)
        self.assertNotIn("ph", [f[0] for f in facts])
        self.assertIn("uptime", [f[0] for f in facts])
        self.assertGreater(self.ms, 550)
        self.assertLess(self.ms, 3000)

    def test_ignores_an_error_from_sensorsd(self):
        self.status = 421
        self.body = {"error": "unknown_host", "message": "this box was asked for as \"localhost\""}
        facts = self.stats()
        self.assertIn(["status", "warn:sensorsd not answering"], facts)
        self.assertNotIn("version", [f[0] for f in facts])

    def test_leaves_out_what_it_has_no_source_for_off_a_pi(self):
        shutil.rmtree(self.root)
        (self.bin / "vcgencmd").unlink()
        facts = self.stats({"SSH_CONNECTION": None, "SENSORSD_API": f"127.0.0.1:{self.port}"})
        self.assertEqual([f[0] for f in facts], ["version", "status", "ph", "ec", "ph cal", "ec cal", "publish", "disk"])

    def test_answers_within_a_fifth_of_a_second_when_sensorsd_does(self):
        # The fastest of five: the test machine may be busy, the script may not be slow.
        fastest = min((self.stats({"SENSORSD_API_MS": None, "SENSORSD_STATS_MS": None}), self.ms)[1] for _ in range(5))
        self.assertLess(fastest, 200)


class LogoWithStats(FakeSensorsd):
    def facts_from(self, out):
        return out[out.index("http://tank.local"):]

    def test_writes_the_word_version_and_address_from_the_logos_top_row_the_facts_under_them(self):
        r = self.pty(rows=40)
        self.assertEqual(r["status"], 0)
        # The word is in the frame's top row; the version goes one row down.
        self.assertIn(f"\x1b[1B\r\x1b[{TEXT_COL}C\x1b[38;5;245m0.2.0", r["out"])
        after = self.facts_from(r["out"])
        col = f"\r\x1b[{TEXT_COL}C"
        self.assertIn(f"\x1b[0m\r\n\r\n{col}\x1b[38;5;72mweb     \x1b[0mhttp://192.168.2.19:{self.port}\r\n", after)
        self.assertIn("\x1b[38;5;72mstatus  \x1b[0m\x1b[38;5;114msensorsd up\x1b[0m\x1b[38;5;245m · \x1b[0m\x1b[38;5;245mfor 38m\x1b[0m", after)
        self.assertIn("\x1b[38;5;72mph cal  \x1b[0m\x1b[38;5;114m3 of 3 points\x1b[0m", after)
        # Thirteen facts on rows 4 to 16 fit beside the 18-row logo: back to its corner, then below it.
        self.assertTrue(after.endswith(f"power   \x1b[0m\x1b[38;5;114mok\x1b[0m\r\x1b[16A{BELOW}"), repr(after[-80:]))

    def test_carries_on_past_the_bottom_of_the_logo_when_there_are_more_facts_than_rows(self):
        (self.share / "login-stats").write_text('#!/bin/sh\nfor i in $(seq 20); do printf "f$i\\t-:x\\n"; done\n')
        r = self.pty(rows=40)
        # Rows 4 to 23: no jump back to the logo's corner.
        self.assertTrue(r["out"].endswith(f"f20     \x1b[0mx\r\n\r\r\n\x1b[0m{SHOW_CURSOR}"), repr(r["out"][-60:]))

    def test_draws_ram_and_disk_as_bars_shaded_by_how_full_they_are(self):
        r = self.pty(cols=140)
        self.assertIn("\x1b[38;5;72mram     \x1b[0m[\x1b[38;5;29m█\x1b[38;5;114m█\x1b[38;5;240m░░░░░░░░\x1b[0m] 24% 226M/910M\r\n", r["out"])
        self.assertIn("\x1b[38;5;72mdisk    \x1b[0m[\x1b[38;5;29m█\x1b[38;5;240m░░░░░░░░░\x1b[0m] 8% 2.0G/28.6G\r\n", r["out"])
        self.files({"proc/meminfo": "MemTotal: 931840 kB\nMemAvailable: 60000 kB\n"})
        self.stub("df", 'echo h; echo "/dev/root 1000000 950000 40000 96% /"')
        low = self.pty(cols=140)["out"]
        self.assertIn("[\x1b[38;5;172m███\x1b[38;5;214m███\x1b[38;5;220m██\x1b[38;5;222m█\x1b[38;5;240m░\x1b[0m] \x1b[38;5;221m93% 851M/910M\x1b[0m", low)
        self.assertIn("[\x1b[38;5;167m███\x1b[38;5;203m███\x1b[38;5;209m███\x1b[38;5;216m█\x1b[0m] \x1b[38;5;203m96% 927M/976M\x1b[0m", low)

    def test_narrows_the_bars_to_make_room_then_leaves_them_out(self):
        def at(cols, **env):
            out = self.pty(cols=cols, env={"NO_COLOR": "1", **env})["out"]
            return [line for line in out.split("\r\n") if re.match(r"(ram|disk) ", line)]

        self.assertEqual(at(80), ["ram     [██░░░░░░░░] 24% 226M/910M", "disk    [█░░░░░░░░░] 8% 2.0G/28.6G"])
        self.assertEqual(at(30), ["ram     [█░░░░░] 24% 226M/910M", "disk    [░░░░░░] 8% 2.0G/28.6G"])
        self.assertEqual(at(24), ["ram     24% 226M/910M", "disk    8% 2.0G/28.6G"])
        self.assertEqual(at(30, LANG="C")[0], "ram     [#-----] 24% 226M/910M")

    def test_prints_the_version_sensorsd_runs_not_the_file_the_installer_left(self):
        out = self.pty()["out"]
        self.assertIn(f"\x1b[{TEXT_COL}C\x1b[38;5;245m0.2.0", out)
        self.assertNotIn("0.1.0", out)

    def test_goes_back_to_the_logos_corner_when_the_facts_fit_beside_it(self):
        shutil.rmtree(self.root)
        (self.bin / "vcgencmd").unlink()
        self.body = {"status": "ok"}
        r = self.pty(env={"SSH_CONNECTION": None, "SENSORSD_API": f"127.0.0.1:{self.port}"})
        self.assertIn("\x1b[38;5;72mstatus  \x1b[0m", r["out"])
        # status and disk: rows 4 and 5.
        self.assertTrue(r["out"].endswith(f"\r\x1b[5A{BELOW}"), repr(r["out"][-40:]))

    def test_cuts_what_does_not_fit_at_80_columns(self):
        self.body.update(publishers=2, publisher_1_name="a-long-publisher-name", publisher_2_name="another-long-name", publisher_2_state="ok", publisher_2_lag=0)
        out = self.pty()["out"]
        self.assertIn("a-long-publisher-name\x1b[0m\r\n", out)
        self.assertNotIn("another-long-name", out)
        self.assertIn("another-long-name", self.pty(cols=140)["out"])

    def test_keeps_that_a_reading_is_suspect_when_there_is_no_room_for_why(self):
        self.body.update(ec_status="suspect", ec_flag="clock_unset")
        # Room for the line up to "suspect", whatever the logo's width.
        narrow = self.pty(cols=TEXT_COL + 40)["out"]
        self.assertIn("1.41 mS/cm\x1b[0m\x1b[38;5;245m · \x1b[0m\x1b[38;5;221msuspect\x1b[0m\r\n", narrow)
        self.assertIn("suspect\x1b[0m\x1b[38;5;245m · \x1b[0m\x1b[38;5;221mclock not set\x1b[0m", self.pty(cols=140)["out"])

    def test_lists_them_plain_under_the_line_with_no_color_without_an_escape(self):
        self.body.update(clock_synchronized=False)
        r = self.pty(env={"NO_COLOR": "1"})
        self.assertNotIn("\x1b", r["out"])
        self.assertEqual(r["out"].split("\r\n"), [
            f"Water sensors 0.2.0  http://tank.local:{self.port}",
            f"web     http://192.168.2.19:{self.port}",
            "status  sensorsd up · for 38m",
            "clock   not synced · readings are marked suspect",
            "ph      6.21 · 35s ago",
            "ec      1.41 mS/cm · 34s ago",
            "ph cal  3 of 3 points · 12d ago",
            "ec cal  2 of 2 points · today",
            "publish seedypod",
            "uptime  1d 21h · load 0.10",
            "cpu     50°C",
            "ram     [██░░░░░░░░] 24% 226M/910M",
            "disk    [█░░░░░░░░░] 8% 2.0G/28.6G",
            "wifi    -52 dBm · wlan0",
            "power   ok",
            "",
        ])

    def test_keeps_to_ascii_outside_a_utf8_locale(self):
        out = self.pty(env={"LANG": "C"})["out"]
        self.assertTrue(out.isascii(), out)
        self.assertIn("status  sensorsd up, for 38m\r\n", out)
        self.assertIn("ram     [##--------] 24% 226M/910M\r\n", out)

    def test_still_opens_quickly_without_errors_when_sensorsd_is_down(self):
        self.stop()
        shutil.rmtree(self.root / "sys/fs/cgroup/system.slice/sensorsd.service")
        r = self.pty(env={"NO_COLOR": "1"})
        # The version file stands in for sensorsd's answer.
        self.assertTrue(r["out"].startswith(f"Water sensors 0.1.0  http://tank.local:{self.port}\r\nweb     http"), r["out"])
        self.assertIn("status  sensorsd down\r\nuptime ", r["out"])
        self.assertLess(r["ms"], 3000)

    def test_says_sensorsd_is_not_answering_and_shows_the_pi_when_it_is_slow(self):
        self.hang = True
        r = self.pty(env={"NO_COLOR": "1", "SENSORSD_API_MS": None, "SENSORSD_STATS_MS": None})
        self.assertIn("status  sensorsd not answering\r\nuptime  1d 21h", r["out"])
        self.assertIn("power   ok\r\n", r["out"])
        self.assertGreater(r["ms"], 550)
        self.assertLess(r["ms"], 3000)

    def test_stops_waiting_a_second_in_keeping_what_login_stats_had_said(self):
        (self.share / "login-stats").write_text('#!/bin/sh\nprintf "ph\\t-:6.21\\n"\nsleep 5\nprintf "late\\t-:never\\n"\n')
        r = self.pty(env={"NO_COLOR": "1", "SENSORSD_STATS_MS": None})
        self.assertEqual(r["out"], f"Water sensors 0.1.0  http://tank.local:{self.port}\r\nph      6.21\r\n")
        self.assertGreater(r["ms"], 900)
        self.assertLess(r["ms"], 4000)

    def test_is_left_out_with_the_rest_of_the_logo_by_sensorsd_no_logo(self):
        self.assertEqual(self.pty(env={"SENSORSD_NO_LOGO": "1"})["out"], "")
        self.assertEqual(self.requests, [])

    def test_a_login_on_a_256_colour_terminal_waits_well_under_half_a_second_for_it(self):
        # No animation there, so this is what the banner itself costs. The fastest of five.
        runs = [self.pty(env={"TERM": "xterm-256color", "SENSORSD_API_MS": None, "SENSORSD_STATS_MS": None}) for _ in range(5)]
        self.assertIn("power   ", runs[0]["out"])
        self.assertLess(min(r["ms"] for r in runs), 400)


class QuietFiles(SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


class Installer(Banner):
    """scripts/install's part, sourced for its functions with the paths moved under a scratch root."""

    def run_install(self, call, script_dir=None):
        target = self.dir / "target"
        binary = self.bin / "sensorsd"
        if not binary.exists():
            self.stub("sensorsd", 'echo "sensorsd 1.2.3"')
        # install -o root -g root needs root; everything else about it is real.
        script = f'''
            source "{REPO / "scripts" / "install"}"
            install() {{ local a=(); while [ $# -gt 0 ]; do case "$1" in -o|-g) shift 2 ;; *) a+=("$1"); shift ;; esac; done; command install "${{a[@]}}"; }}
            have_systemd() {{ return 1; }}
            SHARE="{target}/usr/local/share/sensorsd" PROFILE="{target}/etc/profile.d/sensorsd-login.sh"
            UNIT="{target}/sensorsd.service" BIN="{binary}" MODULES_CONF="{target}/modules.conf" RUN_DIR="{target}/run/sensorsd"
            TMP="{self.dir / "tmp"}" SCRIPT_DIR="{script_dir or REPO / "scripts"}" RELEASE_URL="http://127.0.0.1:9/nowhere"
            mkdir -p "$TMP"
            {call}
        '''
        r = subprocess.run(["bash", "-c", script], capture_output=True, text=True, env=self.env({"SENSORSD_LIB_ONLY": "1"}))
        return r, target

    def test_puts_the_banner_in_place_with_the_version_and_the_modes_a_login_needs(self):
        r, target = self.run_install("install_login")
        self.assertEqual((r.returncode, r.stderr), (0, ""))
        share = target / "usr/local/share/sensorsd"
        hook = target / "etc/profile.d/sensorsd-login.sh"
        for name, mode in (("login-logo", 0o755), ("login-stats", 0o755), ("logo.frames", 0o644)):
            self.assertEqual((share / name).read_bytes(), (SOURCE / name).read_bytes())
            self.assertEqual((share / name).stat().st_mode & 0o777, mode, name)
        self.assertEqual(hook.read_text(), (SOURCE / "sensorsd-login.sh").read_text())
        self.assertEqual(hook.stat().st_mode & 0o777, 0o644)
        self.assertEqual((share / "version").read_text(), "1.2.3\n")
        # The hook as shipped starts what was just installed.
        self.assertIn("/usr/local/share/sensorsd/login-logo", hook.read_text())

    def test_replaces_what_a_previous_install_left_and_drops_a_version_it_cannot_ask_for(self):
        self.assertEqual(self.run_install("install_login")[0].returncode, 0)
        self.stub("sensorsd", "exit 1")
        r, target = self.run_install("install_login")
        self.assertEqual(r.returncode, 0)
        self.assertFalse((target / "usr/local/share/sensorsd/version").exists())
        self.assertTrue((target / "usr/local/share/sensorsd/login-logo").exists())

    def test_carries_the_logo_the_generator_makes(self):
        made = subprocess.run([sys.executable, str(SOURCE / "generate.py"), "--print-installer"], capture_output=True, check=True)
        self.assertIn(made.stdout.decode("utf-8"), (REPO / "scripts" / "install").read_text())

    def output(self, call, **env):
        script = f'source "{REPO / "scripts" / "install"}"; {call}'
        # A session of its own has no terminal to ask the width of, so the banner takes 80 columns.
        r = subprocess.run(["bash", "-c", script], capture_output=True, start_new_session=True, env=self.env({"SENSORSD_LIB_ONLY": "1", "LANG": "C.UTF-8", **env}))
        # Decoded here: text mode would turn the banner's carriage returns into new lines.
        return r.stdout.decode("utf-8"), r.stderr.decode("utf-8")

    def test_draws_the_logo_and_colours_its_lines_on_a_terminal(self):
        out, err = self.output('banner "installing v1.2.3"; step one; ok two; success three; warn four', SENSORSD_COLOR="always")
        screen = {}
        play(screen, out.split("\x1b[32m✓")[0].replace("\n", "\r\x1b[1B"))
        rows = {}
        for (row, col), ch in sorted(glyphs(screen).items()):
            rows[row] = rows.get(row, "").ljust(col) + ch
        self.assertIn("▀", rows[1])
        word = next(row for row, text in rows.items() if text.endswith("Water sensors"))
        # What is being installed sits under the name, at the same column.
        self.assertEqual(rows[word + 1].index("installing v1.2.3"), rows[word].index("Water sensors"))
        self.assertIn("\x1b[36m→\x1b[0m one\n\x1b[32m✓\x1b[0m two\n\x1b[32m✓\x1b[0m \x1b[1mthree\x1b[0m\n", out)
        self.assertEqual(err, "\x1b[33m⚠ four\x1b[0m\n")

    def test_stays_plain_off_a_terminal_and_where_the_blocks_cannot_show(self):
        self.assertEqual(self.output('banner "installing v1.2.3"; step one; ok two; success three; warn four'), ("→ one\n✓ two\n✓ three\n", "⚠ four\n"))
        out, _ = self.output('banner "installing v1.2.3"', SENSORSD_COLOR="always", LANG="C", LC_ALL="C")
        self.assertEqual(out, "\x1b[1mWater sensors installing v1.2.3\x1b[0m\n\n")

    @unittest.skipUnless(shutil.which("curl"), "curl isn't installed")
    def test_takes_the_files_from_the_release_when_there_is_no_clone_beside_it(self):
        # What curl | sudo bash does: a web server stands in for the release.
        release = self.dir / "release"
        release.mkdir()
        for name in ("login-logo", "login-stats", "logo.frames", "sensorsd-login.sh"):
            shutil.copy(SOURCE / name, release / name)
        handler = lambda *args: QuietFiles(*args, directory=str(release))
        server = ThreadingHTTPServer(("127.0.0.1", 0), handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        r, target = self.run_install(f'RELEASE_URL="http://127.0.0.1:{server.server_address[1]}"; install_login', script_dir=self.dir / "elsewhere")
        self.assertEqual((r.returncode, r.stderr), (0, ""))
        share = target / "usr/local/share/sensorsd"
        self.assertEqual((share / "logo.frames").read_bytes(), FRAMES_FILE.read_bytes())
        self.assertEqual((share / "login-stats").stat().st_mode & 0o777, 0o755)
        self.assertTrue((target / "etc/profile.d/sensorsd-login.sh").exists())

    def test_fails_without_touching_anything_when_the_files_cannot_be_had(self):
        # No clone beside the script, and a release that can't be reached.
        r, target = self.run_install("install_login", script_dir=self.dir / "elsewhere")
        self.assertNotEqual(r.returncode, 0)
        self.assertFalse(target.exists())

    def test_uninstall_removes_the_banner(self):
        r, target = self.run_install('install_login && mkdir -p "$RUN_DIR" && touch "$RUN_DIR/listen" && uninstall')
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(os.listdir(target / "usr/local/share"), [])
        self.assertEqual(os.listdir(target / "etc/profile.d"), [])
        self.assertEqual(os.listdir(target / "run"), [])


if __name__ == "__main__":
    unittest.main()
