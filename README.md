# Reproductor

Reproductor de música para Windows hecho en Rust, pensado para gastar muy poca RAM: **unos 30 MB mientras suena**. Toca los archivos de tu PC y también YouTube. Sin Electron ni navegador interno.

![Ventana del reproductor](assets/captura.png)

## Qué hace

- Música local: MP3, M4A, FLAC y WAV. También reconoce AAC, WMA, OGG y OPUS, sin probar todavía; dependen de los códecs de Windows.
- Búsqueda en YouTube, o pega el enlace de un video o una lista.
- Aleatorio, repetir todas o una, anterior y siguiente, cola (clic derecho en una canción).
- Ordenar por nombre, fecha, tamaño, tipo o carpeta; en YouTube, por relevancia, nombre, canal o duración.
- Filtro instantáneo y teclas multimedia del teclado.

## Instalar

1. Descarga `reproductor-windows-x64.zip` desde la sección **Releases** y descomprímelo.
2. Abre `reproductor.exe`. No necesita instalación.

Para tenerlo en el menú Inicio, abre PowerShell en esa carpeta:

```powershell
powershell -ExecutionPolicy Bypass -File instalar.ps1
```

Se quita con el mismo comando y `-Desinstalar` al final. El programa no está firmado, así que Windows puede mostrar un aviso la primera vez.

### Para usar YouTube

- **[yt-dlp](https://github.com/yt-dlp/yt-dlp):** el programa ofrece descargarlo la primera vez que buscas y comprueba su SHA-256.
- **[Node.js](https://nodejs.org) o [Deno](https://deno.com):** yt-dlp necesita uno de los dos para la mayoría de los videos.

Si YouTube deja de funcionar, casi siempre se arregla actualizando yt-dlp:

```powershell
.\yt-dlp.exe -U
```

## Atajos

| Tecla | Acción |
|---|---|
| Espacio | Reproducir o pausar |
| ← / → | Retroceder o avanzar 5 s |
| Ctrl + ← / → | Canción anterior o siguiente |
| S / R / O | Aleatorio / repetir / ordenar |
| Ctrl + 1 / 2 / 3 | Mi música / YouTube / Cola |
| Ctrl + F | Ir al cuadro de búsqueda |

## Consumo de RAM

Medido en Windows 11 (conjunto de trabajo del proceso):

| Situación | RAM |
|---|---|
| Recién abierto | 18 MB |
| Música local | 27-38 MB |
| YouTube sonando | 30-32 MB |

Al buscar o cargar una canción de YouTube se abren yt-dlp y Node durante unos segundos, con picos de unos 390 MB. Se cierran al terminar.

## Compilar

Hace falta [Rust](https://rustup.rs). Con el toolchain GNU no se necesita Visual Studio:

```powershell
rustup toolchain install stable-x86_64-pc-windows-gnu
cargo +stable-x86_64-pc-windows-gnu build --release
```

El programa queda en `target\release\reproductor.exe`. Si la ruta de la carpeta es muy larga, la compilación puede fallar; usa una corta como `C:\src\reproductor`.

| Archivo | Contenido |
|---|---|
| `src/main.rs` | Ventana, dibujo y reproducción (Win32 y Media Foundation) |
| `src/playlist.rs` | Cola, aleatorio, repetir y ordenar |
| `src/sources.rs` | Carpetas locales y YouTube |
| `build.rs` | Incrusta el ícono en el `.exe` |

## Privacidad

No hay cuentas ni telemetría. Los ajustes se guardan en `config.txt`, junto al programa, e incluyen la ruta de tu carpeta de música. Las últimas canciones de YouTube (unas 10) quedan en `%TEMP%\reproductor-rust`.

## Aviso

Proyecto independiente, sin relación con YouTube ni Google. Descargar o reproducir contenido fuera de su página o app puede ir contra sus condiciones de uso; respeta los derechos de autor.

## Licencia

[MIT](LICENSE). yt-dlp es un proyecto aparte, con su propia licencia, y no se incluye aquí.
