# PlumaJPG — Respaldo Técnico y Estado del Proyecto

> **Última actualización verificada:** 2026-12-11
> **Versión:** `0.7.0` (Rust `edition = "2024"`)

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
| `tzim` | `1` (`jpeg-v1`) | Reempaquetado sin pérdida de JPEG baseline (tablas Huffman óptimas, verificado) |
| `mozjpeg-sys` | `2.2` (sin SIMD, con `unwinding`) | Transcodificación sin pérdida de cualquier JPEG, también progresivo (`src/lossless.rs`) |
| `egui_kittest` | `0.38` (solo tests) | Pruebas de la ventana con clics simulados |
| `rayon` | `1.12` | Paralelismo dentro de cada foto (recortes, búsquedas de croma) |
| `rfd` | `0.18` | Diálogos nativos para seleccionar archivos y carpetas |
| `ssimulacra2` | `0.5` | Métrica perceptual SSIMULACRA2 sobre RGB lineal |
| `thiserror` | `2.0` | Errores tipados (`OptimizeError`) |
| `walkdir` | `2.5` | Exploración recursiva o de primer nivel de carpetas |

**Compilación:**
- Perfil release: `opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `strip = true`. No se usa `panic = "abort"`, para que un fallo al decodificar una imagen no cierre la interfaz.
- `.cargo/config.toml` activa la instrucción FMA (`+fma`). Sin FMA, `f32::mul_add` cae a una rutina de software muy lenta; por eso `metric.rs` y su copia del desenfoque (`src/metric/blur.rs`, `gaussian.rs`, del crate `ssimulacra2`) usan `fast_mul_add`, que es FMA real con `+fma` (y en ARM64, resultados idénticos al crate) y `a * b + c` sin ella.
- **Versión compatible**: el release incluye `plumajpg-compatible(.exe)`, compilado con `RUSTFLAGS` vacío. Una foto de 61 MP: 12,9 s de CPU con FMA, 29 s compatible (antes de `fast_mul_add`, 197 s); mismo archivo de salida. Si el procesador no tiene FMA, `main.rs` lanza la versión compatible que está al lado, o muestra un aviso si falta.
- `build.rs` incrusta el ícono (`assets/icon.ico`) y los datos de versión en el `.exe` de Windows con `winresource` (usa `windres` o `rc.exe`); la ventana usa `assets/icon.png`.

---

## 3. Estructura de archivos y arquitectura

```text
├── Cargo.toml
├── Cargo.lock
├── .cargo/config.toml   # Activa FMA
├── .github/workflows/release.yml  # Compila Windows/macOS/Linux, instalador y borrador de release
├── build.rs             # Ícono y datos de versión del .exe
├── assets/              # icon.ico (exe e instalador) e icon.png (ventana y macOS)
├── installer/plumajpg.iss  # Instalador Inno Setup (por usuario, sin administrador)
├── packaging/linux/     # plumajpg.desktop y package.sh (.tar.gz, .deb y AppImage)
├── scripts/third_party_licenses.py  # Genera THIRD_PARTY_LICENSES.txt para cada plataforma
├── docs/FIRMA_SIGNPATH.md  # Pasos para activar la firma gratuita de SignPath
├── README.md
├── RESUMEN_PROYECTO.md
├── examples/
│   └── bench.rs        # Compara configuraciones midiendo la calidad de toda la imagen
└── src/
    ├── lib.rs          # Exporta los módulos públicos
    ├── main.rs         # Decide entre GUI (--gui o sin rutas) y CLI; chequeo de FMA
    ├── optimizer.rs    # Motor perceptual SSIMULACRA2 + codificación JPEG
    ├── metric.rs       # SSIMULACRA2 con la tesela original precalculada (código BSD-2 del crate ssimulacra2)
    ├── metric/blur.rs, metric/gaussian.rs  # Desenfoque del crate ssimulacra2 con fast_mul_add
    ├── metadata.rs     # Extracción/preservación EXIF, ICC, XMP y orientación
    ├── batch.rs        # Descubrimiento, planificación de nombres y lotes
    ├── cli.rs          # Parser clap y reporte por consola
    ├── gui.rs          # Interfaz gráfica egui/eframe con drag & drop
    ├── gui/compare.rs  # Vista para comparar antes y después
    ├── gui/ui_tests.rs # Pruebas de la ventana con clics simulados (egui_kittest)
    ├── i18n.rs         # Español / inglés (tr, trf!) según el idioma del sistema
    └── lossless.rs     # Transcodificación sin pérdida con mozjpeg (como jpegtran)
