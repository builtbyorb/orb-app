#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build --locked --release --bin orb

bin="$HOME/.local/bin"
share="${XDG_DATA_HOME:-$HOME/.local/share}"
icons="$share/icons/hicolor/192x192/apps"
applications="$share/applications"
mkdir -p "$bin" "$icons" "$applications"

staged=$(mktemp "$bin/.orb.XXXXXX")
trap 'unlink "$staged" 2>/dev/null || true' EXIT
install -m 755 target/release/orb "$staged"
mv -f "$staged" "$bin/orb"
install -m 644 android/res/mipmap-xxxhdpi/ic_launcher.png "$icons/orb.png"

python3 - "$bin/orb" "$applications/orb.desktop" <<'PY'
import sys
from pathlib import Path
from tempfile import NamedTemporaryFile

exe, path = sys.argv[1], Path(sys.argv[2])
argument = "".join("\\" + c if c in '\\"$`' else c for c in exe).replace("%", "%%")
argument = argument.replace("\\", "\\\\")
with NamedTemporaryFile("w", dir=path.parent, delete=False) as launcher:
    launcher.write(
        "[Desktop Entry]\n"
        "Type=Application\n"
        "Name=Orb\n"
        "Comment=Projects, Codex chats, and remote desktops\n"
        f'Exec="{argument}"\n'
        "Icon=orb\n"
        "Terminal=false\n"
        "Categories=Development;\n"
    )
    staged = Path(launcher.name)
staged.chmod(0o644)
staged.replace(path)
PY

printf 'Installed Orb at %s and added it to the app menu.\n' "$bin/orb"
