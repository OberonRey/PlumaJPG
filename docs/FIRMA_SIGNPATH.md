# Firma de código gratuita con SignPath

Sin firma, Windows SmartScreen puede mostrar "Windows protegió su PC" al abrir `plumajpg.exe`.
SignPath Foundation firma gratis proyectos de código abierto. El flujo de GitHub Actions
(`.github/workflows/release.yml`) ya tiene el paso de firma: se activa solo cuando el
repositorio tiene las credenciales de SignPath.

## 1. Solicitar el programa

1. Lee las condiciones en <https://signpath.org/terms> y solicita el programa desde
   <https://signpath.org/>. PlumaJPG cumple lo principal: licencia MIT (aprobada por la OSI),
   código propio sin partes privativas, compilación en GitHub Actions y versiones publicadas.
2. Activa la verificación en dos pasos en GitHub y en SignPath (es obligatoria).

## 2. Configurar SignPath (cuando aprueben el proyecto)

1. Instala la aplicación de SignPath en el repositorio `OberonRey/PlumaJPG`.
2. Crea el proyecto y su política de firma `release-signing`.
3. En la configuración del artefacto (artifact configuration), el paquete que llega es un `.zip`
   con `plumajpg.exe` y `plumajpg-compatible.exe` en la raíz. Firma los dos y exige los metadatos
   de producto `PlumaJPG` (los dos ejecutables ya los traen).
4. Crea un token de API para un usuario con permiso de envío (submitter).

## 3. Conectar GitHub

En GitHub: *Settings → Secrets and variables → Actions*.

- Secreto `SIGNPATH_API_TOKEN`: el token de API.
- Variables `SIGNPATH_ORGANIZATION_ID`, `SIGNPATH_PROJECT_SLUG` y `SIGNPATH_SIGNING_POLICY_SLUG`.

Desde ese momento, cada etiqueta `vX.Y.Z` compila, envía los ejecutables a SignPath, espera tu
aprobación en SignPath y arma el `.zip` y el instalador con los ejecutables firmados.

## 4. Texto que SignPath exige en el README

Cuando la firma esté activa, agrega esta sección al README y a las notas de cada versión:

```markdown
## Política de firma de código

Free code signing provided by [SignPath.io](https://signpath.io), certificate by
[SignPath Foundation](https://signpath.org).

- Autor, revisor y aprobador: [OberonRey](https://github.com/OberonRey)

Privacidad: PlumaJPG no se conecta a internet ni envía datos. Todo el procesamiento ocurre en tu
computador.
```
