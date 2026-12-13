# PlumaJPG

**[Español](#español) · [English](#english)**

---

## Español

Optimizador perceptual de imágenes JPEG escrito en Rust: reduce mucho el peso de tus fotos manteniendo la calidad visual.

### Qué hace
- **Búsqueda perceptual (`SSIMULACRA2`)**: en lugar de aplicar una calidad fija a todas las fotos, busca para cada una la calidad mínima (`q`) que mantiene la fidelidad visual por encima del umbral del preset elegido.
- **Compresor mozjpeg (`mozjpeg-rs`)**: cuantización trellis, *deringing* y tablas de cuantización perceptuales (Klein), con el color 5 puntos de calidad por encima del brillo, y salida JPEG progresiva estándar compatible con cualquier visor. En 12 fotos de cámara deja archivos ~18 % más pequeños que un compresor JPEG estándar con la misma calidad real (medida en toda la imagen). Con `--fast` (o "Velocidad: Más rápido" en *Más opciones*) usa `jpeg-encoder`: unas 2 veces más veloz en lote, archivos ~12 % más grandes.
- **Evaluación de toda la foto**: mide la calidad en 24 teselas de 512 px repartidas por toda la imagen, así ninguna zona queda sin revisar y la calidad sale pareja entre fotos. Compara el croma 4:2:0 contra 4:4:4 con una muestra de toda la foto.
- **Optimización sin pérdida (`tzim`)**: si recomprimir no compensa, reescribe la codificación interna del JPEG original (tablas Huffman óptimas) sin tocar un solo píxel, y lo verifica con un segundo decodificador antes de usarlo.
- **Preservación de metadatos (`img-parts`)**: conserva `EXIF`, perfil de color `ICC` y `XMP` (o aplica la orientación EXIF a los píxeles si eliges `--strip-metadata`).
- **Redimensionado opcional**: reduce imágenes que superen un lado largo máximo con filtro `Lanczos3`.
- **Procesamiento por lotes**: usa todos los núcleos, con un límite de memoria para fotos muy grandes.
- **Protección de originales**: nunca pisa otro archivo; si un JPEG ya estaba optimizado conserva el original (o su versión sin pérdida); en modo `--overwrite` reemplaza de forma atómica y la interfaz pide confirmación.

### Formatos de entrada
`JPG/JPEG`, `PNG`, `WebP`, `TIFF`, `BMP` (salida siempre en `.jpg`).

### Descarga
Descarga `plumajpg.exe` (Windows x64) desde la página de [Releases](https://github.com/OberonRey/PlumaJPG/releases). Requiere un procesador con la instrucción FMA (Intel 2013+ / AMD 2012+).

### Uso

**Interfaz gráfica**: abre `plumajpg.exe` con doble clic (o ejecútalo con `--gui`). Arrastra fotos o carpetas a la ventana, elige para qué son (*Guardar o imprimir*, *Uso general* o *Web y envío*) y pulsa *Optimizar*. Las fotos optimizadas se guardan en una carpeta nueva `PlumaJPG` junto a las originales; el resto de los ajustes está en *Más opciones*. Al terminar, haz clic en una foto de la tabla para comparar el antes y el después lado a lado, ajustada a la ventana o a tamaño real (100 %). La app recuerda tus ajustes para la próxima vez.

**Línea de comandos**:
```powershell
# Optimizar una carpeta completa con el preset Equilibrado (SSIMULACRA2 >= 75)
.\plumajpg.exe C:\ruta\a\fotos

# Guardar en otra carpeta, con lado largo máximo de 2048 px y calidad máxima
.\plumajpg.exe C:\ruta\a\fotos --preset max --max-dim 2048 --output C:\ruta\salida

# Ver todas las opciones
.\plumajpg.exe --help
```

### Compilar desde el código fuente
```powershell
cargo test --release
cargo build --release
```

Se compila con la instrucción FMA del procesador (`.cargo/config.toml`), que hace la métrica SSIMULACRA2 unas 45 veces más rápida.

Para comparar configuraciones del compresor sobre una carpeta de fotos (mide la calidad de toda la imagen, no solo de los recortes):

```powershell
cargo run --release --example bench -- C:\ruta\fotos mozjpeg:klein classic:standard
```

### Licencia
MIT (ver [LICENSE](LICENSE)). Las bibliotecas incluidas conservan sus propias licencias; el archivo `THIRD_PARTY_LICENSES.txt` del release las reúne.

---

## English

Perceptual JPEG optimizer written in Rust: it shrinks your photos a lot while keeping their visual quality.

### What it does
- **Perceptual search (`SSIMULACRA2`)**: instead of using one fixed quality for every photo, it finds, for each photo, the lowest JPEG quality (`q`) that keeps visual fidelity above the chosen preset's threshold.
- **mozjpeg encoder (`mozjpeg-rs`)**: trellis quantization, deringing and perceptual quantization tables (Klein) with color kept 5 quality points above brightness, producing standard progressive JPEGs that open in any viewer. On 12 camera photos it produces files ~18% smaller than a standard JPEG encoder at the same real quality (measured over the whole image). With `--fast` (or "Compresor: Rápido" in the app) it uses `jpeg-encoder`: about 2x faster for batches, files ~12% larger.
- **Whole-photo evaluation**: quality is measured on 24 tiles of 512 px spread over the entire image, so no area goes unchecked and quality stays even across photos. 4:2:0 vs 4:4:4 chroma is compared on a sample of the whole photo.
- **Lossless optimization (`tzim`)**: when recompressing doesn't pay off, it rewrites the original JPEG's entropy coding (optimal Huffman tables) without changing a single pixel, and verifies the result with a second decoder before using it.
- **Metadata preservation (`img-parts`)**: keeps `EXIF`, `ICC` color profile and `XMP` (or applies the EXIF orientation to the pixels when you choose `--strip-metadata`).
- **Optional resizing**: downsizes images whose long side exceeds a maximum, with a `Lanczos3` filter.
- **Batch processing**: uses every CPU core, with a memory limit for very large photos.
- **Original protection**: never overwrites an unrelated file; if a JPEG was already optimized it keeps the original (or its lossless version); `--overwrite` replaces files atomically and the app asks for confirmation.

### Input formats
`JPG/JPEG`, `PNG`, `WebP`, `TIFF`, `BMP` (output is always `.jpg`).

### Download
Get `plumajpg.exe` (Windows x64) from the [Releases](https://github.com/OberonRey/PlumaJPG/releases) page. Requires a CPU with the FMA instruction (Intel 2013+ / AMD 2012+).

### Usage

**Desktop app**: double-click `plumajpg.exe` (or run it with `--gui`). Drag photos or folders into the window, choose what they are for (*Guardar o imprimir*, *Uso general* or *Web y envío*) and press *Optimizar* (the interface is in Spanish). Optimized photos go into a new `PlumaJPG` folder next to the originals; every other setting is under *Más opciones*. When it finishes, click a photo in the table to compare before and after side by side, fitted to the window or at real size (100%). The app remembers your settings for next time.

**Command line**:
```powershell
# Optimize a whole folder with the Balanced preset (SSIMULACRA2 >= 75)
.\plumajpg.exe C:\path\to\photos

# Save to another folder, long side up to 2048 px, maximum quality
.\plumajpg.exe C:\path\to\photos --preset max --max-dim 2048 --output C:\path\to\output

# Show every option
.\plumajpg.exe --help
```

### Build from source
```powershell
cargo test --release
cargo build --release
```

The build enables the CPU's FMA instruction (`.cargo/config.toml`), which makes the SSIMULACRA2 metric about 45x faster.

To compare encoder settings on a folder of photos (scores the whole image, not just the crops):

```powershell
cargo run --release --example bench -- C:\path\to\photos mozjpeg:klein classic:standard
```

### License
MIT (see [LICENSE](LICENSE)). Bundled libraries keep their own licenses; the release's `THIRD_PARTY_LICENSES.txt` collects them.
