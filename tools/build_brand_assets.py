#!/usr/bin/env python3
"""Build STULink icon assets from the supplied square artwork `logo.png`.

Requirements: Python 3 with Pillow and NumPy (only needed when regenerating
branding; the desktop app itself has no Python or runtime image dependency).

Outputs:
  assets/stulink.ico              multi-size app icon embedded into the exe by build.rs
  assets/stulink-mark-96.bgra     premultiplied BGRA for the in-app header mark
  docs/stulink-icon.png           256 px transparent preview used in documentation

The artwork is RGBA but has an opaque white surround. Only near-white pixels
connected to the canvas border are removed; the white chain-link glyph is
enclosed by the blue tile, so flood-fill exterior matting keeps it intact.
"""

from pathlib import Path
from PIL import Image, ImageDraw
import numpy as np

ROOT = Path(__file__).resolve().parent.parent
SOURCE = ROOT / "logo.png"
ICO_SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]


def cut_out_tile(src: Image.Image) -> Image.Image:
    rgba = np.array(src.convert("RGBA"))
    rgb = rgba[:, :, :3].astype(np.int16)
    lo = rgb.min(axis=2)
    hi = rgb.max(axis=2)
    # Bright, low-chroma pixels are candidates for the white surround. A wide
    # tolerance also catches the soft neutral fringe around the rounded tile.
    near_white = ((lo >= 225) & ((hi - lo) <= 35)).astype(np.uint8) * 255
    mask = Image.fromarray(near_white, "L").copy()
    h, w = near_white.shape
    for seed in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)]:
        if mask.getpixel(seed) == 255:
            ImageDraw.floodfill(mask, seed, 128)
    outside = np.array(mask) == 128
    rgba[outside, 3] = 0
    # Clear hidden colour as well so any straight-alpha consumer cannot leak
    # the old white surround when it resamples the image.
    rgba[outside, :3] = 0
    tile = Image.fromarray(rgba, "RGBA")
    bbox = tile.getbbox()
    if bbox is None:
        raise SystemExit("logo.png contains no opaque artwork")
    cropped = tile.crop(bbox)
    # Keep the artwork square without stretching if matte trimming differs by
    # a few pixels per side.
    side = max(cropped.size)
    square = Image.new("RGBA", (side, side), (0, 0, 0, 0))
    square.paste(cropped, ((side - cropped.width) // 2, (side - cropped.height) // 2))
    return square


def main() -> None:
    artwork = cut_out_tile(Image.open(SOURCE))
    assets = ROOT / "assets"
    docs = ROOT / "docs"
    assets.mkdir(exist_ok=True)
    docs.mkdir(exist_ok=True)

    # Pillow writes PNG-compressed frames for large sizes and 32-bit DIB
    # frames for small ones; build.rs copies whichever payload each frame uses.
    artwork.save(assets / "stulink.ico", format="ICO", sizes=[(s, s) for s in ICO_SIZES])
    artwork.resize((256, 256), Image.Resampling.LANCZOS).save(docs / "stulink-icon.png", optimize=True)

    # Header mark: AlphaBlend needs top-down 32-bit BGRA with premultiplied
    # alpha. 96 px stays crisp for a 36 dip header mark through 250% scaling.
    size = 96
    scaled = np.asarray(artwork.resize((size, size), Image.Resampling.LANCZOS)).astype(np.float32)
    alpha = scaled[:, :, 3] / 255.0
    premult = np.zeros((size, size, 4), dtype=np.uint8)
    premult[:, :, 0] = np.rint(scaled[:, :, 2] * alpha).astype(np.uint8)  # blue
    premult[:, :, 1] = np.rint(scaled[:, :, 1] * alpha).astype(np.uint8)  # green
    premult[:, :, 2] = np.rint(scaled[:, :, 0] * alpha).astype(np.uint8)  # red
    premult[:, :, 3] = scaled[:, :, 3].astype(np.uint8)
    (assets / "stulink-mark-96.bgra").write_bytes(premult.tobytes())
    print(f"artwork {artwork.size} -> {assets / 'stulink.ico'} ({ICO_SIZES}), header mark {size}x{size}")


if __name__ == "__main__":
    main()
