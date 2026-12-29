#!/usr/bin/env bash
# Draws the window pictures of the README again (docs/images/*.png) in every theme, without a screen and with made-up data.
set -euo pipefail
cd "$(dirname "$0")/.."
SCREENSHOTS="$(mktemp -d)"
export SCREENSHOTS
trap 'rm -rf "$SCREENSHOTS"' EXIT
cargo test screenshots -- --ignored
python3 - "$SCREENSHOTS" docs/images <<'PY'
import pathlib, sys
from PIL import Image
for file in pathlib.Path(sys.argv[1]).glob("*.ppm"):
    Image.open(file).save(pathlib.Path(sys.argv[2], file.stem + ".png"), optimize=True)
PY
