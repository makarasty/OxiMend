"""Makes the pictures and clips of README.md from the frames that the test "readme" of mend-app writes.

    OXIMEND_README=<frames> cargo test --locked -p mend-app --bin OxiMend -- readme
    python docs/readme/clips.py <frames>

Needs Pillow. The test draws the window; this adds its rounded edge and the pointer.
"""

import sys
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw

SCALE = 2
RADIUS = 8 * SCALE
# "line" and "accent.text" of crates/app/ui/theme.slint.
EDGE = {"light": "#C9C3B7", "dark": "#4A4A4A"}
PRESS = {"light": (43, 92, 158, 90), "dark": (143, 184, 236, 110)}
ARROW = [(0, 0), (0, 17), (4, 13.2), (6.7, 19.4), (9.6, 18.2), (7, 12.1), (12.2, 12)]


def pointer():
    """The arrow at 4 times the pixels, made smaller for smooth edges. Its tip is at (2, 2) of the page."""
    many = 4 * SCALE
    big = Image.new("RGBA", (18 * many, 25 * many))
    points = [((x * 1.15 + 2) * many, (y * 1.15 + 2) * many) for x, y in ARROW]
    draw = ImageDraw.Draw(big)
    draw.polygon(points, fill="white")
    draw.line([*points, points[0], points[1]], fill="#1C1B19", width=int(1.3 * many), joint="curve")
    return big.resize((18 * SCALE, 25 * SCALE), Image.LANCZOS)


def ring(color):
    side = 36 * SCALE
    big = Image.new("RGBA", (side * 4, side * 4))
    ImageDraw.Draw(big).ellipse((4, 4, side * 4 - 5, side * 4 - 5), fill=color)
    return big.resize((side, side), Image.LANCZOS)


def edge(size):
    """Where the window is, and where its edge is."""
    big = Image.new("L", (size[0] * 4, size[1] * 4))
    box = (0, 0, size[0] * 4 - 1, size[1] * 4 - 1)
    ImageDraw.Draw(big).rounded_rectangle(box, RADIUS * 4, fill=255)
    inside = big.resize(size, Image.LANCZOS)
    line = Image.new("L", big.size)
    ImageDraw.Draw(line).rounded_rectangle(box, RADIUS * 4, outline=255, width=SCALE * 4)
    return inside, line.resize(size, Image.LANCZOS)


def frames(folder):
    theme = folder.suffix[1:]
    arrow, press = pointer(), ring(PRESS[theme])
    rows = [line.split() for line in (folder / "frames.txt").read_text().splitlines()]
    moves = len(rows) > 1
    inside = line = None
    for number, time, x, y, down in rows:
        picture = Image.open(folder / f"{number}.png").convert("RGBA")
        if inside is None:
            inside, line = edge(picture.size)
        if moves:
            at = (round(float(x) * SCALE), round(float(y) * SCALE))
            if down == "1":
                picture.alpha_composite(press, (at[0] - press.width // 2, at[1] - press.height // 2))
            picture.alpha_composite(arrow, (at[0] - 2 * SCALE, at[1] - 2 * SCALE))
        picture.paste(EDGE[theme], (0, 0), line)
        picture.putalpha(inside)
        yield picture, int(time)


def main():
    out = Path(__file__).parent
    for folder in sorted(path for path in Path(sys.argv[1]).iterdir() if path.is_dir()):
        shown, times = [], []
        for picture, time in frames(folder):
            if shown and not ImageChops.difference(shown[-1], picture).getbbox(alpha_only=False):
                times[-1] += time
            else:
                shown.append(picture)
                times.append(time)
        file = out / f"{folder.name}.webp"
        options = {"lossless": True, "quality": 100, "method": 6, "exact": False}
        if len(shown) == 1:
            shown[0].save(file, **options)
        else:
            # One whole picture at the start is enough: nobody jumps into the middle of a clip.
            shown[0].save(file, save_all=True, append_images=shown[1:], duration=times, loop=0,
                          minimize_size=False, kmin=9998, kmax=9999, **options)
        print(f"{file.name}: {len(shown)} frames, {sum(times) / 1000} s, {file.stat().st_size // 1024} KB")


main()
