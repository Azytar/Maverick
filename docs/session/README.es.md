# Escritorio Fjord

[English](README.md) · [Maverick Motion · 15 s](../screenshots/workflow.webp) · [Lanzador](../screenshots/launcher.webp)

![Polybar sobre Firefox y Neovim, con la compilación en Izar debajo del editor.](../screenshots/desktop.webp)

Haz clic en **Maverick** para abrir Rofi. Los cuatro números de Polybar
cambian de escritorio. En el centro aparece el título de la ventana activa,
incluso en Overview.

## Preparar la sesión

Instala por separado [Izar](https://github.com/Azytar/Izar), Rofi, Polybar,
feh, Firefox, Neovim y las fuentes DejaVu Sans y DejaVu Sans Mono. Izar
necesita Vulkan 1.3. Las capturas usan Rofi 1.7.5 con iconos Breeze, Polybar 3.7.2 y una
pantalla de 2560 × 1440. Rofi muestra las aplicaciones instaladas en tu equipo.

Ejecuta estos comandos desde la raíz del repositorio. Cada copia pide
confirmación antes de sobrescribir un archivo. Si ya configuraste Izar,
puedes incorporar solo los [colores y ajustes de fuente](izar.toml) que prefieras.

```sh
config="${XDG_CONFIG_HOME:-$HOME/.config}"
mkdir -p "$config/rofi/themes" "$config/izar"
cp -i docs/session/fjord.rasi "$config/rofi/themes/"
cp -i docs/session/izar.toml "$config/izar/config.toml"
maverick --check-config docs/session/maverick.toml
```

Si Izar no aparece en Rofi, comprueba que `izar` esté en el `PATH` de la
sesión e instala la [entrada de escritorio](izar.desktop).

```sh
apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
mkdir -p "$apps"
cp -i docs/session/izar.desktop "$apps/"
```

Para iniciar una sesión X11 nueva, añade estas líneas al final de
`~/.xinitrc`. Ajusta la ruta del repositorio en la primera línea y
conserva una forma de volver a tu escritorio habitual.

```sh
cd "$HOME/Maverick" || exit 1
feh --no-fehbg --bg-fill docs/session/fjord.svg
polybar -c docs/session/polybar.ini fjord &
exec maverick --config docs/session/maverick.toml
```

Si feh no admite SVG, exporta el [fondo](fjord.svg) a PNG y cambia la ruta.
La [barra](polybar.ini) reserva espacio con `override-redirect = false`.
En pantallas pequeñas puedes reducir su altura y el tamaño de la letra.
El [tema de Rofi](fjord.rasi) se adapta al ancho de la pantalla.

## Repetir la demo

1. Abre [ArchWiki](https://wiki.archlinux.org/title/Window_manager) en Firefox.
   Pulsa `Super+Return` para abrir Izar. Desde la raíz del repositorio, ejecuta
   `nvim -u docs/session/init.vim +/stillpoint_scroll maverick-core/src/layout.rs`.
2. Pulsa `Super+P`, escribe `iza` y pulsa Return. En la nueva terminal, ejecuta
   `cargo build` desde el repositorio. La demo reutiliza una compilación anterior.
3. Cambia de columna con `Super+H` y `Super+L`. Desde la terminal, pulsa
   `Super+Alt+H` para apilarla debajo de Neovim. Repite `Super+Ctrl+J` para
   reducir la altura de la terminal.
4. Pulsa `Super+O`, navega con `Super+H/J/K/L` y pulsa `Super+O` otra vez.
   Los rótulos de las teclas y el refuerzo del borde de foco se añadieron a la demo.

[Atajos de la sesión](maverick.toml) · [Tema de Neovim](init.vim) ·
[Columnas](../screenshots/ribbon.webp) · [Filas](../screenshots/weighted-rows.webp) · [Overview](../screenshots/overview.webp)

El artículo visible es obra de los [colaboradores de ArchWiki](https://wiki.archlinux.org/title/Window_manager?action=history)
y se distribuye bajo la [Licencia de Documentación Libre de GNU 1.3 o posterior](https://www.gnu.org/licenses/fdl-1.3.html).
