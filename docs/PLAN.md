# imview — plano de execução

Visualizador de imagens para Linux/Wayland: simples, nativo e com renderização na GPU.
A interface se inspira no Loupe (GNOME) e no Preview/Quick Look (Apple). A imagem ocupa a
janela inteira e os controles são poucos, flutuam sobre ela e somem quando não estão em uso.

> Status: **M0–M4 implementados** e M5 parcial (stack A confirmada). Veja a seção 9.

## 1. Escopo

### Base
- Abrir arquivo pela linha de comando ou por associação de tipo (`.desktop`/MIME). Abrir com Ctrl+O e arrastar e soltar na janela.
- Próxima e anterior dentro da pasta. Ordenar por nome (ordem natural), data ou tamanho.
- **Seleção múltipla**: ao abrir dois ou mais arquivos (seleção no gerenciador de arquivos, Ctrl+O ou
  arrastar e soltar), a navegação fica restrita a eles. Com um único arquivo, navega pela pasta inteira.
- Zoom: ajustar à janela, 100% e zoom livre com roda, teclado ou pinça no touchpad. Arrastar para mover (pan).
- Tela cheia. Fundo configurável: escuro, claro ou xadrez para transparência.
- Girar e espelhar.
- Formatos: JPEG, PNG, GIF animado, WebP (inclusive animado), BMP, TIFF (primeira página) e SVG.
- Respeitar a orientação EXIF.
- Copiar para a área de transferência. Abrir com outro app.
- Atalhos de teclado.

### Utilitárias
- Painel de informações: dimensões, tamanho do arquivo, EXIF, GPS com link para o mapa e histograma.
- Crop, redimensionar, ajustes básicos de luz e cor, "salvar como" com controle de qualidade.
- Rotação JPEG sem perda.
- Slideshow.
- Definir como papel de parede.

### Fora do escopo
Excluir arquivos, imprimir, compartilhar, renomear, faixa de miniaturas, markup,
HEIC/AVIF/JPEG XL/RAW e navegação frame a frame ou por páginas do TIFF.

## 2. Stack: opções nativas para Wayland sem toolkit

| Opção | Pilha | Prós | Contras |
|---|---|---|---|
| **A. SCTK + EGL + OpenGL ES 3** ⭐ | `smithay-client-toolkit` (sobre a libwayland do sistema), `khronos-egl` (libEGL/Mesa) e `glow` | Usa direto as bibliotecas do sistema (libwayland, libEGL, Mesa). Inicia rápido (contexto GL em poucos ms), binário pequeno, acesso a qualquer protocolo Wayland. GLES 3 cobre tudo de que precisamos: texturas com mipmap, shaders de ajuste e FBO para exportar | Mais código de base (janela, seat e decorações ficam por nossa conta) |
| B. SCTK + Vulkan (`ash`) | libvulkan | Controle máximo, compute shaders | Muito mais verboso. O ganho não aparece num viewer de um quad |
| C. winit + wgpu | Abstração multiplataforma | API moderna, portável | Não é "nativo": camada grande (naga, várias backends), inicialização mais lenta, binário maior, acesso limitado a protocolos Wayland |
| D. winit + glutin + glow | O winit atual com GL | Migração pequena a partir do protótipo | O winit esconde protocolos importantes (fractional scale, pointer gestures, cursor-shape) |
| E. C puro (libwayland + EGL) | O caminho do swayimg e do imv | O mais enxuto possível | Abandona o Rust do protótipo. Mais risco de segurança nos decoders |

**Recomendação: A.** É o caminho "Wayland puro" com GPU. Os crates `wayland-client` e
`smithay-client-toolkit` geram os protocolos a partir dos XMLs oficiais e usam a `libwayland-client`
do sistema (o EGL exige isso). O winit e o softbuffer do protótipo saem.

### Política de dependências
"Nativo" aqui quer dizer: **nenhum toolkit e nenhuma camada de abstração gráfica**. O app fala
Wayland, EGL e GLES diretamente.

- **Bibliotecas do sistema** (C), onde trazem desempenho ou integração:
  - `libwayland-client`, `libEGL`/`libGLESv2` (Mesa), `libxkbcommon` (teclado).
  - `libturbojpeg`. Decodifica já reduzido (1/2, 1/4, 1/8 direto do DCT), o que dá a primeira imagem
    muito rápido. Codifica com qualidade e faz **rotação e crop JPEG sem perda** (`tjTransform`).
  - D-Bus (`zbus`, que não depende de libdbus) para os **portais XDG**: FileChooser, OpenURI e Wallpaper.
    São eles que substituem os diálogos de um toolkit.
