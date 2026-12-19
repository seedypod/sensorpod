#!/usr/bin/env python3
"""Pre-renders the SSH login logo into logo.frames, so the Pi only has to printf
it. Output is deterministic: same artwork and rasteriser, same bytes.

    scripts/login-logo/generate.py              # from the page's logo, crates/sensorsd/assets/logo.png
    scripts/login-logo/generate.py <logo.svg>   # from an 8-bit RGBA PNG, or any SVG
    scripts/login-logo/generate.py --print      # to stdout, logo.frames untouched
    scripts/login-logo/generate.py --print-installer   # the installer's block, to stdout

An SVG is drawn by rsvg-convert (apt install librsvg2-bin, brew install librsvg).
The artwork is trimmed to what it draws and scaled to ROWS terminal rows; nothing
else here knows what it is a picture of.

It also writes the still logo into scripts/install, between its logo markers:
the installer runs before anything is unpacked, so it carries its own copy.

logo.frames has one record per line, each a run of raw terminal bytes that
starts and ends at the logo's top-left corner:
  1  rows, column and row of the text beside the logo, seconds per frame
  2  final frame, truecolor
  3  final frame, 256 colours
  4+ the animation, each line only the cells that changed since the last
"""
import struct
import subprocess
import sys
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
# The page's logo slot: one file is the logo everywhere.
ART = HERE.parents[1] / "crates" / "sensorsd" / "assets" / "logo.png"
OUT = HERE / "logo.frames"
INSTALLER = HERE.parent / "install"
INSTALLER_MARKS = ("# >>> logo: scripts/login-logo/generate.py writes this block\n", "# <<< logo\n")

# Two pixels per cell, so a pixel is square. The login screen lists the box's
# facts under the word: 18 rows hold the fourteen it usually has.
ROWS = 18
HEIGHT = ROWS * 2
MAX_WIDTH = 40
# The SVG is drawn this many times larger, then box-filtered down.
OVERSAMPLE = 16
INDENT = 2
GAP = 3
TEXT_ROW = 0
# The installer prints one line under the word, so there the pair sits midway.
INSTALLER_TEXT_ROW = ROWS // 2 - 1
WORD = "Water sensors"

# The mark fills from the bottom like a tank, a sheen crosses it, and the word
# is written letter by letter. Under half a second: every truecolor login waits
# for it.
FRAMES = 12
FRAME_SECONDS = 0.035
FILL_FRAMES = 7
WORD_START = 1
SHEEN_FRAMES = (6, 12)

WHITE = (255, 255, 255)
SHEEN = (225, 245, 255)
SURFACE = (190, 230, 250)
WORD_FROM = (151, 190, 142)
WORD_TO = (109, 179, 227)


def mix(a, b, t):
    return tuple(v + (w - v) * t for v, w in zip(a, b))


def clamp(v, lo=0.0, hi=1.0):
    return min(hi, max(lo, v))


def rgb(colour):
    return tuple(int(v + 0.5) for v in colour)


def decode_png(data):
    """Decodes an 8-bit non-interlaced RGBA PNG, which is what rsvg-convert writes."""
    if data[1:4] != b"PNG":
        raise SystemExit("not a PNG: give an SVG, or an 8-bit RGBA PNG")
    idat = []
    width = height = 0
    at = 8
    while at < len(data):
        size, kind = struct.unpack(">I4s", data[at:at + 8])
        chunk = data[at + 8:at + 8 + size]
        at += size + 12
        if kind == b"IDAT":
            idat.append(chunk)
        elif kind == b"IHDR":
            width, height, depth, colour, _, _, interlace = struct.unpack(">IIBBBBB", chunk)
            if (depth, colour, interlace) != (8, 6, 0):
                raise SystemExit("the PNG isn't 8-bit non-interlaced RGBA")
    raw = zlib.decompress(b"".join(idat))
    stride = width * 4
    rgba = bytearray(stride * height)
    for y in range(height):
        kind = raw[y * (stride + 1)]
        line = raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)]
        row = y * stride
        for i in range(stride):
            left = rgba[row + i - 4] if i >= 4 else 0
            up = rgba[row - stride + i] if y else 0
            up_left = rgba[row - stride + i - 4] if y and i >= 4 else 0
            if kind == 0:
                predicted = 0
            elif kind == 1:
                predicted = left
            elif kind == 2:
                predicted = up
            elif kind == 3:
                predicted = (left + up) >> 1
            else:
                p = left + up - up_left
                a, b, c = abs(p - left), abs(p - up), abs(p - up_left)
                predicted = left if a <= b and a <= c else up if b <= c else up_left
            rgba[row + i] = (line[i] + predicted) & 255
    return width, height, rgba


