# RSmium

Navegador web escrito desde cero en Rust: motor, JavaScript, red e interfaz propios, sin crates de terceros.
Toma Chromium como referencia de arquitectura y de experiencia de uso, no como base de código.

*[Read in English](README.md)*

**Estado: en desarrollo temprano. Muestra páginas reales y ejecuta sus scripts; no está listo para uso diario ni ha pasado una auditoría de seguridad.**

- Privacidad y seguridad obligatorias: sin telemetría, renderizado aislado por sitio y cookies de terceros bloqueadas por defecto.
- Uso de RAM medido y con presupuestos explícitos.
- La criptografía y la validación de certificados usan las API del sistema operativo.

Estos puntos son objetivos de diseño; lo que ya funciona se detalla en [docs/STATUS.md](docs/STATUS.md).

## Compilar

Windows 11, Rust estable (edición 2024) y Visual Studio Build Tools:

```
cargo test --workspace
cargo run --release -p rsmium
```

Consulta [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) y [docs/RULES.md](docs/RULES.md).

## Licencia

Copyright (C) 2026 antiburen

RSmium es software libre bajo la [GNU General Public License, versión 3](LICENSE) (`GPL-3.0-only`).
Se distribuye sin ninguna garantía. Los datos de terceros que se incluyan conservan su propia licencia,
indicada junto a ellos. La lista está en [docs/RULES.md](docs/RULES.md).

Por ahora es un proyecto personal. Son bienvenidos los issues, los avisos de webs que no se ven bien y las
opiniones sobre la arquitectura; todavía no se aceptan pull requests.