- **Crates Rust puras e consolidadas** para os outros formatos: `png`, `gif`, `image-webp`, `tiff`, `bmp`,
  `resvg` (SVG sem glib/cairo) e `kamadak-exif`. São rápidas e protegem a memória. Isso importa porque,
  sem o sandbox do glycin, um decoder em C com bug vira uma falha de segurança.
- Texto: `fontdue` (já usado), com atlas de glifos numa textura GL. A fonte vem do fontconfig (`fc-match`).

## 3. Interface (Loupe + Preview, minimalista)

- **Janela**: sem barra de título visível; a imagem é o conteúdo. Pede decoração do servidor pelo
  `xdg-decoration`. Onde não existe (o **Mutter, do GNOME, não implementa**), desenhamos uma decoração mínima:
  botão de fechar flutuante e arrasto da janela pela imagem com `xdg_toplevel.move`. Redimensionar pelas bordas
  usa `xdg_toplevel.resize`.
- **OSD** (sobreposição) que aparece ao mexer o mouse e some depois de 1,5 s, com fade:
  - Embaixo, ao centro, uma "pílula" translúcida e arredondada: ◀ ▶, zoom atual (clique alterna
    ajustar/100%), girar, info e editar.
  - Nas laterais, setas grandes de anterior e próxima, como no Loupe.
- **Painel de informações** (como o Inspector do Preview): desliza sobre a imagem pela direita sem empurrá-la.
  Seções: Arquivo, Imagem, Câmera (EXIF), Local (coordenadas e "Abrir no mapa" via portal OpenURI,
  link para o OpenStreetMap) e Histograma (RGB + luminância).
- **Modo de edição** (como a tela de edição do Loupe): barra embaixo com Crop | Redimensionar | Ajustes,
  e Cancelar/Aplicar. Antes de aplicar, tudo é só visual e não destrutivo. "Salvar como" abre o portal de arquivos.
- Ícones desenhados no shader com SDF (sem depender de tema de ícones). Cantos arredondados e
  translucidez também por SDF. Tudo em um único lote de desenho por frame.
- Animações de zoom e transições com easing, sincronizadas com o `wl_surface.frame` (sem relógio próprio).
- Fundo escuro por padrão. Xadrez sob imagens com transparência.

### Atalhos
| Tecla | Ação |
|---|---|
| ← / → , PgUp/PgDn, Home/End | navegar |
| roda, Ctrl+roda, pinça | zoom (roda = zoom no ponteiro; com Shift = navegar) |
| 0 / 1 / + / − | ajustar / 100% / zoom |
| F, F11, duplo clique | tela cheia |
| R / Shift+R, H / V | girar / espelhar |
| I | painel de informações |
| E | editar |
| S | slideshow |
| Ctrl+C / Ctrl+O / Ctrl+S | copiar / abrir / salvar como |
| Ctrl+Shift+O | abrir com… |
| B | trocar o fundo |
| O | trocar a ordenação |
| Esc / Q | sair da tela cheia ou do modo / fechar |

## 4. Arquitetura

```
src/
  main.rs            argumentos, montagem do loop (calloop)
  platform/          Wayland: registry, xdg-shell, decoração, seat (teclado xkb, ponteiro,
                     pointer-gestures), fractional-scale + viewporter, cursor-shape,
                     data-device (clipboard e DnD), xdg-activation
  gpu/               EGL + GLES 3: textura da imagem (mipmaps, tiles para > GL_MAX_TEXTURE_SIZE),
                     shaders (amostragem, xadrez, ajustes), lote de UI (SDF + atlas de glifos), FBO de exportação
  decode/            detecção pelos magic bytes, um decoder por formato, EXIF e orientação, quadros de animação
  library/           lista de navegação: pasta inteira (1 arquivo) ou só a seleção (2+ arquivos,
                     pastas expandidas), ordenação natural/data/tamanho, inotify para mudanças
  cache/             pool de decodificação, pré-carregamento de i±1 (e i+2 no slideshow), LRU limitado por memória
  ui/                máquina de estados: Viewing, Editing{Crop,Resize,Adjust}, Slideshow; OSD; painel
  edit/              operações (crop, resize, ajustes), exportação JPEG/PNG, transformações JPEG sem perda
  portal/            zbus: FileChooser, OpenURI, Wallpaper
```

Uma única thread principal cuida do Wayland, da GPU e da UI. Workers decodificam e mandam os resultados
por canal para o calloop. Sem polling: com o app parado, a CPU fica em 0%.