```

### `src/main.rs` y `src/lib.rs`
- `lib.rs` expone `batch`, `cli`, `gui`, `metadata`, `optimizer`.
- `main.rs`: con `--gui` o sin rutas abre la interfaz (`--gui RUTA` la abre con esas fotos cargadas); con rutas ejecuta la CLI.
- El programa es de consola para que la CLI funcione normal en una terminal. Al abrirse con doble clic, libera su propia ventana de consola (`FreeConsole`) y solo queda la ventana gráfica.

### `src/optimizer.rs`
- **Presets (`QualityPreset`)**: `MaxQuality` (≥ 82), `Balanced` (≥ 75, por defecto), `WebCompact` (≥ 68), `Custom(f64)` (acotado a `30..=95`).
- **Opciones (`OptimizeOptions`)**: `min_quality` 40, `max_quality` 95, `max_dimension`, `preserve_metadata`, `progressive`, `chroma` (`Auto` / `Yuv420` / `Yuv444`), `encoder` (`Mozjpeg` por defecto / `Classic`), `quant_table` (`Klein` por defecto), `keep_original_if_larger`.
- **Compresor y tablas**: medido en 12 fotos de cámara a igual calidad real, mozjpeg + tablas Klein deja archivos ~18 % más pequeños que `jpeg-encoder` con las tablas estándar. Se evaluó jpegli (libjxl v0.11.1): necesita 3–5 % más bytes que mozjpeg + Klein para la misma calidad SSIMULACRA2, por eso no se integró.
- **Peor tesela (`WORST_TILE_MARGIN` = 6)**: la búsqueda exige el percentil 20 de las teselas sobre el objetivo y, además, que la peor no quede más de 6 puntos debajo. Medido en "Uso general" con las 12 fotos de cámara (sin ningún cambio) y 37 imágenes variadas (capturas de juegos, fotogramas de anime, fotos de celular y web): el grupo variado pesa 9 % más (20,8 → 22,7 MB) y su peor zona sube de 61,6 a 67,2 (un atardecer de 64 MP con zonas grandes desenfocadas y con grano). Con márgenes de 12 y 9 casi no cambiaba nada. Por tipo de imagen, la calidad real media queda a ±1,5 puntos del objetivo en los tres usos (Máxima 82,0–83,5; Uso general 75,0–77,0; Web 69,3–71,2).
- **Croma automático más rápido (`CHROMA_PRUNE_RATIO` = 1,15)**: tras la búsqueda gruesa con 6 teselas, si una submuestra ya pesa ≥ 15 % más que la otra en la muestra de toda la foto, solo la otra se confirma con las 24 teselas. En las 12 fotos el cociente grueso cambió como mucho ~6 % al refinar; resultados idénticos byte a byte y ~20 % menos CPU (218 s → 167–178 s en el lote).
- **Calidad del color (`CHROMA_QUALITY_BOOST`)**: con mozjpeg, la tabla de croma se escala como si la calidad fuera 5 puntos mayor que la del brillo (`chroma_table`). SSIMULACRA2 pesa mucho los errores de color: a igual calidad real, +5 deja el lote 1,6 % más liviano sin empeorar la peor zona (+3 y +7 ahorran algo menos; bajar la calidad del color ahorra ~1 % pero empeora la peor zona de 69,2 a ~66). Medido también y descartado: elegir tabla de cuantización por foto (≤1,5 % con búsquedas 2–5 veces más largas) y empezar la búsqueda desde la calidad de la foto anterior (más evaluaciones, porque las fotos de un lote terminan en calidades muy distintas). El trellis de mozjpeg es ~2,5 s de los ~4,7 s de la compresión final de una foto de 61 MP; sus modos rápidos no ahorran tiempo y desactivarlo cuesta un 13 % de tamaño.
- **Búsqueda (`find_optimal_quality`)**: búsqueda binaria del `q` más bajo cuyo peor recorte cumple el objetivo. En croma `Auto` busca por separado con 4:2:0 y 4:4:4 (en paralelo) y elige la opción más liviana que cumple, comparando tamaños con una muestra de 8×8 teselas repartidas por toda la foto (no con los recortes de detalle, que favorecían 4:4:4).
- **Teselas de evaluación (`select_eval_regions`)**: imágenes de hasta 1 MP (o con un lado ≤ 512) se evalúan completas. Las más grandes usan una grilla de 6×4 teselas de 512×512 (4×6 en fotos verticales) repartidas por toda la imagen y alineadas a la grilla de 16 px de JPEG. La búsqueda usa el percentil 20 de las teselas con el objetivo menos 1,5 (`TILE_TARGET_OFFSET`), y se informa la media de las teselas como calidad estimada. En 12 fotos de 61 MP: calidad real media ~75,5 para un objetivo de 75, ninguna foto bajo 74 y la peor zona en 69,2, con el mismo peso que el método anterior de 5 recortes (que dejaba la mitad de las fotos bajo 75 y la peor zona en 65,8). Las teselas de 512 px (y no de 256) se deben a que SSIMULACRA2 es multiescala.
- **Búsqueda en dos etapas**: primero una búsqueda completa con 6 de las 24 teselas, después las 24 confirman en una ventana de ±4 alrededor (y se amplía si la respuesta queda en el borde). `metric.rs` calcula una sola vez la parte de SSIMULACRA2 que depende de la tesela original (resultado idéntico al crate). Lote de 12 fotos de 61 MP: de 84 s a ~36 s, con resultados idénticos byte a byte.
- **Codificación**: la evaluación usa la misma configuración que la pasada final (mismos píxeles); la pasada final agrega Huffman óptimo y modo progresivo (`ProgressiveBalanced` en mozjpeg).
- **Entradas no JPEG**: el perfil ICC de PNG/WebP/TIFF se conserva; la transparencia se compone sobre fondo blanco.
- **Sin pérdida (`lossless_repack`)**: si el resultado con pérdida pesa más del 85 % del original, prueba dos reescrituras del JPEG original con los mismos coeficientes: `tzim` (solo baseline, tablas Huffman óptimas, verificado) y la transcodificación de mozjpeg (`src/lossless.rs`, también para JPEG progresivos; salida progresiva con escaneos optimizados, o baseline si se desactivó *Carga progresiva*). Copia todos los marcadores (EXIF, ICC, XMP, comentarios). La de mozjpeg solo se usa si `zune-jpeg` decodifica exactamente los mismos píxeles. Los errores de libjpeg se convierten en pánico y se atrapan, así un archivo dañado no cierra el programa. En 8 copias progresivas de calidad 45 (preset Máxima): la 0.6.0 dejaba 4 sin cambios y ahorraba 4,0 % en total; ahora 7 quedan 2,7–10,2 % más livianas con los mismos píxeles (confirmado también con PIL) y el total baja 5,1 %.
- Si recomprimir no reduce y no hay versión sin pérdida, se conserva el original (`kept_original`).

### `src/metadata.rs`
- `JpegMetadata::from_jpeg_bytes`: extrae `EXIF`, `ICC`, `XMP` y la orientación EXIF (little y big endian).
- `attach_metadata`: vuelve a adjuntar los segmentos al JPEG resultante.
- `apply_orientation`: con `--strip-metadata`, aplica la rotación EXIF a los píxeles antes de quitar los metadatos.

### `src/batch.rs`
- **Formatos**: `jpg`, `jpeg`, `png`, `webp`, `tif`, `tiff`, `bmp` (salida siempre `.jpg`).
- **Planificación (`prepare_jobs`)**: evita que dos entradas escriban el mismo archivo (`foto.jpg` y `foto.png` → `foto_opt.jpg` y `foto_opt-png.jpg`; en modo carpeta `foto.jpg` y `foto-2.jpg`), nunca pisa otro archivo en modo `Overwrite` y omite los resultados de ejecuciones anteriores.
- **Modos de salida**: `Suffix` (por defecto `_opt`), `Directory`, `Overwrite`.
- **Errores en palabras simples**: cada fallo empieza con una frase corta (la que muestra la tabla), sigue con qué hacer y termina con `(Detalle: …)` técnico. Distingue disco lleno, sin permiso, archivo en uso, carpeta desconectada, foto movida, archivo dañado, formato no compatible y foto demasiado grande. La ventana resume los fallos en una línea roja con el motivo más común; si la ventana no puede abrirse (controladores de video), se muestra un diálogo.
- **Ejecución (`run_batch`)**: hilos de trabajo con un límite de memoria (60 % de la RAM libre), cancelación y reporte en vivo por archivo.
- **Estimación de memoria (`estimate_memory_cost`)**: 12 bytes por píxel de la foto + 52 bytes por píxel evaluado (las 24 teselas guardan su referencia SSIMULACRA2 precalculada: ~300 MB fijos por foto, aunque sea chica) + 2 veces el archivo + 16 MB. Medido: captura de 2 MP 351–361 MB (estimado 357), foto de 55 MP 1006 MB (estimado 1039). Antes se estimaban ~30 MB para una captura de 2 MP y 12 a la vez llegaron a 4,1 GB; ahora el mismo lote usa 3,2 GB con 3,4 GB permitidos.
- **Escritura atómica**: archivo temporal `.{nombre}.{pid}.plumatmp` y luego `rename`.
- Estados por archivo: `Optimized`, `Lossless`, `KeptOriginal`, `Failed`.

### `src/cli.rs`
- `--gui`, `RUTA...`, `-p/--preset <max|balanced|compact>`, `--target-ssim2`, `-d/--max-dim`, `-o/--output`, `--suffix`, `--overwrite`, `--strip-metadata`, `--no-progressive`, `--fast`, `--chroma <auto|yuv420|yuv444>`, `--no-recursive`, `-j/--threads`.
- Códigos de salida: `0` éxito, `1` sin imágenes por optimizar, `2` si hubo errores.

### `src/gui.rs`
- **Idioma** (`src/i18n.rs`): español si el idioma de Windows (o `LANG` en Mac/Linux) es español, inglés en otro caso; se puede fijar en *Más opciones → Idioma* y se recuerda. También se traducen los mensajes de error y los avisos de inicio. La línea de comandos sigue en español.
- Ventana `eframe`/`egui` (`1040×740`, mínimo `820×580`) con drag & drop. El tema (claro u oscuro) sigue al de Windows y se cambia con un botón pequeño.
- Diseño simple para usuarios no técnicos (2026-12-13): zona para soltar fotos, una sola pregunta "¿Para qué son las fotos?" (*Guardar o imprimir* = Máxima, *Uso general* = Equilibrado, *Web y envío* = Web), una frase que dice dónde se guardan, un botón grande "Optimizar N fotos" y un resumen "Listo: ahorraste X (Y %)" con *Abrir carpeta*.
- La búsqueda de imágenes y la preparación del lote corren fuera del hilo de la interfaz.
- Destino por defecto: carpeta nueva `PlumaJPG` dentro de la carpeta soltada (o junto al primer archivo), en modo `Directory`; los resultados que ya están ahí se omiten en la siguiente pasada.
- *Más opciones* (cerrado por defecto): dónde guardar (carpeta `PlumaJPG`, otra carpeta, sufijo en el nombre o reemplazar originales, que pide confirmación), reducir tamaño, calidad a mano (SSIMULACRA2), metadatos, conservar original, progresivo, color (croma) y velocidad (compresor).
- **Comparar antes y después** (`src/gui/compare.rs`): clic en una fila de la tabla abre las dos versiones lado a lado, decodificadas en segundo plano con la orientación EXIF aplicada. *Ajustar a la ventana* usa texturas reducidas (lado largo ≤ 1800 px); *Tamaño real (100 %)* recorta la misma zona de ambas (1 píxel de la foto = 1 píxel de pantalla) y se arrastra para moverse, con las dos sincronizadas. Clic en la vista ajustada salta al detalle en ese punto; Esc o *Volver* regresa. No se ofrece si se reemplazaron los originales.
- **Ajustes recordados**: se guardan en `%APPDATA%\PlumaJPG\ajustes.txt` (texto `clave=valor`) cada vez que cambian. "Reemplazar los originales" nunca se recuerda, y el tema solo se guarda si el usuario lo eligió (si no, sigue al de Windows).
- Resultados: barra de progreso y tabla virtualizada (Foto · Antes · Después · Ahorro · Estado, solo dibuja las filas visibles); los datos técnicos (calidad JPEG, SSIMULACRA2, resolución) aparecen al pasar el mouse sobre el estado.

---

## 4. Estado verificado

- **Tests (`cargo test --release`)**: 32 pasando, 0 fallos, en la versión normal y en la compatible (2026-12-23).
  - `batch`: mensajes de error claros (disco lleno, permisos, archivo dañado, foto movida), rutas de salida, colisiones y resultados previos, `Overwrite` seguro, modo carpeta, límite de memoria, `run_batch` completo.
  - `metadata`: orientación EXIF little/big endian.
  - `gui`: ajustes guardados y restaurados (sin recordar "Reemplazar", tema del sistema por defecto, líneas rotas ignoradas).
  - `gui::ui_tests` (clics simulados con `egui_kittest`, en la posición real de cada botón): abrir y cerrar *Más opciones*; las tres tarjetas de uso responden a clics en su texto; *Cambiar* y las opciones de destino; *Reemplazar* pide confirmación y *Cancelar* no inicia; optimizar una foto, abrir la comparación con clic en su nombre, cambiar a tamaño real, arrastrar y volver; interfaz en inglés y cambio de idioma. Encontraron dos errores: el clic sobre el nombre de la foto no abría la comparación (el texto se quedaba con el clic) y la flecha "→" no existe en la fuente incluida.
  - `lossless`: JPEG progresivo más liviano con los mismos píxeles y el EXIF intacto; archivos dañados sin cerrar el programa.
  - `i18n`: textos y formatos en el idioma elegido.
  - `optimizer`: compresión, original conservado + sin pérdida, ambos compresores, redimensionado, recortes alineados, croma Auto, tabla de croma reforzada, transparencia, perfil ICC de PNG.
- **Binario**: `target\release\plumajpg.exe` (~9,3 MB).
- **Rendimiento** (Ryzen 5 3600, 12 fotos de 61 MP): ~38–40 s el lote completo con mozjpeg y 24 teselas (~7,9 s una sola foto); 417,7 MB → 76,3 MB con calidad real media 75,4 y peor zona 69,2.

---

## 5. Posibles mejoras futuras

- Probar en un Mac y en Linux las versiones que compila GitHub Actions (no se han ejecutado).
- Activar la firma de SignPath cuando aprueben el proyecto (`docs/FIRMA_SIGNPATH.md`).
- Detección de memoria libre en macOS (hoy asume 4 GiB).
- Probar los paquetes `.deb` y AppImage en un Linux real (GitHub Actions los instala y ejecuta `--version`).
