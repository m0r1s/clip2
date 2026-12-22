"""Make the pictures of the README from the real windows.
1. Put sample clips in a folder, one folder for each game.
2. OPENCLIP_SHOTS=<shots> OPENCLIP_TEST_CLIPS=<clips> cargo test showcase -- --ignored
3. python docs/readme/make.py <shots> [film]
With "film" it makes only demo.avif and demo.webp. That needs ffmpeg and some minutes."""
import subprocess, sys
from pathlib import Path
from PIL import Image, ImageChops, ImageDraw

here = Path(__file__).parent
shots = Path(sys.argv[1])
load = lambda name: Image.open(shots / name).convert("RGBA")

def rounded(img, rad):
    m = Image.new("L", (img.width * 4, img.height * 4))
    ImageDraw.Draw(m).rounded_rectangle((0, 0, m.width - 1, m.height - 1), rad * 4, fill=255)
    img = img.copy()
    img.putalpha(ImageChops.multiply(img.getchannel("A"), m.resize(img.size, Image.LANCZOS)))
    return img

def save(img, name, quality=90):
    img.save(here / name, quality=quality, method=6)
    print(name, img.size, (here / name).stat().st_size // 1000, "KB")

if sys.argv[2:] != ["film"]:
    # The windows, as they are.
    for name in ["library", "editor", "viewer", "settings"]:
        img = load(name + ".png")
        img = img.resize((1600, round(img.height * 1600 / img.width)), Image.LANCZOS)
        save(rounded(img, 14), name + ".webp")

    save(Image.open(here.parent.parent / "assets/logo.png").convert("RGBA").resize((168, 168), Image.LANCZOS), "logo.webp", 95)

    # Only the popup, only the menus.
    save(load("saved.png"), "popup.webp", 95)
    save(load("tray.png"), "tray.webp", 95)
    save(load("sounds.png"), "sounds.webp", 95)
    sys.exit()

# The film. The mouse pointers have the shape and size of those in Windows.
# The mouse has the numbers of a window 1120 wide.
W, SMALL, K, Z = 1680, 960, 1680 / 1120, 8
P = K * 1.1
def pointer(points, spot):
    img = Image.new("RGBA", (26 * Z, 26 * Z))
    d = ImageDraw.Draw(img)
    p = [((x + 2) * Z, (y + 2) * Z) for x, y in points]
    d.polygon(p, fill=(255, 255, 255, 255))
    d.line(p + p[:2], fill=(0, 0, 0, 255), width=Z, joint="curve")
    return img, (spot[0] + 2, spot[1] + 2)

double = [(0, 4.5), (4.5, 0), (4.5, 3), (15.5, 3), (15.5, 0), (20, 4.5), (15.5, 9), (15.5, 6), (4.5, 6), (4.5, 9)]
pointers = {
    "arrow": pointer([(0, 0), (0, 16.5), (3.8, 13), (6.3, 18.8), (8.7, 17.8), (6.2, 12.1), (11.6, 12.1)], (0, 0)),
    "we": pointer(double, (10, 4.5)),
    "ns": pointer([(y, x) for x, y in double], (4.5, 10)),
}
lines = (shots / "film/mouse.txt").read_text().splitlines()

def frame(i):
    x, y, kind = lines[i].split()
    f = load(f"film/{i:04}.png")
    assert f.width == W
    img, spot = pointers[kind]
    # Between two pixels too, so a slow move is smooth.
    x, y, s = float(x) * K - spot[0] * P, float(y) * K - spot[1] * P, Z / P
    ox, oy, n = int(x // 1), int(y // 1), 48
    big = img.transform((n * 4, n * 4), Image.AFFINE, (s / 4, 0, -(x - ox) * s, 0, s / 4, -(y - oy) * s), Image.BICUBIC)
    f.alpha_composite(big.resize((n, n), Image.BOX), (max(ox, 0), max(oy, 0)))
    return f.convert("RGB")

# The balls in "Save clip" need 28 pictures for a quarter turn, everything else rests at the end.
first = frame(0)
print("the film", "loops" if not ImageChops.difference(first, frame(len(lines) - 28)).getbbox() else "DOES NOT LOOP")
colour = ["-color_primaries", "bt709", "-color_trc", "iec61966-2-1", "-colorspace", "bt709", "-color_range", "pc"]
ff = subprocess.Popen(["ffmpeg", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", f"{first.width}x{first.height}", "-r", "30", "-i", "-",
    "-vf", "scale=out_color_matrix=bt709:out_range=pc:flags=accurate_rnd+full_chroma_int,format=yuv420p", *colour,
    "-c:v", "libsvtav1", "-preset", "4", "-crf", "30", "-svtav1-params", "lp=4:tune=0", "-loop", "0", str(here / "demo.avif")], stdin=subprocess.PIPE)
small = []
for i in range(len(lines)):
    f = frame(i)
    ff.stdin.write(f.tobytes())
    small.append(f.resize((SMALL, round(f.height * SMALL / W)), Image.LANCZOS))
ff.stdin.close()
assert ff.wait() == 0
print("demo.avif", len(lines), (here / "demo.avif").stat().st_size // 1000, "KB")
# For browsers without AVIF. 33, 33, 34 ms: 30 pictures per second.
times = [34 if i % 3 == 2 else 33 for i in range(len(small))]
small[0].save(here / "demo.webp", save_all=True, append_images=small[1:], duration=times, loop=0, quality=36, method=4)
print("demo.webp", (here / "demo.webp").stat().st_size // 1000, "KB")