## 5. Estratégias de desempenho

1. **Primeiro pixel rápido**:
   - Cria a janela e o contexto EGL enquanto a imagem é decodificada em paralelo.
   - JPEG é decodificado direto no tamanho da tela (escala DCT do libjpeg-turbo). Depois vem a resolução
     completa, em segundo plano, para o zoom.
2. **Pré-carregamento** das vizinhas. Navegar vira um simples troca de textura (< 1 frame).
3. **Zoom e pan custam zero de CPU**: só mudam uniforms. A textura tem mipmaps (trilinear) para reduzir
   sem serrilhado. Acima de 100% usa nearest ou bicúbico, conforme o zoom.
4. **Imagens gigantes**: tiles do tamanho de `GL_MAX_TEXTURE_SIZE`, com upload só dos visíveis.
5. **Upload sem cópia extra**: buffers RGBA alinhados e `glTexSubImage2D` incremental, para não travar o frame.
6. **Histograma** calculado no worker, a partir da versão reduzida (4–8 ms), nunca na thread de UI.
7. **Ajustes ao vivo no shader**. A exportação passa pelo mesmo shader num FBO em tiles, então o resultado
   salvo é idêntico ao preview.
8. **Release**: LTO, `codegen-units = 1` e `panic = "abort"`.

### Metas (medidas em CI e numa máquina de referência)
| Métrica | Meta |
|---|---|
| Janela visível depois do exec | < 40 ms |
| Primeira imagem (JPEG 24 MP) | < 100 ms |
| Próxima imagem (pré-carregada) | < 16 ms |
| Zoom/pan | sem frames perdidos na taxa do monitor |
| CPU parado | 0% |
| Memória base (sem imagem) | < 25 MB (revista: o driver Mesa/EGL sozinho ocupa ~50 MB; medido ~61 MB) |

Ferramentas: `hyperfine` para startup, benches `criterion` para decoders, flag `--trace`
com tempos por etapa.

## 6. Detalhes por funcionalidade

- **Seleção múltipla**: o `.desktop` usa `Exec=imview %F`, para o gerenciador de arquivos passar todos os
  selecionados a uma única janela (com `%f` ele abriria uma janela por arquivo). O portal FileChooser abre
  com `multiple=true` e o DnD aceita vários URIs. Arquivos de pastas diferentes podem ser misturados; uma
  pasta passada como argumento vira as imagens que contém. O OSD mostra "3 / 12 selecionadas".
- **Clipboard**: `wl_data_device` oferecendo `image/png` e `text/uri-list`. O PNG é codificado só quando
  alguém pede. Limitação do Wayland: ao fechar o app, o conteúdo some, a menos que haja um gerenciador de
  clipboard rodando.
- **Abrir com…**: portal OpenURI com `ask=true`, que mostra o seletor de apps no GNOME e no KDE.
  Fallback: `xdg-open`.
- **Papel de parede**: portal `org.freedesktop.portal.Wallpaper`, que funciona no GNOME e no KDE.
  Não existe protocolo Wayland padrão para isso, e o portal do wlroots não implementa. No Sway e no Hyprland
  o fallback é um comando configurável (`swaybg`, `swww`, `hyprpaper`), em `~/.config/imview/config`.
- **Rotação JPEG sem perda**:
  - Por padrão, girar é só visual.
  - "Salvar rotação" usa `tjTransform` (com `TJXOPT_PERFECT`, ou ajusta as bordas parciais de MCU).
  - Alternativa instantânea: reescrever só a tag EXIF Orientation.
- **Crop**: alças, proporções pré-definidas (livre, original, 1:1, 4:3, 16:9). Em JPEG, se o crop estiver
  alinhado ao MCU e não houver ajustes, sai sem perda.
- **Redimensionar**: porcentagem ou lado maior em px, campo numérico mínimo. Reduz com Lanczos3 na CPU,
  num worker.
- **Ajustes**: exposição, brilho, contraste, saturação e temperatura/tonalidade, com "Auto" baseado no histograma.
- **Salvar como**: JPEG (qualidade 1–100, padrão 90, preserva o EXIF com Orientation=1) e PNG.
- **Slideshow**: tela cheia, intervalo ajustável (atalhos [ e ]), crossfade no shader, pausa com espaço.
- **Animação GIF/WebP**: decodifica os quadros num worker com timing correto, toca em loop e pausa fora de foco.
- **Cor**: assume sRGB na v1. Gestão de cor com ICC (`lcms2`) e o protocolo `color-management-v1` ficam para depois.

## 7. Marcos

