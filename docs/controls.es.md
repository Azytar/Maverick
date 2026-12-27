# Atajos de teclado

[Maverick](../README.es.md) · [English](controls.md)

`Super` es Mod4, normalmente la tecla Windows. La tabla recoge los atajos predeterminados.

| acción | atajo |
| --- | --- |
| Terminal (`alacritty`) | `Super+Return` |
| Lanzador de comando / entrada de escritorio (`rofi`) | `Super+Shift+P` / `Super+P` |
| Cerrar ventana enfocada | `Super+Shift+C` |
| Alternar flotante | `Super+Shift+Space` |
| Cambiar el foco entre mosaico y flotantes | `Super+Space` |
| Ocultar o mostrar los flotantes del escritorio actual | `Super+Ctrl+Space` |
| Flotante siguiente / anterior | `Super+Ctrl+Tab` / `Super+Ctrl+Shift+Tab` |
| Alternar fullscreen / maximizar | `Super+Shift+F` / `Super+Shift+M` |
| Restaurar layout | `Super+Shift+Escape` |
| Foco izquierda / abajo / arriba / derecha | `Super+H` / `J` / `K` / `L` |
| Mover ventana izquierda / abajo / arriba / derecha | `Super+Shift+H` / `J` / `K` / `L` |
| Nueva columna | `Super+Shift+Return` |
| Encoger / crecer columna | `Super+Ctrl+H` / `L` |
| Encoger / crecer altura de fila | `Super+Ctrl+J` / `K` |
| Colapsar columna | `Super+Ctrl+C` |
| Reiniciar altura de fila / igualar filas | `Super+Ctrl+W` / `E` |
| Agrupar con la columna izquierda / derecha | `Super+Alt+H` / `L` |
| Separar en una columna a la izquierda / derecha | `Super+Alt+Shift+H` / `L` |
| Recentrar columna enfocada | `Super+T` |
| Recargar la configuración | `Super+Ctrl+R` |
| Reiniciar | `Super+Shift+R` o `Super+F5` |
| Salir | `Super+Shift+Q` |
| Enfocar el siguiente monitor / enviarle la ventana | `Super+Tab` / `Super+Shift+Tab` |
| Overview · alternar / enfocar la columna elegida y salir / siguiente / anterior | `Super+O` / `Super+E` / `Super+N` / `Super+Shift+O` |
| Desplazamiento de página derecha / izquierda | `Super+]` / `[` |
| Seleccionar View / enviar ventana a View | `Super+1..9` / `Super+Shift+1..9` |

`Super+J` / `K` recorren las filas de la columna enfocada. `Super+Ctrl+J` / `K`
redimensionan la fila enfocada. Moverse horizontalmente por una columna de una
sola ventana intercambia las columnas. Consume agrupa la ventana con la columna
vecina. Expel la separa en una columna nueva. Ambas acciones conservan el
ancho de las demás columnas. Los atajos se resuelven con el layout XKB activo.

`view_next`, `view_prev`, `view_create` y `view_remove` no tienen atajo por
defecto. Puedes asignarlos en `[[keybindings]]`. Para seleccionar una View
por su posición, usa una acción como `view:3`. Las posiciones empiezan en 1.

## Ventanas flotantes

Pulsa `Super+Shift+Space` para convertir una ventana en flotante o devolverla al
mosaico. Con `Super+Space` recuperas el último flotante, incluso sobre un juego
a pantalla completa. Vuelve a pulsarlo para devolver el foco al juego.

Si varios flotantes se superponen en Overview, recórrelos con `Super+Ctrl+Tab`.
Pulsa `Super+O` para salir con la ventana elegida. Con `Super+Ctrl+Space` puedes
ocultar todos los flotantes independientes del escritorio actual. Los diálogos
del mosaico siguen disponibles. Los flotantes conservan su posición al reaparecer.

En `[floating]`, el ajuste predeterminado `fullscreen = "on_demand"` permite
traer un flotante al frente sobre una aplicación a pantalla completa. Con
`"always"` los flotantes permanecen encima y con `"hidden"` quedan debajo.
Puedes fijar un reproductor mediante `above_fullscreen = true` en su regla.

Si usas un mapa de teclas propio, copia los atajos que te falten de
[config/floating.toml](../config/floating.toml). Consulta la
[configuración de flotantes](configuration.md#floating-layer) para ajustar
su comportamiento en pantalla completa.
