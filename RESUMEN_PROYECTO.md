# PlumaJPG — Respaldo Técnico y Estado del Proyecto

> **Última actualización verificada:** 2026-12-11
> **Versión:** `0.1.0` (Rust `edition = "2024"`)

Este documento resume la arquitectura, funcionalidades, decisiones técnicas y estado actual de **PlumaJPG** para facilitar la continuidad del desarrollo.

---

## 1. Propósito del proyecto

**PlumaJPG** es un optimizador perceptual de imágenes JPEG escrito en Rust.
En lugar de comprimir todas las imágenes con una calidad fija, busca para cada foto la calidad JPEG mínima que mantiene la fidelidad visual por encima de un umbral perceptual medido con **SSIMULACRA2**.

---

## 2. Stack y dependencias (`Cargo.toml`)

| Crate | Versión | Uso principal |
|---|---|---|
| `clap` | `4.6` (`derive`) | Interfaz de línea de comandos (CLI) |
| `eframe` | `0.38` (`accesskit`, `clipboard`, `default_fonts`, `glow`, `system_fonts`) | Aplicación de escritorio nativa (`egui`) |
| `image` | `0.25` (`bmp`, `jpeg`, `png`, `rayon`, `tiff`, `webp`) | Decodificación de imágenes y redimensionado `Lanczos3` |
| `img-parts` | `0.4` | Lectura y re-inyección de segmentos `EXIF`, `ICC` y `XMP` |
| `mozjpeg-rs` | `0.9` | Compresor principal: algoritmos de mozjpeg (trellis, *deringing*) en Rust puro |
| `jpeg-encoder` | `0.7` (`simd`) | Compresor "Rápido" (`--fast`) |
| `tzim` | `1` (`jpeg-v1`) | Reempaquetado sin pérdida de JPEG (tablas Huffman óptimas, verificado) |
| `rayon` | `1.12` | Paralelismo dentro de cada foto (recortes, búsquedas de croma) |
| `rfd` | `0.18` | Diálogos nativos para seleccionar archivos y carpetas |
| `ssimulacra2` | `0.5` | Métrica perceptual SSIMULACRA2 sobre RGB lineal |
| `thiserror` | `2.0` | Errores tipados (`OptimizeError`) |
| `walkdir` | `2.5` | Exploración recursiva o de primer nivel de carpetas |

**Compilación:**
- Perfil release: `opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `strip = true`. No se usa `panic = "abort"`, para que un fallo al decodificar una imagen no cierre la interfaz.
- `.cargo/config.toml` activa la instrucción FMA (`+fma`): sin ella SSIMULACRA2 es ~45 veces más lento en Windows. `main.rs` muestra un mensaje claro y sale si el procesador no tiene FMA (Intel 2013+ / AMD 2012+).

---

## 3. Estructura de archivos y arquitectura

```text
├── Cargo.toml
├── Cargo.lock
├── .cargo/config.toml   # Activa FMA
├── README.md
├── RESUMEN_PROYECTO.md
├── examples/
│   └── bench.rs        # Compara configuraciones midiendo la calidad de toda la imagen
└── src/
    ├── lib.rs          # Exporta los módulos públicos
    ├── main.rs         # Decide entre GUI (--gui o sin rutas) y CLI; chequeo de FMA
    ├── optimizer.rs    # Motor perceptual SSIMULACRA2 + codificación JPEG
    ├── metadata.rs     # Extracción/preservación EXIF, ICC, XMP y orientación
    ├── batch.rs        # Descubrimiento, planificación de nombres y lotes
    ├── cli.rs          # Parser clap y reporte por consola
    └── gui.rs          # Interfaz gráfica egui/eframe con drag & drop