def rasterise(art):
    art = Path(art)
    data = art.read_bytes()
    if data[1:4] == b"PNG":
        return decode_png(data)
    size = str(HEIGHT * OVERSAMPLE)
    try:
        drawn = subprocess.run(
            ["rsvg-convert", "--keep-aspect-ratio", "--width", size, "--height", size, "--format", "png", str(art)],
            check=True, capture_output=True,
        )
    except FileNotFoundError:
        raise SystemExit("rsvg-convert isn't installed: apt install librsvg2-bin, or brew install librsvg") from None
    except subprocess.CalledProcessError as e:
        raise SystemExit(f"rsvg-convert couldn't draw {art}: {e.stderr.decode().strip()}") from None
    return decode_png(drawn.stdout)


def sample(image):
    """Trims the artwork to what it draws and scales it down to HEIGHT pixels
    (less if that would be wider than MAX_WIDTH). A pixel is on or off: the
    terminal has its own background, so there's nothing to blend into. And it
    takes the colour most of it is, not the average: where two flat colours
    meet, a blend of them is a third colour the artwork doesn't have, and in
    256 colours it lands on a hue of its own.
    Returns the width and the pixels, each (r, g, b) or None."""
    width, height, rgba = image
    drawn = [(x, y) for y in range(height) for x in range(width) if rgba[(y * width + x) * 4 + 3] >= 128]
    if not drawn:
        raise SystemExit("the artwork is empty")
    x0, x1 = min(x for x, _ in drawn), max(x for x, _ in drawn) + 1
    y0, y1 = min(y for _, y in drawn), max(y for _, y in drawn) + 1
    cell = max((y1 - y0) / HEIGHT, (x1 - x0) / MAX_WIDTH)
    out_w = max(1, min(MAX_WIDTH, round((x1 - x0) / cell)))
    out_h = max(1, min(HEIGHT, round((y1 - y0) / cell)))
    # Centred on the artwork, and sat on the bottom row.
    left = (x0 + x1) / 2 - out_w * cell / 2
    top = y1 - out_h * cell
    pixels = [None] * (out_w * HEIGHT)
    for j in range(out_h):
        for i in range(out_w):
            px, py = left + i * cell, top + j * cell
            # Colours a sixteenth of the range apart count as one.
            shades = {}
            alpha = 0.0
            for y in range(max(0, int(py)), min(height, int(py + cell) + 1)):
                for x in range(max(0, int(px)), min(width, int(px + cell) + 1)):
                    area = (min(x + 1, px + cell) - max(x, px)) * (min(y + 1, py + cell) - max(y, py))
                    at = (y * width + x) * 4
                    a = rgba[at + 3] / 255 * area
                    if area <= 0 or a <= 0:
                        continue
                    shade = shades.setdefault((rgba[at] >> 4, rgba[at + 1] >> 4, rgba[at + 2] >> 4), [0.0, 0.0, 0.0, 0.0])
                    for c in range(3):
                        shade[c] += rgba[at + c] * a
                    shade[3] += a
                    alpha += a
            if alpha / cell ** 2 >= 0.5:
                most = max(shades.values(), key=lambda shade: shade[3])
                pixels[(HEIGHT - out_h + j) * out_w + i] = tuple(v / most[3] for v in most[:3])
    return out_w, pixels


