# Still-image fixtures

Two stills of one picture: 640x480, every pixel sRGB (230, 40, 20). They
were made on 2026-10-17 on macOS 27 with `sips` from a PNG Python wrote
with nothing but `zlib` and `struct` (no colour profile, 8 bits a channel):

```python
import struct, zlib
w, h, rgb = 640, 480, (230, 40, 20)
raw = b"".join(b"\0" + bytes(rgb) * w for _ in range(h))
def chunk(kind, data):
    return (struct.pack(">I", len(data)) + kind + data
            + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF))
open("solid.png", "wb").write(
    b"\x89PNG\r\n\x1a\n"
    + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
    + chunk(b"IDAT", zlib.compress(raw, 9))
    + chunk(b"IEND", b""))
```

- `solid.heic`: `sips -s format heic solid.png --out solid.heic` (HEVC,
  brands `heic mif1`).
- `solid.avif`: `sips -s format avif solid.png --out solid.avif` (AV1,
  brands `avif mif1`).
- `grid.heic`: the same colour at 1024x768, from the same script with
  `w, h = 1024, 768`, by `sips -s format heic`, which stores a still that size
  as a grid of tiles (`ffprobe -show_entries stream_group=type` says
  `Tile Grid`), as cameras store their photos.

The colour is far from grey on every channel, so a decoder that left it in
video range, or swapped its channels, would move it well past the few
levels lossy coding does.

## Primary image and display transform

`primary.heic` and `oriented-grid.heic` contain a 64x64 gray image followed
by a 128x64 image with red and green upper quadrants and blue and yellow
lower quadrants. The second image is primary. After a clockwise quarter
turn and horizontal reflection it measures 64x128, with red and blue above
green and yellow.

Both files were encoded with libheif 1.23.7 from RGB PNGs at quality 90:

```sh
heif-enc -q 90 --rotate-cw 90 --flip-h gray.png corners.png -o primary.heic
heif-enc -q 90 --cut-tiles 64 --rotate-cw 90 --flip-h gray.png corners.png -o oriented-grid.heic
```

Set the version-zero `pitm` box's 16-bit item ID to 2 in the first file
and 3 in the second. FFprobe reports stream 1 and grid 1 as their respective
defaults. The primary grid contains two side-by-side tiles.

## Single-tile grids

`single-tile.heic` contains a 64x64 tile with red and green quadrants above
blue and yellow. The tile fills the grid. `cropped-single-tile.heic` uses
the 128x64 quadrant image above inside a 128x128 tile. Its grid crops the
padding and applies the clockwise quarter turn and horizontal reflection.

```sh
heif-enc -q 90 --cut-tiles 64 square-corners.png -o single-tile.heic
heif-enc -q 90 --cut-tiles 128 --rotate-cw 90 --flip-h corners.png -o cropped-single-tile.heic
```

Both files were encoded with libheif 1.23.7. `single-tile.ffprobe.txt`
records FFprobe 9.1's flat output for the full-frame fixture with
`-select_streams g:0` and the decoder's single-tile field selection.
