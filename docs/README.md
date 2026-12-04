# Karajan

Karajan es una aplicación TUI para orquestar agentes de Codex desde la terminal.
Su comando de entrada será `krj`.

Esta carpeta recoge las decisiones de producto y las propuestas técnicas de la
conversación. Se actualizarán estos documentos al concretar el diseño, manteniendo
un máximo de cinco archivos Markdown y evitando un archivo por decisión.

## Organización

- [Visión, navegación y criterios del proyecto](README.md): este documento.
- [Agentes, modelos, skills y contexto](agentes.md).
- [Tareas, flujos y comunicación](tareas-y-comunicacion.md).
- [Comprobación real de integración con Codex](integracion-codex.md): resultados,
  evidencias y límites de la versión instalada.

Las secciones **Acordado** recogen requisitos expresados o aceptados por el usuario.
Las secciones **Propuesta** y **Pendiente** distinguen el diseño sugerido de las
decisiones todavía abiertas. Los ejemplos de configuración son ilustrativos.

## Acordado: uso completo por IA

Karajan debe poder utilizarse y configurarse por completo desde un agente externo.
Cada función disponible en la TUI tendrá una operación equivalente en la API
compartida, con entrada y salida estructuradas. Configurar proyectos, agentes,
modelos, permisos, instrucciones y flujos no requiere intervención en la interfaz.
Esta regla también se aplica a las funciones que se añadan después.

