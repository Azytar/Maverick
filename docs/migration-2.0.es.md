# Migrar de Maverick 1.x a 2.0

[Maverick](../README.es.md) · [English](migration-2.0.md)

Conserva el binario anterior y una copia de tu TOML hasta comprobar que puedes
iniciar sesión con la nueva versión. El [instalador](../installer/README.md)
te permite mantener la configuración actual.

## 1. Valida una copia

Copia tu archivo de configuración a un directorio de trabajo. Si usas una ruta
personalizada, cambia la primera línea. Ejecuta la validación con Maverick 2.0.

```sh
config_dir="${XDG_CONFIG_HOME:-$HOME/.config}/maverick"
cp -i "$config_dir/config.toml" ./config-2.0.toml
maverick --build-info
maverick --check-config ./config-2.0.toml
```

El [archivo de ejemplo de 1.1.1](https://github.com/Azytar/Maverick/blob/v1.1.1/config/config.toml)
produce dos advertencias y tres errores de atajos. Edita la copia y repite la
validación hasta que termine sin errores ni advertencias.

| En 1.1.1 | Qué hacer en 2.0 |
| --- | --- |
| `theme` en `[general]` | Elimina el ajuste. Conserva los colores de los bordes en `[colors]`. |
| `accordion_boost` en `[general]` | Elimínalo. Usa `Super+Ctrl+H` y `Super+Ctrl+L` para ajustar el ancho. |
| `Super+T` con `layout:column` | Usa `action = "center_focused_column"` para centrar la columna o elimina el atajo. |
| `Super+Z` y `Super+Shift+Z` con `viewport_zoom` | Elimina los dos bloques `[[keybindings]]` completos. Overview tiene su propia escala. |

Si personalizaste tu archivo, revisa también las acciones retiradas `set_layout`
y `view_return`. La escala mínima de Overview se llama `overview_min_scale`.
El nombre anterior, `overview_zoom_min`, sigue siendo válido.

## 2. Revisa los atajos

Un mapa de teclas propio sustituye al predeterminado. Para heredar los atajos
nuevos, añade `inherit_keybindings = true` a tu sección `[general]`. Tus
asignaciones tienen prioridad. También puedes copiar solo los atajos que te
interesen de [floating.toml](../config/floating.toml).

| Acción | Atajo predeterminado |
| --- | --- |
| Reducir o aumentar la altura de la fila | `Super+Ctrl+J` o `Super+Ctrl+K` |
| Contraer la columna, antes con `Super+Ctrl+J` | `Super+Ctrl+C` |
| Restablecer la altura o igualar las filas | `Super+Ctrl+W` o `Super+Ctrl+E` |
| Cambiar el foco entre el mosaico y los flotantes | `Super+Space` |
| Ocultar o mostrar los flotantes del escritorio actual | `Super+Ctrl+Space` |
| Recorrer los flotantes en ambos sentidos | `Super+Ctrl+Tab` o `Super+Ctrl+Shift+Tab` |

Comprueba si tu método de entrada ya usa `Super+Space`. Consulta la
[lista completa de atajos](controls.es.md) antes de elegir otra combinación.

## 3. Actualiza los scripts

Sustituye `maverickctl reload` por `maverick reload` y `maverickctl restart`
por `maverick restart`. Ambos envían una solicitud asíncrona a la pantalla
indicada por `DISPLAY`. El código de salida confirma el envío al servidor X.

Se retiraron el socket de control, las consultas JSON y las suscripciones.
Para consultar las ventanas gestionadas puedes usar `xprop -root _NET_CLIENT_LIST`.
El instalador ya no acepta `--minimal` ni `--with-control`.

En `[autostart]`, deja en `commands` los programas que deben seguir abiertos
al reiniciar Maverick. Usa `managed` para los procesos en primer plano que
Maverick debe detener y volver a iniciar. Evita repetir un programa en ambas listas.

## 4. Inicia una sesión nueva

Cuando la copia pase la validación, guarda el archivo original como respaldo
y coloca la copia en su lugar. Cierra la sesión X11 y vuelve a entrar.
**`maverick restart` vuelve a ejecutar el mismo binario de la sesión actual**,
incluso si ya instalaste otra versión en el disco.

Comprueba el foco, los atajos, las ventanas flotantes y los monitores. Si
necesitas volver a 1.1.1, restaura juntos el ejecutable y el TOML originales
e inicia otra sesión X11.

Para cambios en la API de Rust y el formato de reinicio, consulta la
[referencia técnica en inglés](migration-2.0.md#rust-api).
