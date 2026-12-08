<p align="center">
  <img src="docs/img/logo.svg" alt="imview" width="360">
</p>

# imview

Visualizador de imagens minimalista para Linux/Wayland: nativo (sem toolkit), renderizado na GPU
(OpenGL ES 3 via EGL) e focado em desempenho. A interface se inspira no Loupe (GNOME) e no
Preview (Apple): a imagem ocupa a janela inteira e os controles flutuam sobre ela e somem
quando não estão em uso.

![Visualização](docs/img/viewer.png)

| Painel de informações | Edição |
|---|---|
| ![Informações](docs/img/info.png) | ![Edição](docs/img/edit.png) |

## Funcionalidades

- **Navegação**: pela pasta inteira (abrindo um arquivo) ou **só entre os arquivos selecionados**
  (abrindo vários de uma vez no gerenciador de arquivos, pelo Ctrl+O ou arrastando para a janela).
  Ordena por nome (ordem natural), data ou tamanho.
- **Zoom e pan** na GPU: ajustar à janela, 100%, roda do mouse no ponteiro, pinça no touchpad,
  arrastar. Imagens pequenas ficam em 100%; a partir de 2x os pixels ficam nítidos.
- **Formatos**: JPEG, PNG, GIF e WebP (inclusive animados), BMP, TIFF e SVG. Respeita a orientação EXIF.
- **Girar e espelhar**, e **rotação JPEG sem perda** (reorganiza os blocos DCT; se as bordas não
  estiverem alinhadas, grava só a tag de orientação).
- **Painel de informações**: arquivo, dimensões, câmera/lente/exposição (EXIF), GPS com link
  para o mapa e histograma RGB + luminância.
- **Edição**: recortar (proporções livre, original, 1:1, 4:3, 3:2, 16:9), redimensionar (Lanczos3),
  ajustes de exposição, brilho, contraste, saturação, temperatura e tonalidade (com "Auto"),
  e **salvar como** JPEG (qualidade 60–100, mantém o EXIF) ou PNG. O arquivo salvo sai do mesmo
  shader da pré-visualização.
- **Copiar** para a área de transferência (PNG + caminho do arquivo), **abrir com…**,
  **slideshow** com transição e **definir como papel de parede**.
- Tela cheia, fundo escuro, claro ou xadrez.

## Atalhos

| Tecla | Ação |
|---|---|
| ← / → , PgUp/PgDn, espaço, Home/End | navegar |
| roda do mouse, pinça, + / − | zoom (Shift+roda navega) |
| 0 / 1 / 2 | ajustar / 100% / 200% |
| F, F11, duplo clique | tela cheia |
| R / Shift+R, H / V | girar / espelhar |
| I | painel de informações |
| E (Tab troca a ferramenta, Enter salva) | editar |
| S ( [ e ] mudam o intervalo, espaço pausa) | slideshow |
| B / O | fundo / ordenação |
| Ctrl+C / Ctrl+O / Ctrl+S / Ctrl+Shift+O | copiar / abrir / salvar como / abrir com |
| M ou botão direito (↑ ↓ Enter navegam) | menu |
| Esc | sai do modo atual; sem nada aberto, fecha |

## Compilar e instalar

Dependências do sistema (Arch): `wayland libxkbcommon mesa libjpeg-turbo` (libjpeg-turbo 3.x).

```sh
cargo build --release
./install.sh   # instala em ~/.local/bin e registra como visualizador padrão
```

Há também um `packaging/PKGBUILD` (pacote `imview-git`).

Uso: `imview [arquivo|pasta]...`. Com `--trace`, mostra o tempo de cada etapa.

### Bibliotecas

Nenhum toolkit e nenhuma camada gráfica de abstração: o app fala direto com `libwayland-client`
(via smithay-client-toolkit), `libEGL`/OpenGL ES (Mesa), `libxkbcommon` e `libjpeg-turbo`.
Os outros formatos usam decoders Rust (`png`, `gif`, `image-webp`, `tiff`, `resvg`), que
protegem a memória contra arquivos maliciosos. Os diálogos (abrir, salvar, abrir com, papel de
parede) vêm dos **portais XDG** via D-Bus.

## Configuração

`~/.config/imview/config`, no formato `chave = valor`:

```ini
background = dark          # dark | light | checker
sort = name                # name | date | size
slideshow_interval = 5     # segundos
jpeg_quality = 90
cache_mb = 512             # memória para imagens decodificadas
# wallpaper_cmd = swww img %f
```

O papel de parede usa o portal (GNOME, KDE). Sem ele (Sway, Hyprland), usa `wallpaper_cmd` ou
detecta `swww`, `hyprpaper` ou `swaybg`.

## Desempenho

Medido com o build de release num notebook aarch64 (Hyprland, Mesa), em uma janela de 1920×1080:

| Métrica | Resultado |
|---|---|
| Janela configurada | 5–6 ms |
| EGL pronto (em paralelo) | 34–41 ms |
| Primeira imagem, JPEG de 24 MP | 99–127 ms (decodificado já reduzido ao tamanho da tela) |
| Trocar de imagem (vizinha pré-carregada) | 0,1 ms |
| CPU parado | 0% |
| Memória com uma imagem pequena | ~61 MB (a maior parte é o driver Mesa) |

## Testes

`cargo test` cobre a ordenação e a seleção, a orientação EXIF, a decodificação (inclusive
JPEG reduzido), o recorte, a rotação JPEG sem perda e os ícones. Para testes automatizados da
interface: `IMVIEW_DEBUG_OSD=1` deixa os controles sempre visíveis e `IMVIEW_SAVE_TO=<arquivo>`
faz o "salvar como" gravar direto nesse caminho, sem o seletor de arquivos.

O plano completo está em [`docs/PLAN.md`](docs/PLAN.md).

## Licença

Licenciado sob a sua escolha de:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT License ([LICENSE-MIT](LICENSE-MIT))

Qualquer contribuição enviada para inclusão no projeto fica sob esse mesmo licenciamento duplo, sem
termos adicionais.
