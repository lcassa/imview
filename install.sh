#!/bin/sh
# Compila, instala em ~/.local e registra o imview como visualizador padrão de imagens.
set -e
cd "$(dirname "$0")"
cargo build --release
install -Dm755 target/release/imview "$HOME/.local/bin/imview"
mkdir -p "$HOME/.local/share/applications"
sed "s|^Exec=imview|Exec=$HOME/.local/bin/imview|" imview.desktop > "$HOME/.local/share/applications/imview.desktop"
update-desktop-database "$HOME/.local/share/applications" 2>/dev/null || true
xdg-mime default imview.desktop image/jpeg image/png image/gif image/webp image/bmp image/tiff image/svg+xml
echo "instalado: $HOME/.local/bin/imview"
