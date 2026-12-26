<p align="center">
  <img src="docs/maverick.svg" width="88" height="88" alt="">
</p>
<h1 align="center">Maverick</h1>
<p align="center">Un gestor de ventanas con desplazamiento horizontal para X11, escrito en Rust.</p>
<p align="center">
  <a href="#instalación">Instalar</a> ·
  <a href="#documentación">Documentación</a> ·
  <a href="README.md" lang="en">English</a>
</p>
<p align="center"><strong>Abre más ventanas sin reducir el tamaño de las que ya tienes.</strong></p>

![Maverick Motion. Se abre una terminal junto a Neovim, se pasa a Firefox y se agrupan las ventanas antes de entrar en Overview.](docs/screenshots/workflow.webp)

<p align="center">
  <a href="CHANGELOG.md"><img alt="Versión 2.0.0-rc.9" src="https://img.shields.io/badge/version-2.0.0--rc.9-7FE3CD?labelColor=182B40"></a>
  <a href="https://github.com/Azytar/Maverick/actions/workflows/ci.yml"><img alt="CI en develop" src="https://img.shields.io/github/actions/workflow/status/Azytar/Maverick/ci.yml?branch=develop&amp;label=CI&amp;labelColor=182B40"></a>
  <a href="Cargo.toml"><img alt="Rust 1.85+" src="https://img.shields.io/badge/Rust-1.85%2B-7FE3CD?labelColor=182B40"></a>
  <a href="LICENSE"><img alt="GPL-3.0-only" src="https://img.shields.io/badge/license-GPL--3.0--only-7FE3CD?labelColor=182B40"></a>
</p>
<p align="center">
  <a href="docs/screenshots/workflow.webp">Maverick Motion · 15 s</a> ·
  <a href="docs/screenshots/motion.webp">Demo completa · 41 s</a> ·
  <a href="docs/screenshots/ribbon.webp">Columnas</a> ·
  <a href="docs/screenshots/weighted-rows.webp">Filas</a> ·
  <a href="docs/screenshots/overview.webp">Overview</a>
</p>

## Características

- **Mosaico desplazable** — Conserva el ancho del editor. Cada columna nueva amplía el escritorio en horizontal.
- **Stillpoint** — Activa esta opción experimental para que la cámara se quede quieta mientras la columna enfocada se vea entera.
- **Overview en vivo** — Reconoce cada ventana por su contenido y salta directamente a ella.
- **Filas ponderadas** — Coloca una terminal debajo del editor y deja más espacio para el código.
- **Configuración sencilla** — Edita un archivo TOML y recárgalo sin salir de la sesión.
- **X11 nativo** — Combina este gestor independiente escrito en Rust con tus herramientas de escritorio en Linux.

## Instalación

Prueba la versión candidata a 2.0 desde `develop`. Para la versión estable,
usa [`main`](https://github.com/Azytar/Maverick/tree/main).

Necesitas Linux, X11, Git, Rust 1.85 o posterior, Cargo, un enlazador de C y
los [paquetes de desarrollo de X11](installer/README.md#build-requirements).

```sh
git clone --branch develop https://github.com/Azytar/Maverick.git
cd Maverick
./installer/install.sh --lang es
```

Ejecuta el [instalador guiado](installer/README.md) con tu usuario habitual.
Por defecto instala en `~/.local` y te permite conservar la configuración actual.
Instala Alacritty para usar el atajo predeterminado o asígnale tu terminal favorita.

## Primeros pasos

1. Elige **Maverick** al iniciar sesión. Si no aparece, consulta
   [`--xsessions-dir`](installer/README.md). Si usas `startx`, termina `~/.xinitrc` con `exec maverick`.
2. Pulsa `Super+Return` dos veces. Usa `Super+H` y `Super+L` para cambiar de columna.
3. Desde la derecha, pulsa `Super+Alt+H` para apilar las dos ventanas.
   Dale más espacio a la fila activa con `Super+Ctrl+K`.

## Controles

`Super` suele ser la tecla Windows. Mantenla pulsada al usar los atajos.

| Atajo | Acción |
| --- | --- |
| `Super+Return` | Abrir una terminal |
| `Super+H` / `Super+L` | Enfocar la columna izquierda o derecha |
| `Super+J` / `Super+K` | Enfocar la fila inferior o superior |
| `Super+Alt+H` | Agrupar la ventana con la columna izquierda |
| `Super+O` | Entrar en Overview o salir |
| `Super+Shift+C` | Cerrar la ventana activa |
| `Super+Ctrl+R` | Recargar la configuración |
| `Super+Shift+Q` | Salir de Maverick |

[Todos los atajos](docs/controls.es.md) · [Teclas multimedia](config/media-keys.toml)

## Configuración

Edita `maverick/config.toml` en `$XDG_CONFIG_HOME` o en `~/.config` si no has
definido esa variable. Para probar Stillpoint, ajusta la sección `[general]`
del archivo de ejemplo.

```toml
[general]
column_width = 0.5
gaps_inner = 10
gaps_outer = 14
stillpoint = true
```

```sh
maverick --check-config "${XDG_CONFIG_HOME:-$HOME/.config}/maverick/config.toml" && maverick reload
```

Si falla la recarga, se mantiene la configuración anterior. Cuando añadas atajos,
pon `inherit_keybindings = true` en `[general]` para conservar los demás.

[Configuración de ejemplo](config/config.toml) · [Reglas, barras e inicio automático](docs/configuration.md)

## Un escritorio de trabajo

![Firefox con ArchWiki, Neovim editando Maverick, una compilación con Cargo en Izar y Rofi en primer plano.](docs/screenshots/desktop.webp)

[Reproduce esta sesión](docs/session/README.es.md) con Izar, Rofi y feh.
Las aplicaciones, el gestor del fondo, las barras y el compositor se instalan por separado.

## Documentación

- [Mosaico y Overview](docs/layout.md) · [Foco y controles en juegos](docs/x11-input.md)
- [Migración desde 1.x](docs/migration-2.0.md) · [Instalación y desinstalación](installer/README.md)
- [Contribuciones y pruebas](CONTRIBUTING.md) · [Arquitectura](docs/architecture.md) · [Rendimiento](docs/performance.md)

## Estado

**[2.0.0-rc.9](CHANGELOG.md) está en pruebas.** Conserva otra forma de iniciar sesión.
Antes de usar Maverick a diario, prueba la entrada y salida de la sesión, la apertura
y el cierre de aplicaciones, el foco, los atajos, la pantalla completa, los diálogos,
el cambio de escritorio, la suspensión y la conexión de monitores.

Maverick admite hasta nueve escritorios (Views) por monitor. Overview requiere
Composite, Render y Damage. La configuración y la compatibilidad con aplicaciones
X11 aún pueden cambiar. Inicia una sesión nueva después de actualizar el binario.
Al informar de un fallo, incluye la salida de `maverick --build-info`.

## Licencia

[GPL-3.0-only](LICENSE)
