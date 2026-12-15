<div align="center">

<img src="docs/brand/logo-256.png" width="128" alt="SnLauncher" />

# SnLauncher

**Un launcher simple para el Minecraft de Lunar Client: varios clientes a la vez, mods con drag and drop y un guardián de RAM.**

[![CI](https://github.com/ValentinTarnovsky/SnLauncher/actions/workflows/ci.yml/badge.svg)](https://github.com/ValentinTarnovsky/SnLauncher/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/ValentinTarnovsky/SnLauncher?color=8b5cf6)](https://github.com/ValentinTarnovsky/SnLauncher/releases/latest)
[![License: PolyForm Strict 1.0.0](https://img.shields.io/badge/License-PolyForm%20Strict%201.0.0-6366f1.svg)](./LICENSE.md)
![Windows](https://img.shields.io/badge/platform-Windows-334155.svg)

*Engineered in silence.*

</div>

<p align="center"><img src="docs/screenshots/home.webp" width="860" alt="Inicio de SnLauncher: instancias con su RAM en vivo y un preset de multi-apertura" /></p>

## Qué es

SnLauncher reemplaza solo el **launcher** de Lunar Client. El juego que abre es el Minecraft de Lunar, sin tocar: los mismos archivos que ya bajó el launcher oficial, con sus mods y su interfaz.

- **Instancias:** cada una con su versión, su RAM, su cuenta y sus mods, en las carpetas de Lunar o en una carpeta propia.
- **Multi-apertura:** un preset como `2 × 1.21.11 + 1 × 1.8.9`, cada cliente con su cuenta, se abre con un clic. Cada ventana se titula `SN · Test Gens 2 · 1.21.11` y se acomoda en grilla, y si el preset tiene server, todos entran directo.
- **Guardián de RAM:** vigila cuánta memoria usa cada Minecraft y la PC entera. Avisa antes de que se llene, ofrece reiniciar al cliente que se pasó y, con el tope duro, Windows cierra solo ese cliente en vez de dejar que se cuelgue todo. También vigila los clientes abiertos desde el launcher oficial.
- **Mods:** arrastrá un `.jar` a la ventana; prendelos y apagalos con un switch. Te avisa si un mod es para otra versión, si está repetido o si le falta una dependencia.
- **Todas las versiones de Lunar:** la lista sale de Lunar (incluidas las 26.x) y lo que falte se baja con chequeo de sha1.
- **Liviano:** sin publicidad, sin overlays y sin procesos de fondo de terceros. Queda en la bandeja y puede arrancar con Windows.
- **CLI `snl`:** cualquier agente (Claude, Codex) o script abre, mira y cierra clientes desde la terminal.
- **Con aire de Minecraft:** un paisaje de noche de fondo, un bloque por tipo de versión y letra pixelada, todo liviano (unos 70 KB de imágenes, originales de SnDevelopment; letra Pixelify Sans, licencia SIL OFL).

<table>
  <tr>
    <td><img src="docs/screenshots/preset.webp" alt="Editor de presets" /></td>
    <td><img src="docs/screenshots/mods.webp" alt="Mods de una instancia" /></td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/settings.webp" alt="Ajustes del guardián de RAM" /></td>
    <td align="center"><img src="docs/screenshots/guard.webp" width="420" alt="Aviso del guardián de RAM" /></td>
  </tr>
</table>

## Instalar

1. Bajá `SnLauncher_<versión>_x64-setup.exe` del [último release](https://github.com/ValentinTarnovsky/SnLauncher/releases/latest) (o el `.zip` portable). Cada archivo trae su `.sha256`.
2. Windows SmartScreen puede avisar la primera vez porque el instalador no está firmado con un certificado de código: *Más información → Ejecutar de todas formas*.
3. Abrí SnLauncher. La primera vez crea la instancia **Principal**: tu 1.21.11 de Lunar, con tus mods y tu cuenta activa.

Las actualizaciones llegan solas: cuando hay una versión nueva aparece un aviso arriba y se instala con un clic (firmada; tus clientes abiertos siguen).

**Requisitos:** Windows 10 u 11 y Lunar Client instalado y abierto al menos una vez (SnLauncher usa sus archivos y sus cuentas). Para cambiar de cuenta se usa el selector de cuentas de adentro del juego, como siempre.

## CLI

El instalador deja `snl` en el PATH de tu usuario.

```bash
snl status                         # memoria de la PC, cada instancia con su cliente y los del launcher oficial
snl launch "Test Gens" --server play.example.net   # abre una instancia (y entra a un server)
snl wait test-gens                 # espera a que la ventana esté arriba
snl preset run "Test Gens"         # abre todos los clientes de un preset, en grilla
snl preset stop "Test Gens"        # los cierra (--force si alguno quedó trabado)
snl restart principal              # cierra, espera que Minecraft guarde y vuelve a abrir
snl logs principal --follow        # la salida del juego, sin tokens
snl mods principal off zoomify     # prende o apaga un mod; add <archivo.jar> para agregar
snl ram principal 6G               # RAM de la instancia
snl help --agent                   # guía completa para agentes; --json en cualquier comando
```

Si SnLauncher está cerrado, `snl` lo abre en la bandeja. Solo tu usuario de Windows puede hablarle a la app. Desde **Ajustes** podés instalar una skill `snlauncher` para Claude Code y Codex, así tus agentes saben usar `snl`.

## Desarrollo

Requiere Node 22+, Rust estable (MSVC) y las Build Tools de Visual Studio con C++.

```bash
npm install
npm run tauri dev        # app en modo desarrollo
npm test                 # tests del frontend
cargo test --workspace   # tests de Rust
cargo run -p snlauncher --example launch -- 1.21.11   # abre un cliente sin la interfaz
cargo run -p snl -- status                           # CLI contra la app abierta
```

Cómo arranca SnLauncher el juego de Lunar está documentado en [docs/lunar-launch.md](./docs/lunar-launch.md).

## English summary

SnLauncher is a lightweight Windows launcher for Lunar Client's Minecraft. It replaces only the launcher: instances with their own version, RAM, account and mods; multi-open presets that start several clients at once (each window titled and tiled, optionally joining a server); drag-and-drop Fabric mods with compatibility warnings; every version Lunar offers; and a RAM guardian that warns before a long-running client exhausts system memory, offers restarts and caps each client with a Windows job object. It lives in the tray, updates itself with signed releases, and ships `snl`, a CLI that lets any agent or script drive it.

## Aviso

SnLauncher es un proyecto independiente de **SnDevelopment**. No está afiliado, asociado ni respaldado por Lunar Client, Moonsworth, Mojang ni Microsoft. No incluye ni redistribuye archivos de Lunar Client ni de Minecraft.

## Licencia

[PolyForm Strict 1.0.0](./LICENSE.md): el código es visible, pero no se permite distribuirlo, modificarlo ni crear obras derivadas.
