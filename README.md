<div align="center">

<img src="crates/app/assets/icon-256.png" alt="DbRuster logo" width="128">

# DbRuster

### Gestor de bases de datos multi-motor · ligero · rápido

Escrito en **Rust** para consumir poca RAM y arrancar en milisegundos — sin JVM,
sin Electron y sin depender de un navegador.

</div>

<p align="center">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-1.94%2B-dea584?logo=rust&logoColor=white">
  <img alt="License" src="https://img.shields.io/badge/license-MIT-4ade80">
  <img alt="Estado" src="https://img.shields.io/badge/estado-MVP%20usable-7c9cff">
  <img alt="Plataformas" src="https://img.shields.io/badge/plataformas-Linux%20·%20Windows-9ca3af">
</p>

---

## ✨ Características

- 🗄️ **Seis motores** en una sola interfaz: PostgreSQL, MySQL/MariaDB, SQLite,
  SQL Server, MongoDB y Redis, con selector visual de motores (logos y buscador).
- ⚡ **Ligero**: objetivo de < 100 MB de RAM en reposo con una conexión, y
  resultados en una única vista de tabla virtualizada (solo se dibuja lo visible)
  con **carga progresiva al desplazarse** hacia abajo.
- 🚀 **Rápido**: todo el stack en Rust; sin JVM ni WebView.
- 🧭 **Explorador de objetos** perezoso con búsqueda, chips de color por tipo y
  doble clic para ver los datos de una tabla.
- ✍️ **Editor SQL** con pestañas, numeración de líneas, resaltado de sintaxis,
  botones de copiar/cortar/pegar, **autocompletado** de palabras clave,
  funciones, tipos de dato, tablas y columnas, y **validación de sintaxis en
  vivo por motor**: subraya la palabra exacta con error, marca la línea en el
  margen, muestra el problema al pasar el ratón y permite saltar a él con clic.
- 🔍 **Resultados** en una sola vista de tabla redimensionable, con cabecera fija
  (nombre y tipo de columna), filas alternas, selección rectangular, menú
  contextual, copiado al portapapeles del sistema (celda, fila, selección o
  todo, con o sin cabeceras), `NULL` en cursiva, truncado seguro a 50 000 filas
  y carga incremental desde el servidor mientras bajas por tablas grandes.
- 🛠️ **Diseñador de tablas** para crear tablas y modificar columnas desde la UI
  (previsualización del SQL y copia al portapapeles), disponible en PostgreSQL,
  MySQL/MariaDB, SQLite y SQL Server.
- 📤 **Exporta** a CSV o JSON desde un clic.
- 🛑 **Cancelación** de consultas en curso (PostgreSQL, MySQL y SQLite).
- 🎨 **Temas** claro y oscuro con paleta cuidada y fuentes embebidas (Noto).
- 🔐 Conexiones TLS con **rustls**; contraseñas nunca se guardan en texto plano.

## 🗃️ Motores soportados

| Motor | Driver | Cancelación | Notas |
|---|---|---|---|
| PostgreSQL | `tokio-postgres` + `postgres-rustls` | ✅ | TLS con rustls |
| MySQL / MariaDB | `mysql_async` | ✅ | backend puro Rust (sin OpenSSL) |
| SQLite | `rusqlite` (`bundled`) | ✅ | archivo local |
| SQL Server | `tiberius` + rustls | — | certificados autofirmados (`trust_cert`) |
| MongoDB | `mongodb` (oficial) | — | consultas como JSON `{"collection": ...}` |
| Redis | `redis` | — | consola de comandos + explorador de claves |

## 📦 Instalación

### Requisitos