La versión **0.2.0** incorpora comandos sin interacción, descubrimiento de
capacidades, esquemas generados desde Rust y una API JSON versionada. Consulta la
[guía para agentes externos](agentes.md#uso-de-karajan-por-otras-ia) y
[AGENTS.md](../AGENTS.md). La guía distingue las capacidades implementadas de las
pendientes; no se anunciará acceso a funciones que todavía no existen.

## Primera entrega: uso y alcance implementado

Ya existe una primera versión ejecutable de `krj`, implementada en Rust. Incluye
proyectos persistentes, agentes configurables, editor de orden y devoluciones,
conversaciones con Codex, tablero, aprobaciones de comandos y archivos y un motor
en segundo plano. El orquestador crea las tareas mediante una herramienta propia;
el planificador ejecuta sus etapas y guarda los traspasos en SQLite.

Requisitos: Rust 1.89 o posterior para compilar, Git y Codex instalado con una
sesión iniciada. Esta entrega utiliza sockets Unix y se ha comprobado en Linux;
Windows no está soportado todavía. Python 3 solo se utiliza en el servidor falso
de las pruebas automáticas; la aplicación no lo necesita.

Desde la raíz del código:

```bash
cargo install --path . --locked
krj
```

Para desarrollar sin instalar: `cargo run --locked --bin krj`.

Primer recorrido en la TUI:

1. El selector pone primero el proyecto que contiene el directorio actual y lo
   deja seleccionado. Los demás se ordenan por último uso. Si la carpeta actual
   no está registrada, el selector indica que `a` la registra para crear aquí
   una orquestación. La ruta aparece preescrita y puedes elegir un nombre visible
   separado. Para registrar otra carpeta, escribe su ruta. La carpeta debe ser
   un repositorio Git con un commit inicial y sin cambios pendientes para
   ejecutar tareas.
2. Pulsa Enter sobre un proyecto sin orquestación. El tablero ofrece Equipo
   base, Desde plantilla y Desde cero; elige con las flechas y Enter. Cada agente
   tiene tipo Principal, General o Revisor. Solo hay un Principal; crea las tareas y
   las incorpora al recorrido. Los Generales avanzan al siguiente por orden del
   tablero. El último finaliza la tarea.
3. En el editor de agente, Tab cambia de campo, las flechas eligen valores y
   Ctrl+S guarda. La ayuda de teclas aparece dentro del formulario; Shift+Enter
   añade una línea a Instrucciones. El formulario reúne nombre y tipo, modelo,
   razonamiento, permisos (acceso y aprobaciones) e instrucciones. Los niveles
   de razonamiento dependen del modelo elegido: aparecen los niveles que ese
   modelo admite (por ejemplo, Bajo, Medio, Alto, Extra alto o Máximo). Con
   Modelo predeterminado, Codex conserva su nivel configurado; con un modelo
   concreto, Predeterminado usa el nivel que ese modelo anuncia. Solo los Revisores muestran
   Criterios: Enter abre sus reglas, `a` añade una y Enter la edita. Cada regla
   pide una condición y un destino (Siguiente, Finalizar o un agente); Karajan
   genera el resultado interno. Se evalúan en orden; sin coincidencias, se
   avanza al siguiente. Esc vuelve al agente; Ctrl+S guarda juntos el agente y
   sus criterios.
4. La barra lateral agrupa Vistas (Tablero, Tareas y Aprobaciones) y Agentes.
   Enter o Tab entra en el panel;
   Esc vuelve al menú y, desde el menú, al selector de proyectos. Shift+Tab
   también cambia el foco. En la conversación, Enter o `i` abre el mensaje;
   `e` abre el editor del agente. Escribe al Principal para encargar trabajo.
   Enter envía y Shift+Enter añade una línea.
5. En Tablero, Tab lleva el foco a las columnas. Izquierda/derecha eligen agente;
   arriba/abajo eligen tarea. Enter abre el detalle; `e` abre el editor del
   agente. Shift+izquierda/derecha mueve su columna y guarda el orden. También
   puedes usar `h/l` para navegar y `H/L` para mover columnas. El
   Principal permanece primero y no se mueve. Si faltan columnas en pantalla,
   el tablero desplaza la vista al navegar. Las tareas listas esperan en su
   agente de origen hasta que el destinatario las tome.
6. Tareas muestra trabajo activo y terminado con su resumen; Tab enfoca el
   listado y Enter abre el detalle del encargo, worktree y traspasos. En el
   detalle, `r` reintenta una tarea bloqueada y `x` cancela una que no esté activa.
7. En el tablero, `o` abre Opciones: Añadir agente, Aplicar plantilla y Guardar
   plantilla. Los agentes se editan con `e`, desde su columna o su chat.
   Aprobaciones abre las solicitudes:
   `y` concede y `n` rechaza. `p` pausa nuevas asignaciones. `q` cierra la interfaz
   y mantiene el motor activo. Para cambiar el equipo o el orden deben haber
   terminado o cancelado todas las tareas pendientes.

La gestión de agentes y plantillas está en Opciones del tablero; no existe una
sección Equipo. Aprobaciones se abre desde el menú, sin un atajo global.
Solo el área con foco real tiene borde y selección activos;
al abrir un diálogo, los paneles de fondo quedan inactivos.

La ayuda muestra las teclas del foco activo. `e` solo se ofrece al seleccionar
un agente en el menú o al enfocar una columna de agente en el tablero. En Tareas,
Aprobaciones y el tablero vacío no se muestra ni cambia el foco al pulsarlo. En los editores, Tab y Shift+Tab
recorren los campos; izquierda/derecha cambian valores en ambos sentidos. En
instrucciones de varias líneas, arriba/abajo mueven el cursor. Esc vuelve un
nivel: criterio → lista de criterios → agente → panel. Los cambios de criterios
se guardan con Ctrl+S en el agente. En el selector de proyectos, Home/End eligen
el primero o el último. Los borradores de mensajes se conservan por agente
mientras la TUI está abierta y se limpian al confirmar su envío.

El trabajo de cada tarea se conserva en su rama y worktree. Alcanzar el final del
flujo no implica un commit, push o merge automático; el equipo estándar deja los
cambios para inspección e integración posterior. El límite inicial es de cuatro
ejecuciones simultáneas en el motor y una por agente; las colas usan orden de
llegada. Cambiar el equipo exige terminar o cancelar sus tareas pendientes.

La interfaz muestra una estimación del contexto, tokens acumulados y las cuotas
que entregue Codex. La renovación al superar el 50 % se aplica antes de una tarea
distinta, nunca interrumpiendo una que sigue activa. Un cambio de configuración
del agente también inicia una conversación nueva.

Los datos se guardan por defecto en `~/.local/share/karajan` en Linux. Se puede
elegir otra ubicación con `--data-dir` o `KRJ_DATA_DIR`; `--codex-bin` o
`KRJ_CODEX_BIN` seleccionan el ejecutable al iniciar el motor. Cada directorio de
datos tiene su propio motor. `daemon.log` permite inspeccionar fallos de arranque.

Comandos de apoyo; consulta `krj --help` para los argumentos completos:

```bash
krj doctor
krj status
krj export <id-proyecto> --out equipo.json
krj import <id-proyecto> equipo.json
krj task <id-tarea>
krj pause
krj resume
krj stop
```

Exportar/importar permite editar rutas con resultados personalizados y el límite
de visitas a una etapa. Al importar un equipo o aplicar una plantilla, Karajan
crea identidades independientes para los agentes.

También quedan pendientes el selector aislado de skills, consultas directas entre
agentes y escalado automático de bloqueos al orquestador, el botón de actualización
de Codex y la integración de ramas como operación del motor. Un bloqueo se muestra
en el tablero y se resuelve explícitamente en esta entrega. Las elicitaciones MCP,
solicitudes nativas de permisos y formularios de preguntas no están implementados;
se rechazan con un mensaje visible. No se presentan como aprobados.

Al cerrar solo la TUI, el motor conserva los turnos y las aprobaciones pendientes.
Al detener o reiniciar el motor, las ejecuciones interrumpidas quedan bloqueadas
para inspección; no se vuelven a lanzar automáticamente. No se ha implementado la
reconexión a un proceso de Codex que haya sobrevivido a un fallo del motor.

## Comprobaciones de esta entrega

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

Las pruebas habituales usan un servidor falso y no consumen tokens. Las pruebas
con Codex real están excluidas por defecto; requieren autenticación, consumen uso
y solo trabajan sobre repositorios temporales. Se ejecutan explícitamente:

```bash
cargo test --test live_codex real_codex_orchestrator_implementation_review_and_return -- --ignored --nocapture
cargo test --test live_codex real_codex_can_modify_task_worktree -- --ignored --nocapture
```

Ambos escenarios se ejecutaron con éxito: cuatro traspasos con devolución
sintética y dos traspasos con escritura y revisión real de un archivo temporal.
El [informe de integración](integracion-codex.md#verificación-del-primer-recorrido-en-rust)
detalla el alcance. No equivalen a probar todos los modelos ni proyectos reales.

## Fuentes oficiales y criterio de actualización

Referencias consultadas el **4 de diciembre de 2026**. Versión local observada:
**Codex CLI 0.173.0**. Esta versión es una referencia de partida, no una dependencia
fijada ni una afirmación de que sea la más reciente.

| Tema | Fuente oficial | Uso en Karajan |
| --- | --- | --- |
| Integración | [Guía de Codex app-server](https://learn.chatgpt.com/docs/app-server) | Transporte, protocolo, conversaciones, turnos y eventos. |
| Versión de partida | [Release 0.172.0](https://github.com/openai/codex/releases/tag/rust-v0.172.0) y [README de app-server de esa versión](https://github.com/openai/codex/blob/rust-v0.172.0/codex-rs/app-server/README.md) | Contrastar cambios y comportamiento de la versión instalada. |
| Evolución | [Releases de Codex](https://github.com/openai/codex/releases) y [repositorio oficial](https://github.com/openai/codex) | Revisar cambios de compatibilidad y consultar código cuando la guía no cubra un caso. |
| Actualización | [Referencia de la CLI](https://learn.chatgpt.com/docs/cli/reference) y [gestión del daemon en 0.172.0](https://github.com/openai/codex/blob/rust-v0.172.0/codex-rs/app-server-daemon/README.md) | Contrastar el mecanismo de actualización y qué instalación está en uso. |
| Configuración | [Referencia de configuración](https://learn.chatgpt.com/docs/config-file/config-reference) | Opciones, valores y restricciones. |
| Acceso | [Seguridad y aprobaciones](https://learn.chatgpt.com/docs/security) | Modos de acceso, sandbox y decisiones de aprobación. |
| Cuenta | [Autenticación](https://learn.chatgpt.com/docs/auth) | Métodos de acceso a Codex y diferencias entre cuentas. |
| Modelos | [Modelos de Codex](https://learn.chatgpt.com/docs/models) | Selección y disponibilidad; contrastar con la cuenta y el servidor. |
| Skills | [Guía de skills](https://learn.chatgpt.com/docs/build-skills) y [skills en app-server](https://learn.chatgpt.com/docs/app-server#skills) | Definición, descubrimiento y uso de skills. |

Las rutas anteriores de `developers.openai.com/codex/` consultadas redirigen a las
guías de `learn.chatgpt.com` enlazadas aquí. Ambos son dominios oficiales.

Para trabajar sobre la integración:

1. Consultar la fuente oficial del tema antes de implementar o cambiar su uso.
2. Comprobar la versión con `codex --version` y los comandos con `codex --help`
   y `codex app-server --help`.
3. Contrastar el protocolo con el esquema de esa versión. La guía de
   [esquemas de mensajes](https://learn.chatgpt.com/docs/app-server#message-schema)
   describe `codex app-server generate-json-schema --out <directorio>`; el comando
   se ejecutó en la [comprobación inicial](integracion-codex.md#esquema-y-compatibilidad).
   Al cambiar de versión se debe volver a generar y contrastar el esquema.
4. Si hay discrepancias, documentarlas con versión, fuente y fecha; comprobar el
   código o esquema de la release correspondiente antes de depender de una función.
   Un enlace a `main` sirve para investigar cambios, pero puede adelantarse al binario.
5. Registrar qué se ha verificado: documentación, esquema o comportamiento real.
   Leer una guía no demuestra que la cuenta tenga acceso ni que una función se
   haya probado en Karajan. Revisar estas referencias al actualizar Codex.

Los requisitos propios de Karajan —flujos, colas, plantillas y renovación al 50 %—
son decisiones de producto. Las fuentes oficiales determinan cómo integrarlos con
Codex; no convierten esos requisitos en funciones nativas ya disponibles.

## Acordado: propósito y tecnología

- El nombre oficial es **Karajan** y se inicia con `krj`.
- La interfaz funciona dentro de la terminal.
- El proyecto se implementará en Rust, con código idiomático, mantenible y buenas
  prácticas de concurrencia y gestión de errores.
- La elección de Rust responde a objetivos del producto; el proyecto no es un
  tutorial ni debe simplificarse con fines didácticos.
- La eficiencia en tokens y la comunicación entre agentes son criterios centrales.

## Acordado: entrada y proyectos

Al ejecutar `krj`, se muestra el selector de proyectos. Si el directorio actual
corresponde a un proyecto registrado, ese proyecto aparece primero y queda
seleccionado para abrirlo rápidamente; los demás aparecen a continuación,
ordenados por último uso. Si se ejecuta desde otra ubicación, todos los
proyectos se ordenan por último uso. Así se puede lanzar `krj` desde el
repositorio de trabajo o desde cualquier carpeta sin perder el acceso a los
proyectos recientes.

Si el directorio actual todavía no está registrado, el selector permite
registrarlo como proyecto existente sin volver a escribir su ruta. Karajan no
crea ni inicializa carpetas de código; ese directorio debe existir antes de
registrarlo.

El selector permite:

1. Seleccionar uno de los proyectos utilizados anteriormente.
2. Abrir o registrar el proyecto de la carpeta actual, cuando corresponda.
3. Entrar en la pantalla principal del proyecto elegido.

Cada proyecto tiene sus propios agentes y su propia orquestación. Por ejemplo,
un proyecto puede usar el recorrido `1 → 2 → 3` y otro `7 → 8 → 9`.
Debe conservarse la información necesaria para volver a trabajar en él: su
configuración, tareas, flujos y conversaciones.

## Acordado: orquestaciones y plantillas

Cada proyecto tiene exactamente una orquestación asociada. Al entrar en un
proyecto que todavía no tiene una válida, se ofrecen estas opciones:

- Crear una orquestación desde cero.
- Crear una orquestación a partir de una plantilla.

Se pueden guardar equipos y flujos válidos como plantillas globales y aplicarlos
a otro proyecto. Cada aplicación crea identidades nuevas para sus agentes; el
proyecto de destino sigue teniendo una sola orquestación. La edición y eliminación
de plantillas quedan fuera de esta primera implementación.

Las reglas de uso y el alcance propuesto de las plantillas se describen en
[tareas, flujos y comunicación](tareas-y-comunicacion.md).

## Acordado: pantalla principal

La barra lateral agrupa «Agentes», con nombre y función, y «Vistas», con Tablero,
Tareas y Aprobaciones. La gestión del conjunto se realiza desde Opciones del
tablero: añadir agente, aplicar plantilla y guardar plantilla. El tablero vacío
ofrece Equipo base, Desde plantilla y Desde cero. No hay una sección Equipo.

Al seleccionar un agente, el área central muestra su conversación. El usuario
puede hablar directamente con él. Los agentes también trabajan mediante la
orquestación sin requerir mensajes manuales.

El tablero muestra una columna por agente en el orden del flujo. Sus tarjetas
indican el nombre de la tarea y su estado: en curso, en cola o lista esperando
al siguiente agente. Mover columnas cambia el recorrido normal; los destinos
directos definidos en cada agente se conservan. Desde una columna se puede
abrir el mismo editor de agente disponible en la barra lateral.

Tareas muestra un listado del trabajo activo y terminado, con detalle del encargo
y resumen del resultado. Los resultados y destinos se editan en cada agente,
según [tareas y comunicación](tareas-y-comunicacion.md).

El aviso de selección de proyecto no debe permanecer sobre la ayuda: el
encabezado ya identifica el proyecto. Los atajos se muestran una vez, con textos
cortos, encima de la barra de estado que ocupa la última fila.

Esta distribución, la edición de criterios de Revisores y el cambio de orden
están implementados en la TUI y en la API compartida. Los equipos antiguos se
leen conservando IDs e historial; sus rutas de devolución se convierten en reglas
del Revisor. El protocolo interno distingue motores anteriores al rediseño.

La barra inferior muestra el contexto del agente o conversación seleccionados y
el uso general disponible de Codex en sus ventanas horaria y semanal, en la medida
en que esos datos estén disponibles.

## Acordado: aviso y botón de actualización de Codex

Karajan detecta si hay una versión nueva de Codex y lo indica en la TUI. El usuario
dispone de un botón **Actualizar Codex** que inicia la actualización al pulsarlo.
Detectar una versión nueva no implica instalarla automáticamente.

La interfaz muestra la versión instalada, la versión disponible y el estado de la
operación: comprobando, actualizado, actualización disponible, actualizando o error.
Si la comprobación falla, se indica que no se pudo comprobar; no se presenta como
si Codex estuviera actualizado.

Si hay agentes trabajando al solicitar la actualización, Karajan pausa las nuevas
asignaciones y espera a que terminen las ejecuciones activas. Después actualiza y
reinicia Codex, recupera las conversaciones y reanuda las colas tras comprobar
que el motor está operativo. La interfaz muestra la espera y el progreso.

## Propuesta: comprobación y aplicación de actualizaciones

- Comprobar al abrir Karajan, reutilizando temporalmente el último resultado, y
  ofrecer una acción para volver a comprobar. La frecuencia queda por fijar.
- Consultar las releases oficiales y comparar versiones correctamente, usando
  versiones estables por defecto. El canal y la compatibilidad con Karajan deben
  comprobarse antes de ofrecer la actualización para instalar.
- Identificar el ejecutable utilizado por Karajan y cómo se instaló. Elegir el
  mecanismo oficial adecuado a esa instalación, sin actualizar por accidente otra
  copia de Codex.
- Coordinar la actualización entre todos los proyectos que usan el mismo motor
  de Codex, incluso con otras TUI conectadas.
- Conservar el estado, ejecutar la actualización y mostrar el progreso o el error.
  Distinguir la versión del ejecutable instalado de la del servidor que sigue
  ejecutándose: reemplazar el binario no actualiza un proceso ya iniciado.
- Reiniciar el motor de Codex cuando esté libre, comprobar su versión y
  compatibilidad y recuperar las conversaciones antes de reanudar las colas.
  Si falla la actualización o la reconexión, conservar las tareas y mostrar qué
  ocurrió; no reanudarlas suponiendo que la operación terminó correctamente.

Comprobación inicial del 3 de diciembre de 2026: `codex update --help` confirma
que el comando existe en la instalación 0.172.0. Solo se consultó su ayuda; no se
ha ejecutado una actualización ni verificado aún su comportamiento para cada
método de instalación. Se contrastará con la
[referencia oficial de la CLI](https://learn.chatgpt.com/docs/cli/reference), las
[releases](https://github.com/openai/codex/releases) y las notas del
[daemon de la versión de partida](https://github.com/openai/codex/blob/rust-v0.172.0/codex-rs/app-server-daemon/README.md).

## Acordado: ejecución en segundo plano y recuperación

Cerrar la TUI permite que los agentes sigan trabajando mediante un proceso en
segundo plano. Al abrir `krj` de nuevo, la interfaz se reconecta al trabajo
existente. Detener la ejecución es una acción explícita distinta de cerrar la TUI.

Karajan conserva localmente configuración, tareas, mensajes y transiciones. Tras
un reinicio o fallo, comprueba qué ejecuciones siguen activas y cuáles se
interrumpieron antes de volver a asignar trabajo. La recuperación debe evitar
duplicar ejecuciones y perder entregas.

Las aprobaciones que necesiten una decisión del usuario quedan pendientes hasta
que este pueda atenderlas; cerrar la interfaz no equivale a aprobarlas.
Para cumplir este requisito, el proceso en segundo plano deberá mantener la
conexión y gestionar las solicitudes. No se presupone que Codex conserve cualquier
aprobación sin un cliente conectado; debe comprobarse el caso en la
[guía del protocolo](https://learn.chatgpt.com/docs/app-server) y en el
[README de la versión de partida](https://github.com/openai/codex/blob/rust-v0.172.0/codex-rs/app-server/README.md).

## Acordado: integración inicial y orden de implementación

La comprobación inicial de la integración se ha realizado sobre Codex 0.172.0:
modelos, conversaciones, eventos, rechazo de aprobaciones, contexto y cuotas.
Los [resultados y límites](integracion-codex.md) distinguen lo probado del trabajo
pendiente, incluidas las skills por agente y la ejecución en segundo plano.

Después se construirá un recorrido completo: abrir proyecto, configurar agentes
y flujo, crear una tarea, pasarla entre agentes y devolverla con hallazgos. Sobre
esa base se ampliarán el paralelismo, las plantillas y la gestión de skills.
Este orden de construcción conserva el alcance del producto documentado.

## Estructura técnica aplicada en la primera entrega

- Ratatui para representar la interfaz y Crossterm para los eventos de terminal.
- Tokio para coordinar procesos, eventos y operaciones asíncronas.
- Separación entre interfaz, estado del dominio, planificación y cliente de Codex.
- Codex app-server como vía de integración para conversaciones, eventos,
  interrupciones y solicitudes de aprobación.
- SQLite mediante rusqlite para proyectos, configuración, conversaciones y tareas.
- Un actor del motor serializa cambios de estado; los procesos y llamadas a Codex
  se ejecutan como operaciones asíncronas. La creación de una tarea y el resultado
  de su llamada de herramienta se confirman juntos en una transacción.
- Un único crate de Rust, con módulos `domain`, `store`, `codex`, `engine`, `git`,
  `ipc`, `daemon`, `automation` y `tui`. `main` contiene la entrada CLI. `Cargo.lock` fija las
  dependencias de esta aplicación.

Se han usado las APIs documentadas de [Ratatui 0.30](https://docs.rs/ratatui/0.30.2/ratatui/),
[Crossterm 0.29](https://docs.rs/crossterm/0.29.0/crossterm/),
[Tokio](https://docs.rs/tokio/1.54.1/tokio/) y
[rusqlite 0.43](https://docs.rs/rusqlite/0.43.0/rusqlite/).
Los contratos de automatización generan sus esquemas con
[Schemars](https://docs.rs/schemars/1.2.3/schemars/), siguiendo los atributos de Serde.
Las referencias de integración con Codex y su política de actualización están en
[fuentes oficiales](#fuentes-oficiales-y-criterio-de-actualización).

## Pendiente

- Distribución exacta, atajos y edición de configuraciones dentro de la TUI.
- Mecanismo del proceso en segundo plano, reconexión y recuperación.
- Frecuencia y canal de comprobación de actualizaciones, detección del método de
  instalación y coordinación de la actualización con el motor activo.
- Tratamiento de conflictos al integrar cambios de tareas.
- Hitos y criterios de entrega de cada fase de implementación.

