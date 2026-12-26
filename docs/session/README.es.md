# El escritorio de Maverick

[English](README.md) · [Captura](../screenshots/desktop.webp) · [Bucle de 15 segundos](../screenshots/workflow.webp)

La captura muestra Maverick en X11 a 2560 × 1440, Firefox con
[ArchWiki](https://wiki.archlinux.org/title/Window_manager), Neovim,
[Izar](https://github.com/Azytar/Izar), Rofi y feh. El bucle muestra el
mismo escritorio a 1920 × 1080. Se ha acelerado la compilación y se han
añadido los rótulos de los atajos y un borde más visible en Overview.

## Prueba la sesión

Instala los programas por separado, además de DejaVu Sans y DejaVu Sans Mono.
Izar necesita Vulkan 1.3. Ejecuta los comandos desde la raíz del repositorio.
El tamaño de la letra y los márgenes se ajustaron para la resolución de la captura.

1. Valida [maverick.toml](maverick.toml) con
   `maverick --check-config docs/session/maverick.toml`. En una sesión X11
   nueva, inicia `maverick --config docs/session/maverick.toml`.
   Este ejemplo asigna `Super+Return` a Izar y conserva los demás atajos.
2. Aplica el [fondo](fjord.svg) con `feh --no-fehbg --bg-fill docs/session/fjord.svg`.
   Si tu versión de feh no admite SVG, expórtalo primero como PNG.
3. Abre la página de ArchWiki en Firefox y ejecuta
   `izar --config-file docs/session/izar.toml`. En Izar, escribe
   `nvim -u docs/session/init.vim +988 maverick-core/src/layout.rs`.
4. Abre otro Izar con el mismo [tema](izar.toml) y ejecuta `cargo build`.
   Pulsa `Super+Alt+H` para colocar la terminal debajo de Neovim y luego
   `Super+Ctrl+J` dos veces para darle más espacio al editor.
5. Abre el lanzador con `rofi -show drun -display-drun Run -theme docs/session/fjord.rasi`.
   La lista depende de las aplicaciones instaladas.

Para tener los mismos colores al pulsar `Super+Return`, incorpora el tema a
`~/.config/izar/config.toml`. Los [ajustes de Neovim](init.vim) y el
[tema de Rofi](fjord.rasi) solo se aplican a los comandos anteriores.

El artículo visible en la captura y el bucle es obra de los
[colaboradores de ArchWiki](https://wiki.archlinux.org/title/Window_manager?action=history)
y se distribuye bajo la [Licencia de Documentación Libre de GNU 1.3 o posterior](https://www.gnu.org/licenses/fdl-1.3.html).