def render_pixels(width, pixels, f):
    """The logo's pixels at frame f."""
    out = [None] * len(pixels)
    front = HEIGHT - HEIGHT * clamp((f + 1) / FILL_FRAMES)
    for y in range(HEIGHT):
        if y < front:
            continue
        for x in range(width):
            colour = pixels[y * width + x]
            if colour:
                # The surface of the water, two pixels deep.
                out[y * width + x] = mix(colour, SURFACE, clamp(1 - (y - front) / 2) * 0.8) if front > 0 else colour
    if SHEEN_FRAMES[0] <= f < SHEEN_FRAMES[1]:
        reach = width + HEIGHT * 0.8 + 14
        at = -7 + reach * (f - SHEEN_FRAMES[0]) / (SHEEN_FRAMES[1] - SHEEN_FRAMES[0] - 1)
        for y in range(HEIGHT):
            for x in range(width):
                colour = out[y * width + x]
                band = 1 - abs(x + (HEIGHT - y) * 0.8 - at) / 7
                if colour and band > 0:
                    out[y * width + x] = mix(colour, SHEEN, band ** 1.5 * 0.6)
    return out


def word_colours(f):
    """The word beside the logo, letter by letter, then held at its gradient."""
    colours = []
    for i in range(len(WORD)):
        shown = f - WORD_START - i * 0.5
        if shown < 0:
            colours.append(None)
        else:
            colours.append(mix(mix(WORD_FROM, WORD_TO, i / (len(WORD) - 1)), WHITE, clamp(1 - shown / 4) * 0.8))
    return colours


def to_cells(width, pixels, word, text_row=TEXT_ROW):
    """Folds half-block pixels and the word into one grid of terminal cells."""
    text_col = INDENT + width + GAP
    grid = [[{"ch": " ", "fg": None, "bg": None, "bold": False} for _ in range(text_col + len(WORD))] for _ in range(ROWS)]
    for row in range(ROWS):
        for x in range(width):
            top = pixels[row * 2 * width + x]
            bottom = pixels[(row * 2 + 1) * width + x]
            cell = grid[row][INDENT + x]
            if top and bottom:
                if rgb(top) == rgb(bottom):
                    cell.update(ch="█", fg=top)
                else:
                    cell.update(ch="▀", fg=top, bg=bottom)
            elif top:
                cell.update(ch="▀", fg=top)
            elif bottom:
                cell.update(ch="▄", fg=bottom)
    for i, fg in enumerate(word):
        if fg and WORD[i] != " ":
            grid[text_row][text_col + i].update(ch=WORD[i], fg=fg, bold=True)
    return grid


def truecolor(colour):
    return "2;" + ";".join(str(v) for v in rgb(colour))


def palette256(colour):
    """Nearest xterm-256 entry: the 6x6x6 cube or the grey ramp."""
    levels = (0, 95, 135, 175, 215, 255)
    cube = [min(range(6), key=lambda i: abs(levels[i] - v)) for v in colour]
    cube_rgb = [levels[i] for i in cube]
    step = int(clamp(round(sum(colour) / 3 / 10 - 0.8), 0, 23))
    grey = 8 + step * 10
    distance = lambda a, b: sum((v - w) ** 2 for v, w in zip(a, b))
    if distance(colour, (grey, grey, grey)) < distance(colour, cube_rgb):
        return f"5;{232 + step}"
    return f"5;{16 + cube[0] * 36 + cube[1] * 6 + cube[2]}"


def encode(grid, prev, colour):
    """Writes `grid` to a terminal that already shows `prev` (None repaints every
    cell, blanks included), leaving the cursor where it started."""
    def code(cell):
        return (cell["fg"] and colour(cell["fg"]), cell["bg"] and colour(cell["bg"]), cell["bold"], cell["ch"])

    out = []
    row = col = 0
    pen = (None, None, False)
    for r, cells in enumerate(grid):
        for c, cell in enumerate(cells):
            fg, bg, bold, ch = code(cell)
            if prev and (fg, bg, bold, ch) == code(prev[r][c]):
                continue
            if r > row:
                out.append(f"\x1b[{r - row}B")
            if c > col:
                out.append(f"\x1b[{c - col}C")
            if c < col:
                out.append(f"\x1b[{col - c}D")
            sgr = []
            if bold != pen[2]:
                sgr.append("1" if bold else "22")
            if fg != pen[0] and ch != " ":
                sgr.append(f"38;{fg}" if fg else "39")
            if bg != pen[1]:
                sgr.append(f"48;{bg}" if bg else "49")
            if sgr:
                out.append(f"\x1b[{';'.join(sgr)}m")
            pen = (pen[0] if ch == " " else fg, bg, bold)
            out.append(ch)
            row, col = r, c + 1
    if pen != (None, None, False):
        out.append("\x1b[0m")
    if row:
        out.append(f"\x1b[{row}A")
    if col:
        out.append("\r")
    return "".join(out)