- **Rust** 1.94 o superior ([rustup](https://rustup.rs)).
- En Linux, librerías de sistema para `eframe`:
  `libxkbcommon`, `libx11`, `libxcb`, `libwayland`, `libgl` (mesa).

```bash
# Debian / Ubuntu
sudo apt install build-essential pkg-config libxkbcommon-dev libx11-dev \
  libxcb1-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
  libwayland-dev libgl1-mesa-dev

# Arch
sudo pacman -S --needed base-devel pkgconf libxkbcommon libxcb libgl
```

### Compilar

```bash
git clone <url-del-repo> && cd dbruster
cargo build --release
```

El binario queda en `target/release/dbruster`:

```bash
./target/release/dbruster
```

Para desarrollo (compila y abre la ventana):

```bash
cargo run
```

### Paquetes y releases

El pipeline `.github/workflows/release.yml` publica una release automáticamente
cada vez que CI pasa completo en `main`/`master` (tag `v<versión>-build.<run>`).
También se ejecuta al publicar un tag `v*` o manualmente con **workflow_dispatch**,
y adjunta a la release:

| Plataforma | Artefactos |
|---|---|
| Linux x64 | `.deb` (Debian/Ubuntu), `.rpm` (Fedora/RHEL/openSUSE), `.tar.gz` portable y `.AppImage` |
| Windows x64 | `.zip` portable e instalador `.exe` (Inno Setup) |

También puedes generar los paquetes en local tras compilar:

```bash
# Linux: tar.gz + .deb + .rpm (necesita dpkg-deb y rpmbuild)
STRICT=1 scripts/package-linux.sh 0.1.0 dist
# AppImage
scripts/package-appimage.sh 0.1.0 dist

# Windows (PowerShell; Inno Setup opcional para el instalador)
pwsh scripts/package-windows.ps1 -Version 0.1.0 -OutDir dist
```

El workflow de integración continua `.github/workflows/ci.yml` ejecuta
`cargo clippy --workspace --all-targets --locked -- -D warnings` y
`cargo test --workspace --locked` en Ubuntu y Windows.

## 🖱️ Uso

1. Pulsa **“+ Nueva conexión”**, busca o elige el motor en la lista con logos.
2. Completa host, puerto, usuario y base de datos; usa **“Probar conexión”**
   para validarla antes de guardar.
3. En el explorador, **haz doble clic en una tabla** para abrir todos sus datos
   de forma progresiva: la vista carga más filas al acercarte al final y solo
   dibuja las filas visibles.
   El menú contextual permite **ver datos**, **modificar tabla**, **crear una
   tabla** en una base/esquema o **copiar nombres** de columnas.
4. Escribe SQL y ejecuta con **Ctrl+Enter** (o **Ctrl+Shift+Enter** para solo
   la selección). Usa **F5** para refrescar los resultados y el botón **⋯** de
   la barra de pestañas para las opciones de la pestaña activa.
5. Exporta el resultado con **Exportar CSV / JSON** o cópialo con **Copiar
   todo / Copiar con cabeceras** (o `Ctrl+C` / `Ctrl+Shift+C` sobre el grid).

### Atajos de teclado

| Teclas | Acción |
|---|---|
| `Ctrl+Enter` | Ejecutar consulta |
| `Ctrl+Shift+Enter` | Ejecutar solo la selección |
| `F5` / `Ctrl+R` | Refrescar resultados de la pestaña activa |
| `Ctrl+Shift+R` / `Ctrl+F5` | Refrescar el explorador de objetos |
| `Ctrl+T` | Nueva pestaña de consulta |
| `Ctrl+N` | Nueva conexión |
| `Ctrl+W` | Cerrar la pestaña activa |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Siguiente / anterior pestaña |
| `Ctrl+Z` / `Ctrl+Y` (`Ctrl+Shift+Z`) | Deshacer / rehacer en el editor |
| `Ctrl+C` / `Ctrl+V` / `Ctrl+X` | Copiar / pegar / cortar en el editor |
| `Ctrl+A` | Seleccionar todo el editor o el grid |
| `Ctrl+C` (en el grid) | Copiar celda, fila o selección rectangular |
| `Ctrl+Shift+C` (en el grid) | Copiar resultados incluyendo cabeceras |
| `↑` / `↓` · `Enter` / `Tab` · `Esc` | Navegar, aceptar y cerrar el autocompletado |
| Doble clic (tabla) | Abrir `SELECT` de esa tabla |

También puedes consultar la lista completa desde **Atajos** en la barra
superior o desde **⋯ → Atajos de teclado…**.

El autocompletado sugiere **palabras clave, funciones, tipos de dato, tablas y
columnas** y se maneja tanto con teclado como con el ratón.

## 🧱 Estructura del proyecto

```
dbruster/
├── crates/
│   ├── core/     # tipos comunes: Value, ColumnMeta, export CSV/JSON, traits
│   ├── drivers/  # un feature de Cargo por motor
│   ├── store/    # perfiles (TOML), secretos (obfuscados, 0600) e historial
│   └── app/      # interfaz egui: editor, grid, explorador, temas
├── packaging/    # .desktop, .spec de RPM e instalador .iss de Windows
├── scripts/      # empaquetado Linux, AppImage y Windows
├── .github/workflows/  # CI y release (deb, rpm, tar.gz, AppImage, zip, setup)
├── Cargo.toml    # workspace
└── README.md
```

## 🗺️ Estado y hoja de ruta

- [x] 6 drivers + editor + grid virtualizado + explorador + export
- [x] Cancelación (PostgreSQL/MySQL/SQLite) y temas claro/oscuro
- [x] Diseñador de tablas (crear/alterar), portapapeles del sistema y atajos
- [ ] Paginación de resultados en servidor y múltiples result sets
- [ ] Keyring del sistema para contraseñas (hoy: ofuscación local con permisos 0600)
- [ ] Autocompletado basado en el esquema y `EXPLAIN` visual
- [ ] Tests de integración con Docker para los 6 motores
- [x] Releases empaquetadas: `.deb`, `.rpm`, `.tar.gz`, `.AppImage`, `.zip` y setup `.exe`

## 📄 Licencia

Distribuido bajo la licencia **MIT**. Consulta [`LICENSE`](LICENSE).
