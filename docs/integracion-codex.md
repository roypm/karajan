# Comprobación de integración con Codex

[Índice](README.md) · [Agentes](agentes.md) · [Tareas y comunicación](tareas-y-comunicacion.md)

Las secciones iniciales conservan el diagnóstico previo a la implementación.
El estado posterior está en [verificación del primer recorrido en Rust](#verificación-del-primer-recorrido-en-rust).

## Alcance y evidencia

Comprobación realizada el **3 de diciembre de 2026** sobre **Codex CLI 0.172.0**
en Linux, con autenticación existente de ChatGPT. El servidor se identificó como
`T3 Code/0.172.0`; los resultados corresponden a esta instalación local y no
garantizan el comportamiento de otras distribuciones o versiones.

Se generaron esquemas y se ejecutó un cliente temporal por `stdio`, separado de
la aplicación que se construirá en Rust. Los resúmenes de los resultados están en
[la evidencia JSON](evidencias/codex-0.172.0.json). Se excluyeron credenciales,
identificadores de cuenta y conversaciones, rutas personales y porcentajes de
cuota de la cuenta. El archivo conserva métricas de los turnos de diagnóstico.

Las pruebas usaron un directorio temporal fuera del proyecto. Las conversaciones
persistentes creadas por el diagnóstico se archivaron y sus servidores se
cerraron. No se actualizaron Codex ni sus ajustes globales, y las pruebas no
modificaron código del proyecto. El directorio de trabajo temporal terminó sin
archivos. No se conserva el cliente temporal como código de producto.

## Resultados observados

| Capacidad | Evidencia | Alcance del resultado |
| --- | --- | --- |
| Protocolo | `initialize` → `initialized` y solicitudes con `id` por `stdio`. | Conexión real establecida y respuestas recibidas. |
| Cuenta | `account/read`. | Autenticación de ChatGPT disponible; no se inició otro login. |
| Modelos | `model/list`, ocho modelos y sin otra página. | Catálogo consultado; inferencia probada únicamente con `gpt-6-luna`, heredado de la configuración local. |
| Permisos | `permissionProfile/list` y cuatro combinaciones en `thread/start`. | Configuraciones aceptadas; los modos con escritura y Full Access solo se comprobaron mediante metadatos. |
| Conversación | `thread/start` y `turn/start` con `outputSchema`. | Respuesta JSON válida con un marcador de diagnóstico. |
| Eventos | `turn/started`, `item/started`, `item/agentMessage/delta`, `item/completed`, `turn/completed`. | Eventos y texto incremental recibidos en un turno real. |
| Recuperación | Cierre del proceso, nuevo servidor, `thread/resume` y `thread/turns/list`. | Historial conservado; un segundo turno recordó el marcador sin repetirlo en la nueva instrucción. |
| Contexto | `thread/tokenUsage/updated`. | Se recibieron `last`, `total`, tokens de caché y `modelContextWindow`. |
| Cuotas | `account/rateLimits/read` y `account/rateLimits/updated`. | Ventanas de 300 y 10080 minutos, porcentaje usado y fecha de reinicio disponibles en esta cuenta. |
| Skills | `skills/list` para el directorio temporal. | Se descubrieron 61 skills sin errores; no demuestra selección independiente por agente. |
| Herramienta propia | `dynamicTools` → `item/tool/call` → respuesta del cliente. | El modelo llamó una herramienta de diagnóstico sin efectos externos y continuó con su respuesta. Se activó `experimentalApi`. |
| Interrupción | `turn/interrupt` durante una herramienta pendiente. | Solicitud aceptada y `turn/completed` con estado `interrupted`. |
| Aprobación | `item/commandExecution/requestApproval`. | Solicitud real recibida y rechazada con `decline`; el modelo terminó indicando el rechazo. No se aprobó la ejecución. |

La prueba de aprobación solicitó únicamente `python3 -c "print(731)"` en un
directorio temporal con sandbox de lectura y política `untrusted`. El cliente de
diagnóstico rechazó la solicitud; no ejecutó la acción por otra vía.

## Esquema y compatibilidad

Se ejecutaron los siguientes comandos, guardando los resultados fuera del repo:

```bash
codex --version
codex app-server --help
codex app-server generate-json-schema --out <directorio-temporal>/stable
codex app-server generate-json-schema --experimental --out <directorio-temporal>/experimental
```

Se obtuvieron **331 archivos JSON** en la salida estable y **483** en la salida
con experimentales. Sus huellas y el algoritmo de cálculo están en la evidencia.
No se añaden todos esos archivos a la documentación del proyecto.

La [guía de app-server](https://learn.chatgpt.com/docs/app-server) se contrastó con
el esquema local y las pruebas. Dos diferencias que el adaptador debe contemplar:

- La ayuda de la CLI solo enumera `on-request` y `never`, mientras el esquema de
  app-server también contempla `untrusted` y políticas granulares. `untrusted` se
  probó en un turno real. Las políticas granulares solo se inspeccionaron.
- La guía actual de `skills/list` menciona `perCwdExtraUserRoots`, pero ese campo
  no aparece en los esquemas generados de esta instalación. No debe usarse aquí
  basándose únicamente en la guía actual.

## Modelo y nivel de razonamiento

El **4 de diciembre de 2026** se volvió a generar el esquema estable de la CLI
local, **Codex CLI 0.173.0**, fuera del repositorio. Confirma los contratos de la
versión instalada; la verificación anterior de conversaciones sigue siendo la de
0.172.0 descrita arriba.

- `model/list` devuelve para cada modelo `supportedReasoningEfforts` y
  `defaultReasoningEffort`. Karajan toma las opciones de ahí y no asume que todos
  los modelos admitan `low`, `medium`, `high`, `xhigh` o `max`.
- El esquema estable expone `effort` en `turn/start`, no en `thread/start`. Si el
  agente no fija un nivel, Karajan omite el campo y Codex aplica su configuración.
  Un nivel fijado por agente se envía en cada turno. Codex documenta que el
  parámetro de turno también pasa a ser el valor de turnos posteriores de ese
  thread; Karajan incluye la configuración en la huella de sesión para abrir una
  conversación nueva si el nivel cambia.
- Esta comprobación fue de versión y esquema, sin iniciar un turno real ni gastar
  uso de modelos. La ruta de envío se prueba con el servidor falso de las pruebas.

Fuentes oficiales: [catálogo y protocolo de app-server](https://learn.chatgpt.com/docs/app-server),
[modelos y niveles de razonamiento](https://learn.chatgpt.com/docs/models) y
[referencia de configuración](https://learn.chatgpt.com/docs/config-file/config-reference).

## Política `untrusted` en Codex local y documentación actual

La referencia oficial de [seguridad y aprobaciones](https://learn.chatgpt.com/docs/agent-approvals-security)
indica que la política seleccionable `untrusted` se ha retirado. El esquema
estable de la instalación local 0.173.0 todavía la enumera; ese desacuerdo se
documenta en lugar de tratar la política como garantizada. En Karajan aparece como
«Estricto (legado)». Para equipos nuevos se recomienda «A petición»; «Nunca»
suprime las solicitudes de aprobación, pero conserva el sandbox. Si se combina
«Nunca» con Total (`danger-full-access`), tampoco hay límites del sandbox.

Los perfiles consultados fueron `:read-only`, `:workspace` y
`:danger-full-access`, todos seleccionables en esta instalación. El campo
`permissions` para elegir perfiles por nombre en un thread es experimental;
`sandbox` y `approvalPolicy` están en el esquema estable y se probaron.

## Consecuencias para el diseño

Los siguientes puntos son conclusiones técnicas propuestas a partir de las
pruebas, manteniendo las decisiones de producto ya acordadas:

- Integrar Rust con el proceso externo `codex app-server`, mediante mensajes JSON
  delimitados por líneas. Mantener el adaptador del protocolo separado del dominio.
- Persistir los identificadores de thread y turno para recuperación. El estado del
  flujo, las colas y las entregas siguen siendo responsabilidad de Karajan.
- Usar `outputSchema` para resultados estructurados y validarlos también en
  Karajan antes de avanzar tareas. Dos respuestas válidas no garantizan todos los
  casos de error o cancelación.
- Las herramientas propias permiten implementar operaciones como crear tareas o
  enviar consultas, pero el campo `dynamicTools` es experimental. Aislar esta
  dependencia y negociar capacidades; aún no se han probado esas operaciones del
  dominio, solo el mecanismo de llamada y respuesta.
- Representar permisos y aprobaciones por separado. Mostrar el modo efectivo que
  devuelve el servidor y no sustituirlo por el que se solicitó.
- Elegir explícitamente el modelo configurado para cada agente: en esta prueba,
  el catálogo marcaba `gpt-6.2-sol` como predeterminado, pero `thread/start` heredó
  `gpt-6-luna` de la configuración local. El catálogo no prueba acceso a cada modelo.
- Mantener al proceso de Karajan en segundo plano conectado a Codex para gestionar
  eventos y solicitudes aunque la TUI esté cerrada. Esa separación entre interfaz
  y proceso de Karajan todavía no se ha implementado ni probado.

## Contexto, tokens y cuotas

En los dos turnos consecutivos de la primera conversación:

- Primer turno: `last.totalTokens = 15771` y `total.totalTokens = 15771`.
- Segundo turno: `last.totalTokens = 15836` y `total.totalTokens = 31607`.
- La ventana informada fue de `258400` tokens; en el segundo turno se informaron
  `15488` tokens de entrada en caché.

`last` permite estimar la ocupación actual; `total` acumula consumo. La regla del
50 % no debe calcularse sobre ese acumulado. Las cifras muestran también que una
conversación nueva carga instrucciones y herramientas antes de un encargo real.
No se atribuye todo ese coste a las skills ni se ha medido todavía una reducción.

Se propone mostrar una estimación explícita de ocupación basada en
`last.totalTokens / modelContextWindow`, acotada al 0–100 %, y usar la misma base
para la política de renovación. Si falta una ventana válida, mostrar el contexto
como no disponible. El porcentaje definitivo sigue pendiente de decisión técnica:
la TUI nativa de esta release aplica un ajuste de base de 12000 tokens, descrito
en su [código de uso de tokens](https://github.com/openai/codex/blob/rust-v0.172.0/codex-rs/tui/src/token_usage.rs).
Por ello, un porcentaje propio debe etiquetarse como estimación y no prometer que
coincida con el de la TUI de Codex.

Las ventanas observadas equivalen a 5 horas y 7 días. La interfaz usará las
duraciones devueltas por el servidor, sin fijarlas a esos valores. Los tokens en
caché y el porcentaje de cuota son métricas diferentes; no se deduce un precio o
un saldo de cuota a partir del conteo de tokens.

## Límites y siguientes comprobaciones

- Selección de skills por agente, persistencia al reanudar y ausencia de filtrado
  entre agentes: pendiente. No usar `skills/config/write` como selector por agente
  sin comprobar antes su alcance y persistencia.
- Reanudar una conversación terminada tras reiniciar funciona. Reconectar con un
  turno todavía activo o con una aprobación pendiente no se ha probado.
- Se probó rechazar una aprobación de comandos. No se probaron concesiones,
  aprobaciones de archivos, checkpoints humanos, elicitaciones MCP ni renovación
  de credenciales.
- No se ha cruzado el umbral del 50 %, forzado una compactación ni verificado el
  cálculo de contexto cerca del límite.
- No se han probado todos los modelos, ejecución paralela, worktrees, actualizador
  ni integración con el daemon compartido de Codex.

La integración básica permite empezar el primer recorrido completo. La selección
de skills y el ciclo de vida en segundo plano requieren comprobaciones específicas
antes de presentar esas funciones como terminadas.

## Fuentes

- [App-server: protocolo, esquemas, threads, eventos y aprobaciones](https://learn.chatgpt.com/docs/app-server).
- [Skills en app-server](https://learn.chatgpt.com/docs/app-server#skills).
- [README de app-server 0.172.0](https://github.com/openai/codex/blob/rust-v0.172.0/codex-rs/app-server/README.md).
- [Release 0.172.0](https://github.com/openai/codex/releases/tag/rust-v0.172.0).
- [Permisos y seguridad](https://learn.chatgpt.com/docs/security).
- [Criterio de actualización de estas referencias](README.md#fuentes-oficiales-y-criterio-de-actualización).

## Verificación del primer recorrido en Rust

El 3 de diciembre de 2026 se ejecutaron las pruebas del cliente y motor de Rust
contra la misma instalación de Codex 0.172.0. Esta verificación es posterior al
diagnóstico temporal descrito al principio de este documento.

- `real_codex_orchestrator_implementation_review_and_return`: el orquestador creó
  una tarea mediante `krj_create_task`; Implementador → Reviewer → Implementador →
  Reviewer produjo cuatro traspasos y terminó. La devolución H1 fue sintética y
  explícitamente indicada como tal; no se simuló encontrar un defecto real.
- `real_codex_can_modify_task_worktree`: el implementador escribió el contenido
  solicitado en un archivo del worktree temporal y el reviewer lo aprobó. La
  prueba verificó el contenido final del archivo y que el proyecto de origen
  conservara su contenido inicial. El modelo fue el heredado de Codex.

Los tests archivaron las conversaciones que crearon y detuvieron sus motores.
Se conservan como pruebas optativas en `tests/live_codex.rs`, excluidas de
`cargo test` normal para no consumir uso de Codex accidentalmente.

Las pruebas automáticas sin modelos cubren validación de flujos, resultados
duplicados, límites de visitas, contexto, persistencia transaccional, colas con
agentes ocupados, aprobaciones pendientes sin interfaz, interrupción, recuperación
tras reinicio, aislamiento de identidades al importar y renderizado de la TUI.
El servidor falso está en `tests/fixtures/codex.py` y no ejecuta comandos.

También se comprobó la TUI en un pseudoterminal de 120 × 40: alta de proyecto,
creación del equipo estándar, reordenación del flujo, envío de un mensaje, salida
con `q`, motor todavía accesible y restauración de la pantalla de la terminal.
Esta comprobación usó el servidor falso y no consumió tokens.

El motor de Karajan ya puede permanecer conectado al cerrar su TUI. La
recuperación tras detener el motor bloquea tareas interrumpidas y exige una
decisión explícita; no se anuncia recuperación transparente de turnos que sigan
activos en otro proceso. El aislamiento de skills sigue pendiente.

## Verificación de automatización en 0.2.0

La ampliación para agentes externos se verificó sin usar la TUI y con el servidor
falso, sin consumir tokens. Las pruebas ejercitan el binario `krj` con JSON por
stdin y comprueban stdout, códigos de salida y estado persistido:

- Descubrimiento y esquemas sin motor ni instalación funcional de Codex.
- Creación atómica de proyecto, agentes y flujo mediante una configuración por nombres.
- Validación sin escritura, edición de definiciones, modelos y Full Access.
- Envío al orquestador, seguimiento de su ejecución y de sus tareas, y lectura
  paginada de conversaciones.
- Recuperación de la misma confirmación después de reiniciar, rechazo de una
  clave reutilizada con otro mensaje y ausencia de trabajo duplicado.
- Aprobaciones ordinarias por API, identificación de checkpoints humanos de Codex,
  espera agotada e interrupción con un estado explícito.

El conjunto habitual tiene 22 pruebas; las dos pruebas con Codex real siguen
excluidas por defecto. No se repitieron llamadas al modelo para comprobar los
cambios de CLI y persistencia. Los contratos se generan desde `Command`,
`ApiRequest`, `ApiResponse` y las especificaciones de configuración en
[automation.rs](../src/automation.rs) y [ipc.rs](../src/ipc.rs).
