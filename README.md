# imview

Visualizador de imagens minimalista para Linux/Wayland: nativo (sem toolkit), renderizado na GPU e
focado em desempenho. A interface se inspira no Loupe (GNOME) e no Preview (Apple).

> 🚧 Em desenvolvimento. O código atual é um protótipo (winit + softbuffer).
> O plano completo está em [`docs/PLAN.md`](docs/PLAN.md).

## Compilar e instalar

```sh
cargo build --release
./install.sh   # instala em ~/.local/bin e registra como viewer padrão para JPEG/PNG/GIF/WebP
```

Uso: `imview <imagem>`. ← / → navegam pela pasta e Super+Q fecha.

## Licença

Licenciado sob a sua escolha de:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT License ([LICENSE-MIT](LICENSE-MIT))

Qualquer contribuição enviada para inclusão no projeto fica sob esse mesmo licenciamento duplo, sem
termos adicionais.