| Marco | Entregas | Critério de pronto |
|---|---|---|
| **M0 — Fundação** | Repo, CI (fmt, clippy, build, testes), troca do winit/softbuffer por SCTK + EGL/GLES, quad da imagem, fractional scale, decoração (SSD ou CSD mínima) | Abre um JPEG nítido em HiDPI no Sway e no GNOME |
| **M1 — Viewer** | Navegação, ordenação e seleção múltipla, zoom/pan/pinça, tela cheia, fundos, girar/espelhar, todos os formatos da Base, EXIF orientation, animação, pré-carregamento, atalhos, Ctrl+O/DnD, clipboard, abrir com | Metas de desempenho da seção 5 atingidas |
| **M2 — Interface** | Renderização de texto e ícones, OSD com fade, painel de informações com histograma e GPS | Navegável só com mouse e só com teclado |
| **M3 — Edição** | Crop, redimensionar, ajustes, salvar como, JPEG sem perda | Resultado salvo idêntico ao preview (teste de diff de pixels) |
| **M4 — Extras** | Slideshow, papel de parede (portal + fallback) | Funciona no GNOME, no KDE e no Sway |
| **M5 — Lançamento** | Benchmarks publicados, PKGBUILD (AUR), `.desktop`/MIME completos, man page, 0.1.0 | Instala e vira o viewer padrão com um comando |

## 8. Riscos e decisões em aberto

- **Acessibilidade**: sem toolkit não há AT-SPI. Mitigação futura: `accesskit` (tem adaptador Unix).
- **Segurança**: decoders em Rust reduzem o risco. Isolar a decodificação num processo com seccomp,
  como o glycin faz, fica como melhoria futura.
- **CSD no GNOME**: precisa de uma decoração mínima própria. Usar `libdecor` está em avaliação (é nativa,
  mas adiciona uma dependência e plugins).
- **SVG**: `resvg` (Rust puro, recomendado) ou `librsvg` (C, puxa glib e cairo).
- **Multiplataforma**: fora do escopo. O núcleo (`decode`, `library`, `cache`, `edit`) fica isolado de
  `platform`/`gpu`, para permitir isso no futuro.

## 9. Status da execução (dezembro de 2026)

| Marco | Situação |
|---|---|
| M0 — Fundação | ✅ SCTK + EGL/GLES 3, fractional scale + viewporter, decoração do servidor com fallback próprio (fechar, arrastar, bordas), CI |
| M1 — Viewer | ✅ todos os itens, inclusive seleção múltipla; navegação em 0,1 ms com a vizinha pré-carregada |
| M2 — Interface | ✅ OSD, setas laterais, menu (mouse e teclado), painel de informações rolável com histograma e GPS |
| M3 — Edição | ✅ recorte com proporções, redimensionar, ajustes com "Auto", salvar como (JPEG com qualidade, PNG), JPEG sem perda |
| M4 — Extras | ✅ slideshow com crossfade; papel de parede via portal, `wallpaper_cmd`, swww, hyprpaper ou swaybg |
| M5 — Lançamento | ⏳ README, PKGBUILD (`imview-git`) e números de desempenho prontos; faltam publicar no AUR, man page e a tag 0.1.0 |

Decisões tomadas durante a execução:

- **Detecção de mudanças na pasta**: a pasta é reexaminada quando a janela ganha foco (custo zero
  parado), em vez de inotify.
- **Primeira imagem**: a versão reduzida (escala DCT) aparece primeiro; a original sobe para a GPU
  em tiles de 2048 px, um pouco por frame, e só é usada quando o zoom pede mais resolução.
- **Inicialização em paralelo**: decodificação, EGL e carga da fonte começam juntos, antes de o
  compositor configurar a janela.
- **libdecor** não foi usada: a decoração própria é mínima (botão de fechar no OSD, arrastar pela
  imagem e redimensionar pelas bordas).
- **SVG** com `resvg` (sem glib/cairo); textos dentro de SVG não são renderizados (sem fontes no usvg).

Verificado numa sessão Hyprland real (monitor virtual): todos os formatos, orientação EXIF, zoom,
rotação, fundos, GIF animado, painel, menu por teclado, as três ferramentas de edição, salvar,
copiar (PNG e URI), rotação sem perda, seleção múltipla, slideshow e papel de parede (com
`wallpaper_cmd`). **Não verificado automaticamente**: interações de mouse e touchpad (cliques,
arrastar, pinça, alças de recorte, sliders), arrastar-e-soltar, os diálogos dos portais (abrir,
salvar, abrir com) e o comportamento em GNOME/KDE.
