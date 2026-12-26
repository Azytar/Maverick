# Atajos de teclado

[Maverick](../README.es.md) · [English](controls.md)

`Super` es Mod4, normalmente la tecla Windows. La tabla recoge los atajos predeterminados.

| acción | atajo |
| --- | --- |
| Terminal (`alacritty`) | `Super+Return` |
| Lanzador de comando / entrada de escritorio (`rofi`) | `Super+Shift+P` / `Super+P` |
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
| Agrupar con la columna izquierda / derecha | `Super+Alt+H` / `L` |
| Separar en una columna a la izquierda / derecha | `Super+Alt+Shift+H` / `L` |
| Recentrar columna enfocada | `Super+T` |
| Recargar la configuración | `Super+Ctrl+R` |
| Reiniciar | `Super+Shift+R` o `Super+F5` |
| Salir | `Super+Shift+Q` |
| Enfocar el siguiente monitor / enviarle la ventana | `Super+Tab` / `Super+Shift+Tab` |
| Overview alternar / entrar / siguiente / anterior | `Super+O` / `Super+E` / `Super+N` / `Super+Shift+O` |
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

## Recuperar un flotante sobre pantalla completa

Con `focus_layer` puedes traer el último flotante al frente y volver a la
aplicación con otra pulsación. El juego o vídeo conserva la pantalla completa.
`cycle_float:next` y `cycle_float:prev` recorren los flotantes en orden estable.
`toggle_float_visibility` oculta o muestra los de la View actual. Los diálogos
de la aplicación en pantalla completa siguen accesibles.

Los atajos son opcionales. Para probar `Super+Espacio`, añade
`inherit_keybindings = true` a tu sección `[general]` si usas los atajos
compilados y agrega esta entrada al final del archivo.

```toml
[[keybindings]]
key = "Mod4+space"
action = "focus_layer"
repeat = false
```

En `[floating]`, `fullscreen = "on_demand"` es el valor predeterminado.
Con `"always"` los flotantes permanecen encima y con `"hidden"` se quedan
debajo. Puedes fijar solo un reproductor mediante `above_fullscreen = true`
en su regla. Consulta los [ejemplos](configuration.md#floating-layer)
y aplica los cambios con `maverick reload`.
