<h1 align="center">
  <img src="docs/maverick.svg" width="36" height="36" align="absmiddle" alt=""> Maverick
</h1>
<p align="center">Gestor de ventanas con desplazamiento horizontal para X11, escrito en Rust.<br>
  <strong>Abre más ventanas sin reducir el tamaño de las que ya tienes.</strong></p>
<p align="center">
  <a href="#instalación">Instalar</a> ·
  <a href="#configuración">Configurar</a> ·
  <a href="docs/session/README.es.md">Sesión</a> ·
  <a href="#documentación">Guías</a> ·
  <a href="README.md" lang="en">English</a>
</p>

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/screenshots/desktop.webp">
  <img src="docs/screenshots/workflow.webp" alt="Maverick Motion. Rofi abre Izar junto a Neovim. La terminal pasa debajo del editor y el foco cambia entre ventanas en Overview.">
</picture>

<p align="center">
  <a href="CHANGELOG.md"><img height="18" alt="Versión 2.0.0-rc.11" src="https://img.shields.io/badge/v2.0.0--rc.11-92D5C9"></a>
  <a href="https://github.com/Azytar/Maverick/actions/workflows/ci.yml"><img height="18" alt="CI en develop" src="https://img.shields.io/github/actions/workflow/status/Azytar/Maverick/ci.yml?branch=develop&amp;label=CI&amp;labelColor=203A42"></a>
  <a href="Cargo.toml"><img height="18" alt="Rust 1.85+" src="https://img.shields.io/badge/Rust-1.85%2B-92D5C9?labelColor=203A42"></a>
  <a href="LICENSE"><img height="18" alt="GPL-3.0-only" src="https://img.shields.io/badge/GPL--3.0--only-92D5C9"></a>
</p>
<p align="center">
  <a href="docs/screenshots/workflow.webp">Bucle (15 s)</a> ·
  <a href="docs/screenshots/motion.webp">Demo (41 s)</a> ·
  <a href="docs/screenshots/desktop.webp">Captura (1440p)</a>
</p>

## Características

- **Mosaico desplazable** — Abre una terminal junto al editor y desplázate hasta el navegador.
- **Stillpoint** — La cámara se mantiene fija mientras se vea toda la columna activa. Es una opción experimental.
- **Overview en vivo** — Elige una ventana por su contenido y vuelve a trabajar en ella a tamaño completo.
- **Filas ponderadas** — Apila dos ventanas y ajusta la altura de cada una.
- **Configuración sencilla** — Recarga los ajustes en TOML sin cerrar las aplicaciones.
- **X11 nativo** — Elige tu propia barra, lanzador y compositor en Linux.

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

¿Un flotante tapa el editor? Pulsa `Super+Ctrl+Space` para ocultar los flotantes
de este escritorio. Vuelve a pulsarlo para recuperarlos, incluso en Overview.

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

## Escritorio Fjord

[![Rofi con Izar seleccionado en el segundo escritorio. Polybar muestra los cuatro escritorios sobre el fiordo.](docs/screenshots/launcher.webp)](docs/session/README.es.md)

Haz clic en **Maverick** en Polybar o pulsa `Super+P` para abrir aplicaciones con Rofi.
La [guía de la sesión](docs/session/README.es.md) incluye el fondo, los temas
y los atajos. Estas herramientas se instalan por separado.

## Documentación

- [Mosaico y Overview](docs/layout.md) · [Foco y controles en juegos](docs/x11-input.md)
- [Migración desde 1.x](docs/migration-2.0.md) · [Instalación y desinstalación](installer/README.md)
- [Contribuciones y pruebas](CONTRIBUTING.md) · [Arquitectura](docs/architecture.md) · [Rendimiento](docs/performance.md)

## Estado

**[2.0.0-rc.11](CHANGELOG.md) está en pruebas.** Conserva otra forma de iniciar sesión.
Antes de usar Maverick a diario, prueba la entrada y salida de la sesión, la apertura
y el cierre de aplicaciones, el foco, los atajos, la pantalla completa, los diálogos,
el cambio de escritorio, la suspensión y la conexión de monitores.

Maverick admite hasta nueve escritorios (Views) por monitor. Overview requiere
Composite, Render y Damage. La configuración y la compatibilidad con aplicaciones
X11 aún pueden cambiar. Inicia una sesión nueva después de actualizar el binario.
Al [informar de un fallo](https://github.com/Azytar/Maverick/issues), incluye la salida de `maverick --build-info`.

## Licencia

[GPL-3.0-only](LICENSE)
