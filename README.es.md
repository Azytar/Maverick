# Maverick

Maverick es un gestor de ventanas en mosaico espacial para Linux y X11,
escrito en Rust. Cada **View** es una cinta horizontal de columnas. Cada
columna aloja una o más ventanas en filas ponderadas. El área visible sigue
al foco por la cinta, que puede extenderse más allá de la pantalla al
añadir columnas.

**Estado:** 2.0.0-rc.1. [Alcance del candidato](#estado) ·
[Instalación](#instalación) · [English](README.md)

![Maverick Motion muestra la navegación espacial, las filas ponderadas y Overview en 41 segundos.](docs/screenshots/motion.webp)

[Maverick Motion · 41 s](docs/screenshots/motion.webp) ·
[Captura de la cinta](docs/screenshots/ribbon.webp) ·
[Ver Overview](docs/screenshots/overview.webp) ·
[Ver filas ponderadas](docs/screenshots/weighted-rows.webp)

La sesión de la captura usa aplicaciones externas y configura el fondo, los
márgenes y el borde de foco. El instalador proporciona el gestor, una
configuración de ejemplo y una entrada de sesión X11. El compositor, la
barra, el lanzador y las notificaciones son componentes independientes.

- [Características](#características)
- [Instalación](#instalación)
- [Primeros pasos](#primeros-pasos)
- [Controles](#controles)
- [Configuración](#configuración)
- [Documentación](#documentación)
- [Desarrollo](#desarrollo)
- [Licencia](#licencia)

## Características

- **Views lógicas.** Un View es un contenedor de ventanas, no una ventana X11.
  Crearlo, seleccionarlo o eliminarlo es una transición de estado pura. Las
  Views tienen identidades estables y nunca reutilizadas, así que una
  referencia obsoleta se detecta en vez de apuntar en silencio a otra View.
  Cada monitor admite hasta nueve.
- **Layout Scroll con filas ponderadas.** Las columnas tienen un ancho
  expresado como fracción del área de trabajo del monitor, y las filas dentro
  de una columna tienen pesos. Añadir una columna extiende la cinta en lugar de
  encoger a sus vecinas.
- **Cámara STILLPOINT.** Opcional (`stillpoint = true`): si la columna enfocada
  ya es visible, la cámara no se mueve; si no, se desplaza solo lo necesario
  para mostrarla. La política por defecto centra la columna enfocada.
- **Overview** (`Super+O`) es un visor de navegación a escala fija: imágenes
  reducidas y en vivo de las ventanas existentes, desplazadas por la cámara,
  sin redimensionar, mapear ni desmapear clientes. Requiere Composite, Render y
  Damage; si faltan, se rechaza la entrada en vez de simularla
  redimensionando aplicaciones.
- **Clientes flotantes** conservan su propia geometría en espacio de pantalla.
  Transitorios, diálogos, reglas y `Super+Shift+Space` sacan una ventana del
  layout.
- **X11 y EWMH.** Una única pantalla Xlib autoritativa cuya cola de eventos
  posee XCB, descubrimiento de monitores RandR, struts de docks,
  `_NET_WM_STATE`, listas de clientes y traspaso de foco/reinicio. No hay
  backend Wayland.
- **Minimal por defecto.** La compilación por defecto no tiene servidor de
  control. La feature `control-ipc` lo habilita; `maverickctl` es un cliente
  independiente que nunca enlaza el gestor ni abre una pantalla X.

Maverick es un gestor de ventanas, no un entorno de escritorio. La composición,
los paneles, lanzadores, notificaciones y fondos son programas ajenos; Maverick
los inicia solo si están en `[autostart]` y lee los struts que publican.

## Instalación

Requisitos: Linux, un servidor X11, un enlazador de C, Rust 1.85 o superior y
las cabeceras de desarrollo de X11 (`libX11` y `libX11-xcb`).

```bash
# Arch Linux
sudo pacman -S --needed base-devel rust libx11 libxcb
# Debian / Ubuntu
sudo apt install --no-install-recommends build-essential cargo \
  libx11-dev libx11-xcb-dev libxcb1-dev
# Fedora
sudo dnf install -y cargo gcc libX11-devel libxcb-devel
```

Para una sesión `startx` también hacen falta `xorg-server` y `xorg-xinit`.

### Instalar el candidato

Usa `develop` para evaluar el candidato actual. `main` es el canal estable.
Ejecuta el instalador guiado desde el código fuente con tu usuario habitual:

```bash
git clone --branch develop https://github.com/Azytar/Maverick.git
cd Maverick
./installer/install.sh --minimal
```

**Minimal** (por defecto en instalaciones nuevas) compila e instala
`maverick` sin IPC de control. Para habilitar el socket de control e instalar
el cliente independiente `maverickctl` en su revisión fijada, elige
**With Control**:

```bash
./installer/install.sh --with-control
```

El instalador comprueba los requisitos de compilación, incluidos Cargo y el
enlazado de X11, y compila desde el código fuente. Usa `$HOME/.local` por
defecto con permisos de usuario. Puedes conservar tu configuración y decidir
si añades el directorio de instalación a `PATH`. La interfaz está disponible en
inglés y español (`--lang en|es|auto`).

Ambos modos instalan `share/xsessions/maverick.desktop` bajo el prefijo
elegido. Usa `--xsessions-dir DIR` si tu gestor de pantalla lee otro directorio
en el que puedes escribir. El instalador verifica el perfil de compilación,
ejecuta `maverick --version` y comprueba la ayuda del cliente en modo
With Control.

Consulta la [guía del instalador](installer/README.md) para ver todas las
opciones, las rutas y los pasos de desinstalación.

## Primeros pasos

Para `startx`, termina `~/.xinitrc` con:

```sh
exec maverick
```

Para elegir Maverick en un gestor de pantalla, la entrada maverick.desktop debe estar en un directorio que ese gestor lea. Consulta la opción `--xsessions-dir DIR` del [instalador](installer/README.md). Para verificar la instalación, ejecuta estos comandos dentro de una sesión X11 de prueba:

```bash
maverick --version
maverick --check-config "${XDG_CONFIG_HOME:-$HOME/.config}/maverick/config.toml"
# Para iniciar la sesión, usa exec maverick en .xinitrc.
```

En una sesión de prueba, `--replace` solicita el relevo del gestor activo.
Usa `--debug` o `--log-level <nivel>` para el registro y `--build-profile` para
imprimir `minimal` o `control`. El reinicio conserva el layout vivo, los anchos
de columna, la geometría flotante, el estado de restauración de fullscreen y la
cámara.

Conserva una forma de volver a otra sesión mientras Maverick está en vista
previa.

## Controles

`Super` es Mod4, normalmente la tecla Windows. Valores por defecto compilados:

| acción | atajo |
| --- | --- |
| Terminal (`alacritty`) | `Super+Return` |
| Lanzador: comando / entrada de escritorio (`rofi`) | `Super+Shift+P` / `Super+P` |
| Cerrar ventana enfocada | `Super+Shift+C` |
| Alternar flotante | `Super+Shift+Space` |
| Alternar fullscreen / maximizar | `Super+Shift+F` / `Super+Shift+M` |
| Restaurar layout | `Super+Shift+Escape` |
| Foco izquierda / abajo / arriba / derecha | `Super+H` / `J` / `K` / `L` |
| Mover ventana izquierda / abajo / arriba / derecha | `Super+Shift+H` / `J` / `K` / `L` |
| Nueva columna | `Super+Shift+Return` |
| Encoger / crecer columna | `Super+Ctrl+H` / `L` |
| Encoger / crecer altura de fila | `Super+Ctrl+J` / `K` |
| Colapsar columna | `Super+Ctrl+C` |
| Reiniciar altura de fila / igualar filas | `Super+Ctrl+W` / `E` |
| Consumir tile izquierda / derecha | `Super+Alt+H` / `L` |
| Expulsar tile izquierda / derecha | `Super+Alt+Shift+H` / `L` |
| Recentrar columna enfocada | `Super+T` |
| Salir / reiniciar | `Super+Shift+Q` / `Super+Shift+R` |
| Overview alternar / entrar / siguiente / anterior | `Super+O` / `Super+E` / `Super+N` / `Super+Shift+O` |
| Desplazamiento de página derecha / izquierda | `Super+]` / `[` |
| Seleccionar View / enviar ventana a View | `Super+1..9` / `Super+Shift+1..9` |

`Super+J` / `K` recorren las filas de la columna enfocada; `Super+Ctrl+J` / `K`
redimensionan la fila enfocada. Moverse horizontalmente por una columna de una
sola ventana intercambia las columnas. Consume fusiona un tile en la vecina;
Expel lo extrae a su propia columna; ninguno reescribe el ancho de una columna
superviviente. Los atajos se resuelven con el layout XKB activo.

`view_next`, `view_prev`, `view_create` y `view_remove` no tienen atajo por
defecto. Puedes asignarlos en `[[keybindings]]` o enviar la acción correspondiente
con `maverickctl msg` en una compilación con control. `maverickctl msg view NUM`
selecciona una View existente por su posición, empezando en 1.

## Configuración

La configuración es opcional. Maverick lee
`$XDG_CONFIG_HOME/maverick/config.toml`, o `~/.config/maverick/config.toml`, y
usa los valores compilados para lo que el archivo no defina.

```toml
[general]
column_width = 0.5
gaps_inner = 10
gaps_outer = 14
focus_mouse = false
stillpoint = true
```

Valores por defecto clave: `view_count = 9` (máximo 9), `column_width = 0.6`,
`gaps_inner = 4`, `gaps_outer = 8`, `border_width = 0`, `focus_mouse = false`,
`overview_scale = 0.76`, `overview_min_scale = 0.25`, `stillpoint = false`.
`overview_zoom_min` sigue siendo alias de `overview_min_scale`, y `border_w` de
`border_width`.

Un TOML mal formado vuelve a los valores compilados; una entrada inválida se
diagnostica y se ignora mientras el resto carga. `[[keybindings]]` y
`[[rules]]` reemplazan las listas compiladas cuando se declaran. Valida con
`maverick --check-config`.

El ejemplo comentado de [config/config.toml](config/config.toml) cubre el
vocabulario más amplio sin habilitarlo. Consulta
[docs/configuration.md](docs/configuration.md) para la fusión, reglas,
autostart y portales de selección de archivos opcionales, y
[docs/migration-2.0.md](docs/migration-2.0.md) si vienes de 1.x.

## Documentación

- [docs/architecture.md](docs/architecture.md) — límites de módulos e invariantes.
- [docs/layout.md](docs/layout.md) — Views, Scroll, STILLPOINT, Overview y clientes flotantes.
- [docs/configuration.md](docs/configuration.md) — semántica de configuración.
- [docs/migration-2.0.md](docs/migration-2.0.md) — migración desde Maverick 1.x.
- [docs/control-operations.md](docs/control-operations.md) — protocolo de control (`control-ipc`).
- [docs/sessions.md](docs/sessions.md) — sesiones anidadas y su límite de seguridad.
- [docs/x11-input.md](docs/x11-input.md) — foco y entrada de juegos.
- [docs/performance.md](docs/performance.md) — cómo medir el WM.
- [docs/testing/native-suite.md](docs/testing/native-suite.md) y
  [docs/testing/legacy-inventory.md](docs/testing/legacy-inventory.md) — las suites de prueba.

`maverickctl` (compilaciones con control) habla con una instancia en ejecución
por su socket Unix privado: `maverickctl list`, `state`, `query tree`,
`msg view 3`, `subscribe`, `reload`, `restart`, `quit`. La selección de
instancia prefiere `--session`, luego `--name`, luego `$MAVERICK_INSTANCE`, luego
la única instancia en la pantalla. `maverickctl session` gestiona sesiones
gráficas anidadas completas; consulta [docs/sessions.md](docs/sessions.md).

## Desarrollo

```bash
cargo fmt --all -- --check
cargo check --workspace --all-targets --all-features --locked
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked
cargo test -p maverick --all-targets --no-default-features --locked
cargo test -p maverick --features control-ipc --all-targets --locked
cargo doc --workspace --no-deps
cargo xtask test all
```

El trabajo de layout, ViewNavigator y comandos se cubre con pruebas de estado
puras que no necesitan pantalla. El comportamiento de protocolo, apilado y foco
usa un servidor X aislado mediante `maverick-testkit`. Las sondas X11 reales y
los arneses manuales viven en `tests/`; lee cada uno antes de ejecutarlo. El
instalador tiene su propia suite (`installer/lint.sh`,
`python3 installer/tests/partition.py`).

La CI cubre MSRV 1.85, el workspace con Clippy estricto y ambas variantes de
features, el instalador y las campañas X11 aisladas. Consulta
[CONTRIBUTING.md](CONTRIBUTING.md) y [AGENTS.md](AGENTS.md).

## Estado

Maverick 2.0 es un release candidate (`2.0.0-rc.1`), no una versión estable
declarada. El alcance es solo Linux y X11. Hay un único layout (Scroll), como
mucho nueve Views por monitor y no hay décimo atajo de dígito. La cobertura
ICCCM/EWMH es la que el gestor necesita, no una promesa de cobertura completa
del protocolo o de las aplicaciones. El ciclo de monitores sigue el orden de
enumeración, no la dirección física. El parser TOML propio soporta un
subconjunto de TOML. La configuración, las APIs internas y la política de
presentación aún pueden cambiar.

Antes de depender de Maverick para trabajo importante, valida una sesión
desechable en la máquina objetivo: entrada y salida, abrir y cerrar
aplicaciones, foco y entrada, fullscreen, ventanas flotantes y diálogos
transitorios, cambio de View, suspensión/reanudación y cambios de monitor.

## Licencia

GPL-3.0-only. Consulta [LICENSE](LICENSE).