```

### `src/main.rs` y `src/lib.rs`
- `lib.rs` expone `batch`, `cli`, `gui`, `metadata`, `optimizer`.
- `main.rs`: con `--gui` o sin rutas abre la interfaz (`--gui RUTA` la abre con esas fotos cargadas); con rutas ejecuta la CLI.
- El programa es de consola para que la CLI funcione normal en una terminal. Al abrirse con doble clic, libera su propia ventana de consola (`FreeConsole`) y solo queda la ventana gráfica.

### `src/optimizer.rs`
- **Presets (`QualityPreset`)**: `MaxQuality` (≥ 82), `Balanced` (≥ 75, por defecto), `WebCompact` (≥ 68), `Custom(f64)` (acotado a `30..=95`).
- **Opciones (`OptimizeOptions`)**: `min_quality` 40, `max_quality` 95, `max_dimension`, `preserve_metadata`, `progressive`, `chroma` (`Auto` / `Yuv420` / `Yuv444`), `encoder` (`Mozjpeg` por defecto / `Classic`), `quant_table` (`Klein` por defecto), `keep_original_if_larger`.
- **Compresor y tablas**: medido en 12 fotos de cámara a igual calidad real, mozjpeg + tablas Klein deja archivos ~18 % más pequeños que `jpeg-encoder` con las tablas estándar. Se evaluó jpegli (libjxl v0.11.1): necesita 3–5 % más bytes que mozjpeg + Klein para la misma calidad SSIMULACRA2, por eso no se integró.
- **Búsqueda (`find_optimal_quality`)**: búsqueda binaria del `q` más bajo cuyo peor recorte cumple el objetivo. En croma `Auto` busca por separado con 4:2:0 y 4:4:4 (en paralelo) y elige la opción más liviana que cumple, comparando tamaños con una muestra de 8×8 teselas repartidas por toda la foto (no con los recortes de detalle, que favorecían 4:4:4).
- **Recortes de evaluación (`select_eval_regions`)**: imágenes de hasta 1 MP (o con un lado ≤ 512) se evalúan completas. Las más grandes usan hasta 5 recortes de 512×512 alineados a la grilla de 16 px de JPEG: el centro, las 3 zonas con más detalle y la más lisa. Con 256 px la calidad real de la foto completa quedaba en ~73,9 para un objetivo de 75; con 512 px queda en ~75.
- **Codificación**: la evaluación usa la misma configuración que la pasada final (mismos píxeles); la pasada final agrega Huffman óptimo y modo progresivo (`ProgressiveBalanced` en mozjpeg).
- **Entradas no JPEG**: el perfil ICC de PNG/WebP/TIFF se conserva; la transparencia se compone sobre fondo blanco.
- **Sin pérdida (`lossless_repack`)**: si el resultado con pérdida pesa más del 85 % del original, intenta reempaquetar el JPEG original con `tzim` (mismos coeficientes, tablas Huffman óptimas, verificado con un segundo decodificador) y se queda con lo más chico. Solo aplica a JPEG baseline.
- Si recomprimir no reduce y no hay versión sin pérdida, se conserva el original (`kept_original`).

### `src/metadata.rs`
- `JpegMetadata::from_jpeg_bytes`: extrae `EXIF`, `ICC`, `XMP` y la orientación EXIF (little y big endian).
- `attach_metadata`: vuelve a adjuntar los segmentos al JPEG resultante.
- `apply_orientation`: con `--strip-metadata`, aplica la rotación EXIF a los píxeles antes de quitar los metadatos.

### `src/batch.rs`
- **Formatos**: `jpg`, `jpeg`, `png`, `webp`, `tif`, `tiff`, `bmp` (salida siempre `.jpg`).
- **Planificación (`prepare_jobs`)**: evita que dos entradas escriban el mismo archivo (`foto.jpg` y `foto.png` → `foto_opt.jpg` y `foto_opt-png.jpg`; en modo carpeta `foto.jpg` y `foto-2.jpg`), nunca pisa otro archivo en modo `Overwrite` y omite los resultados de ejecuciones anteriores.
- **Modos de salida**: `Suffix` (por defecto `_opt`), `Directory`, `Overwrite`.
- **Ejecución (`run_batch`)**: hilos de trabajo con un límite de memoria (60 % de la RAM libre, estimado por foto según sus dimensiones), cancelación y reporte en vivo por archivo.
- **Escritura atómica**: archivo temporal `.{nombre}.{pid}.plumatmp` y luego `rename`.
- Estados por archivo: `Optimized`, `Lossless`, `KeptOriginal`, `Failed`.

### `src/cli.rs`
- `--gui`, `RUTA...`, `-p/--preset <max|balanced|compact>`, `--target-ssim2`, `-d/--max-dim`, `-o/--output`, `--suffix`, `--overwrite`, `--strip-metadata`, `--no-progressive`, `--fast`, `--chroma <auto|yuv420|yuv444>`, `--no-recursive`, `-j/--threads`.
- Códigos de salida: `0` éxito, `1` sin imágenes por optimizar, `2` si hubo errores.

### `src/gui.rs`
- Ventana `eframe`/`egui` (`1040×740`, mínimo `820×580`) con drag & drop, temas Oscuro y Claro.
- La búsqueda de imágenes y la preparación del lote corren fuera del hilo de la interfaz.
- Tarjetas: *Calidad visual*, *Tamaño máximo*, *Dónde guardar*. "Reemplazar" pide confirmación.
- *Ajustes avanzados*: metadatos, progresivo, conservar original, croma y compresor (`Máximo` / `Rápido`).
- Resultados: KPIs en vivo, barra de progreso y tabla virtualizada (solo dibuja las filas visibles).

---

## 4. Estado verificado

- **Tests (`cargo test --release`)**: 18 pasando, 0 fallos (2026-12-11).
  - `batch`: rutas de salida, colisiones y resultados previos, `Overwrite` seguro, modo carpeta, límite de memoria, `run_batch` completo.
  - `metadata`: orientación EXIF little/big endian.
  - `optimizer`: compresión, original conservado + sin pérdida, ambos compresores, redimensionado, recortes alineados, croma Auto, transparencia, perfil ICC de PNG.
- **Binario**: `target\release\plumajpg.exe` (~9,3 MB).
- **Rendimiento** (Ryzen 5 3600, 12 fotos de 61 MP): ~26 s el lote completo con mozjpeg, ~14 s con `--fast`; 417,7 MB → 76,8 MB.

---

## 5. Posibles mejoras futuras

- Persistencia de ajustes de la GUI entre sesiones.
- Vista previa comparativa antes/después.
- `open_output_folder()` multiplataforma (hoy usa `explorer`, solo Windows).
- Detección de memoria libre en macOS (hoy asume 4 GiB).
- Reempaquetado sin pérdida para JPEG progresivos (hoy solo baseline).