def encode_row(cells, colour):
    """One row as printf %b text, so the installer stays readable ASCII but for the blocks."""
    while cells and cells[-1]["ch"] == " " and not cells[-1]["bg"]:
        cells = cells[:-1]
    out = []
    pen = (None, None, False)
    for cell in cells:
        fg, bg, bold, ch = cell["fg"] and colour(cell["fg"]), cell["bg"] and colour(cell["bg"]), cell["bold"], cell["ch"]
        sgr = []
        if bold != pen[2]:
            sgr.append("1" if bold else "22")
        if fg != pen[0] and ch != " ":
            sgr.append(f"38;{fg}" if fg else "39")
        if bg != pen[1]:
            sgr.append(f"48;{bg}" if bg else "49")
        if sgr:
            out.append(f"\\e[{';'.join(sgr)}m")
        pen = (pen[0] if ch == " " else fg, bg, bold)
        out.append(ch)
    if pen != (None, None, False):
        out.append("\\e[0m")
    return "".join(out)


def installer_block(art=ART):
    """The final frame for scripts/install. 256 colours: an installer can't ask
    the terminal what it shows, and every terminal that has colour has these."""
    width, pixels = sample(rasterise(art))
    grid = to_cells(width, pixels, word_colours(FRAMES + 16), INSTALLER_TEXT_ROW)
    text_col = INDENT + width + GAP
    return "\n".join([
        f"UI_LOGO_COLS={text_col + len(WORD)}",
        f"UI_LOGO_COL={text_col}",
        f"UI_LOGO_ROW={INSTALLER_TEXT_ROW}",
        "UI_LOGO=(",
        *(f"'{encode_row(row, palette256)}'" for row in grid),
        ")",
    ]) + "\n"


def with_block(script, block):
    start, end = INSTALLER_MARKS
    if script.count(start) != 1 or script.count(end) != 1:
        raise SystemExit("scripts/install has lost its logo markers")
    return script[:script.index(start) + len(start)] + block + script[script.index(end):]


def generate(art=ART):
    width, pixels = sample(rasterise(art))
    final = to_cells(width, pixels, word_colours(FRAMES + 16))
    lines = [
        f"{ROWS} {INDENT + width + GAP} {TEXT_ROW} {FRAME_SECONDS}",
        encode(final, None, truecolor),
        encode(final, None, palette256),
    ]
    prev = to_cells(width, [None] * len(pixels), word_colours(-1))
    for f in range(FRAMES):
        grid = to_cells(width, render_pixels(width, pixels, f), word_colours(f))
        lines.append(encode(grid, prev, truecolor))
        prev = grid
    return "\n".join(lines) + "\n"


if __name__ == "__main__":
    args = [a for a in sys.argv[1:] if not a.startswith("--print")]
    if "--print-installer" in sys.argv[1:]:
        sys.stdout.buffer.write(installer_block(args[0] if args else ART).encode("utf-8"))
        sys.exit()
    data = generate(args[0] if args else ART)
    if "--print" in sys.argv[1:]:
        sys.stdout.buffer.write(data.encode("utf-8"))
    else:
        INSTALLER.write_text(with_block(INSTALLER.read_text(), installer_block(args[0] if args else ART)))
        OUT.write_bytes(data.encode("utf-8"))
        print(f"logo.frames: {FRAMES} frames, {len(data)} characters")
