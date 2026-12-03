# Karajan

Karajan es una aplicación TUI para orquestar agentes de Codex desde la terminal. Su comando de entrada es `krj`.

## Instalar y ejecutar

Requiere Rust 1.89 o posterior, Git y Codex instalado con una sesión iniciada. En esta versión, los sockets Unix están soportados en Linux; Windows todavía no está soportado.

```bash
cargo install --path . --locked
krj
```

Para ejecutar desde el código fuente: `cargo run --locked --bin krj`.

## Documentación

- [Diseño, alcance implementado y guía de uso](docs/README.md)
- [Uso programático y automatización](docs/agentes.md#uso-de-karajan-por-otras-ia)
- [Tareas, flujos y comunicación](docs/tareas-y-comunicacion.md)
- [Integración con Codex](docs/integracion-codex.md)

Karajan también ofrece una API JSON versionada para configurar proyectos, agentes, modelos, permisos, instrucciones y flujos sin usar la TUI. Consulta [AGENTS.md](AGENTS.md) para instrucciones de uso desde otras IA.
