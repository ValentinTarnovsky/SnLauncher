<div align="center">

<img src="docs/brand/logo-256.png" width="128" alt="SnLauncher" />

# SnLauncher

**Un launcher simple para el Minecraft de Lunar Client: varios clientes a la vez, mods con drag and drop y un guardián de RAM.**

[![CI](https://github.com/ValentinTarnovsky/SnLauncher/actions/workflows/ci.yml/badge.svg)](https://github.com/ValentinTarnovsky/SnLauncher/actions/workflows/ci.yml)
[![License: PolyForm Strict 1.0.0](https://img.shields.io/badge/License-PolyForm%20Strict%201.0.0-6366f1.svg)](./LICENSE.md)
![Windows](https://img.shields.io/badge/platform-Windows-334155.svg)

*Engineered in silence.*

</div>

> **Estado:** en construcción, todavía sin release.

## Qué es

SnLauncher reemplaza solo el **launcher** de Lunar Client. El juego que abre es el Minecraft de Lunar, sin tocar: los mismos archivos que ya bajó el launcher oficial, con sus mods y su interfaz.

- **Varios clientes a la vez:** abrí `2 × 1.21.11 + 1 × 1.8.9` con un clic, cada ventana con su nombre y acomodada en la pantalla.
- **Instancias:** cada una con su versión, su RAM y sus mods.
- **Mods:** arrastrá un `.jar` y listo; prendelos y apagalos con un switch.
- **Guardián de RAM:** vigila cuánta memoria usa cada Minecraft, avisa antes de que llene la PC y, si hace falta, cierra solo ese cliente en vez de dejar que se cuelgue todo.
- **Liviano:** sin publicidad, sin overlays y sin procesos de fondo de terceros.
- **CLI `snl`:** cualquier agente (Claude, Codex) o script abre, mira y cierra clientes desde la terminal.

## CLI

```bash
snl status                 # Lunar y cada instancia con su cliente (RAM, tiempo abierto)
snl launch "Test Gens"     # abre una instancia, por id o por nombre
snl stop test-gens         # la cierra como la X de la ventana (--force si quedó trabada)
snl help --agent           # guía para agentes; --json en cualquier comando
```

Si SnLauncher está cerrado, `snl` lo abre. Solo tu usuario de Windows puede hablarle a la app.

## Requisitos

- Windows 10 u 11.
- Lunar Client instalado y abierto al menos una vez (SnLauncher usa sus archivos y sus cuentas).

## Desarrollo

Requiere Node 22+, Rust estable (MSVC) y las Build Tools de Visual Studio con C++.

```bash
npm install
npm run tauri dev     # app en modo desarrollo
npm test              # tests del frontend
cargo test --workspace   # tests de Rust
cargo run -p snlauncher --example launch -- 1.21.11   # abre un cliente sin la interfaz
cargo run -p snl -- status   # CLI contra la app abierta
```

## English summary

SnLauncher is a lightweight Windows launcher for Lunar Client's Minecraft. It replaces only the launcher: multiple clients at once across versions, per-instance RAM and drag-and-drop mods, and a RAM guardian that warns before a long-running client exhausts system memory and caps it if needed.

## Aviso

SnLauncher es un proyecto independiente de **SnDevelopment**. No está afiliado, asociado ni respaldado por Lunar Client, Moonsworth, Mojang ni Microsoft. No incluye ni redistribuye archivos de Lunar Client ni de Minecraft.

## Licencia

[PolyForm Strict 1.0.0](./LICENSE.md): el código es visible, pero no se permite distribuirlo, modificarlo ni crear obras derivadas.
