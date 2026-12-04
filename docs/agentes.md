# Agentes, modelos, skills y contexto

[Índice de documentación](README.md) · [Tareas y comunicación](tareas-y-comunicacion.md)

## Uso de Karajan por otras IA

Una IA con acceso autorizado a la terminal puede operar Karajan sin abrir la TUI.
Las operaciones usan el mismo motor y las mismas validaciones que la interfaz.
No hay configuraciones reservadas al usuario por requerir clics o pulsaciones.

Para descubrir lo disponible y sus contratos, sin iniciar Codex:

```bash
krj capabilities
krj schema request
krj schema configuration
krj schema project
krj schema agent
```

`capabilities` enumera las operaciones implementadas y las funciones pendientes.
`schema` se genera desde los tipos Rust; no hay una copia manual que pueda quedar
desincronizada. Ambos comandos devuelven un resultado JSON versionado.

### Configurar un proyecto de principio a fin

`krj projects --json` lista los proyectos por último uso. `krj use <proyecto> --json`
registra una selección desde CLI; la operación compartida equivalente es
`select_project` y está disponible también mediante `krj api`. Al abrir la TUI,
el proyecto que contiene el directorio actual se coloca primero y queda
seleccionado; el resto conserva el orden por último uso. Desde otra carpeta, toda
la lista usa ese orden.

Karajan solo registra carpetas existentes; no crea las carpetas de código. Para
registrar una y darle un nombre visible independiente del nombre de carpeta:

```bash
krj add /ruta/al/repositorio --name "Proyecto X" --json
```

Antes de ejecutar tareas de código, la carpeta debe ser un repositorio Git con
un commit inicial y sin cambios pendientes.

```bash
krj add /ruta/al/repositorio --name "Proyecto X" --json
krj configure "Proyecto X" --file examples/team.json --dry-run --json
krj configure "Proyecto X" --file examples/team.json --json
krj configuration "Proyecto X" --json
krj models --json
```

[examples/team.json](../examples/team.json) es una configuración completa de
ejemplo. Se editan los nombres, roles, instrucciones, modelos, modos de acceso y
destinos de cada resultado. Las etapas referencian a los agentes por nombre, sin
necesidad de inventar UUID. `model: null` hereda el modelo de Codex; para elegir uno,
se consulta el catálogo real con `models`. `reasoning_effort` es opcional; al
omitirlo, Codex conserva el nivel predeterminado. Cada modelo anuncia sus propios
niveles y valor predeterminado en el catálogo, por lo que Karajan no ofrece niveles
que el modelo seleccionado no admita.

`configuration` devuelve la configuración editable en `data`. Se guarda ese objeto
para modificarlo y pasarlo a `configure`. Los IDs presentes conservan la identidad
de los agentes al renombrarlos; al copiar un equipo a otro proyecto se omiten los
IDs para crear identidades nuevas. Aplicar una configuración reemplaza la definición
completa, mientras `--dry-run` solo la valida y muestra el resultado previsto.

También se puede usar `krj setup "Proyecto X" --json` para el equipo estándar, o
`krj create --file proyecto.json --json` para registrar y configurar en una sola
operación. El contrato de `proyecto.json` es `ProjectSpec`: `path`, `name` y `team`;
`team` contiene la configuración completa o se omite para empezar sin equipo.
La creación con un equipo inválido no deja un proyecto registrado a medias.

Las plantillas se listan con `krj templates --json`. Estos comandos guardan un
equipo válido y lo aplican con IDs de agente nuevos:

```bash
krj template-save "Proyecto X" "Backend" --json
krj template-apply "Proyecto Y" <template-id> --json
```

La API ofrece `list_templates`, `save_template` y `apply_template`.

Para cambiar un solo agente:

```bash
krj agent-save "Proyecto X" --file agente.json --json
```

`agente.json` usa `AgentSpec`. Omitir `id` conserva el agente que tenga ese nombre
o crea uno nuevo. La definición se reemplaza completa, usando los valores por
defecto para campos omitidos. `--orchestrator` lo designa como orquestador;
`--orchestrator false` retira esa designación. Omitir esa opción conserva su estado.
`agent-remove` retira un agente que ya no participe en el flujo.

Full Access se configura mediante `"access": "full_access"`; las otras opciones
son `"read_only"` y `"workspace"`. La política `"approval"` se elige aparte entre
`"on-request"`, `"untrusted"` y `"never"`. Estas opciones son accesibles por la API.

### Tipos, criterios y orden del kanban

`kind` es `principal`, `general` o `reviewer`. El Principal debe coincidir con
`orchestrator`; solo puede haber uno. Solo un `reviewer` acepta `review_rules`.
Cada regla contiene `result` (único y distinto de `done`), `criterion` y `target`.
En la configuración editable los destinos usan nombres:

```json
{
  "result": "changes_requested",
  "criterion": "Faltan requisitos o hay errores en la entrega",
  "target": { "type": "agent", "agent": "Implementador" }
}
```

También se admiten `{"type":"next"}` y `{"type":"finish"}`. Sin reglas o
sin coincidencia, el Revisor devuelve `done` y continúa al siguiente. La primera
regla coincidente decide el resultado. General siempre sigue al siguiente agente.
El Principal crea tareas; no es destino de una tarea del recorrido.

`workflow` es opcional en `TeamSpec`: al omitirlo, el orden de `agents`, excluido
el Principal, define el recorrido. Si se proporciona, `stages` define el orden
y conserva los nombres de etapa; las rutas se generan desde los tipos y los
criterios. Los formatos antiguos sin `kind` se leen infiriendo Principal desde
`orchestrator` y Revisor desde sus rutas de devolución. `configuration` exporta
el formato actual. El ejemplo del repositorio usa el formato sin flujo manual.

```bash
krj reorder "Proyecto X" Implementador Reviewer --json
```

Incluye cada agente de trabajo exactamente una vez, sin el Principal. La API
JSON equivalente es `reorder_agents` con `project` y `agents` (UUID). La operación
conserva los destinos directos del Revisor, cambia los destinos «siguiente» y
rechaza cambios mientras existan tareas pendientes o agentes en ejecución.
`agent-save` y `configure` permiten editar los mismos tipos y criterios que la
TUI. En el estado interno, los destinos directos usan UUID; al aplicar plantillas
se remapean junto con las identidades de agente.

### Encargar trabajo y seguirlo

```bash
krj orchestrate "Proyecto X" --message-file encargo.txt --request-id encargo-001 --json
krj wait <run-id> --timeout 30 --json
krj tasks --project "Proyecto X" --json
krj wait <task-id> --task --timeout 30 --json
krj conversation "Proyecto X" Director --limit 20 --json
```

`orchestrate` elige automáticamente al orquestador configurado y devuelve
`data.run_id`. Se puede usar `--message` en lugar de un archivo; `--message-file -`
lee texto de stdin. El proyecto se identifica por nombre, ruta o UUID; si un nombre
es ambiguo, se devuelve un error y se elige por UUID o ruta.

El identificador de ejecución corresponde al turno del orquestador. Que ese turno
termine no significa que todas sus tareas hayan terminado. Su informe incluye
`tasks` con los identificadores y estados de las tareas creadas en ese turno.
Se usa `wait --task` para seguir cada recorrido completo. Los informes de ejecución
se conservan después de terminar o reiniciar el motor.

Guardar `run_id` y reutilizar el mismo `--request-id` con un mensaje idéntico
permite recuperar la confirmación sin iniciar otro turno. La confirmación y el
registro de ejecución se guardan juntos antes de enviar el trabajo. Usar la misma
clave para otro mensaje o agente del mismo proyecto devuelve `idempotency_conflict`.
Sin una clave proporcionada por el cliente, una nueva invocación se considera un
nuevo encargo. No se repite una ejecución de resultado incierto con una clave nueva.

Las consultas al estado y `wait` no hacen llamadas al modelo. La conversación se
lee por páginas de 1 a 200 mensajes, con `next_cursor` y `--before` para continuar
hacia atrás. Las consultas de proyectos y tareas devuelven resúmenes para evitar
cargar historiales completos cuando no hacen falta.

### API común y resultados

Cualquier operación de la API compartida puede invocarse mediante `krj api`:

```bash
krj api --file - <<'JSON'
{"api_version":1,"operation":{"command":"list_projects"}}
JSON
```

El esquema de `request` describe todas las variantes de `operation`, incluidas
configuración, conversaciones, tareas, interrupción, reintento, cancelación,
aprobaciones, pausa, reanudación, reconexión y parada. Reanudar las colas equivale
a `pause` con `paused: false`. Las operaciones de seguimiento y configuración no
dependen de interpretar la pantalla ni de editar SQLite directamente.

Con `--json`, o siempre al usar `api`, se emite un único objeto JSON en stdout:

```json
{"api_version":1,"ok":true,"data":{"run_id":"..."},"error":null}
```

Los errores usan `ok: false` y `error: {"code": "...", "message": "..."}`. La API
rechaza versiones desconocidas, operaciones inventadas y campos de entrada no
admitidos. `--json` sin comando devuelve un error en lugar de abrir la TUI.

| Salida del proceso | Interpretación |
| --- | --- |
| `0` | Operación aceptada o consulta completada; un envío aceptado aún puede estar ejecutándose. |
| `1` | Error de validación, estado, ejecución o conexión; consultar `error.code` y los datos. |
| `2` | Argumentos de CLI incorrectos. |
| `3` | `wait_timeout`: sigue pendiente; consultar otra vez con el mismo identificador. |
| `4` | `approval_required`: el turno espera una decisión; consultar `approvals`. |

Los códigos `agent_busy`, `capacity_reached`, `engine_paused`,
`configuration_busy`, `codex_not_ready` y `catalog_not_ready` permiten decidir si
esperar, reanudar, reconectar o terminar trabajo pendiente antes de modificarlo.
Esas condiciones son iguales para usuarios e IA. La IA dispone también de los
comandos para gestionarlas; no se deriva al usuario a la TUI para solucionarlas.

Las aprobaciones ordinarias se consultan con `krj approvals --json` y se deciden
con `krj approve <id> --json` o `krj decline <id> --json`, dentro de la autorización
recibida. Los checkpoints que Codex marque obligatoriamente como humanos se
identifican con `human_only` y no se suplantan desde la automatización. Esa
restricción procede de Codex y se distingue de la configuración propia de Karajan.

Al actualizar Karajan, se detiene el motor anterior con `krj stop` cuando esté
libre y se instala el nuevo binario. La siguiente operación arranca el motor
actualizado. No se detienen trabajos activos solo para cambiar de versión.

## Acordado: identidad y configuración

Cada proyecto tiene agentes configurables con:

- Nombre, tipo (Principal, General o Revisor) y función visibles en la barra lateral.
- Criterios de evaluación y destinos opcionales si es Revisor.
- Definición propia, instrucciones y forma de trabajar.
- Modelo de Codex seleccionado individualmente.
- Skills asignadas a ese agente.

El usuario puede elegir un modelo para el orquestador y otro para el implementador
u otros agentes. Los nombres mencionados en la conversación, como Astra y Luna,
son ejemplos; no constituyen una lista fija de modelos garantizados.

El agente es una identidad estable dentro del proyecto. Su conversación de Codex
puede cambiar durante su vida sin crear otro agente en la interfaz.

Los agentes de proyectos distintos tienen identidad y estado independientes,
aunque procedan de una misma plantilla de orquestación.

Fuentes para implementar esta configuración: [modelos de Codex](https://learn.chatgpt.com/docs/models),
[catálogo de modelos en app-server](https://learn.chatgpt.com/docs/app-server#models)
y [referencia de configuración](https://learn.chatgpt.com/docs/config-file/config-reference).
La disponibilidad efectiva debe comprobarse con el servidor y la cuenta utilizados.

## Acordado: modos de acceso y aprobaciones

El usuario puede elegir **Full Access** u otros modos de acceso compatibles con
Codex. Karajan no impone un único nivel de permisos a toda ejecución.

La configuración debe representar tanto el acceso al entorno como la política
de aprobaciones. Avanzar automáticamente por el flujo de tareas no concede por
sí mismo permisos adicionales. Karajan muestra al usuario las solicitudes de
aprobación que correspondan al modo efectivo de Codex.

Referencia técnica inicial: el 3 de diciembre de 2026 se comprobó localmente
`codex-cli 0.172.0` mediante `codex --version` y `codex --help`. Su CLI enumera los
modos de sandbox `read-only`, `workspace-write` y `danger-full-access`, y políticas
de aprobación `on-request` y `never`. La correspondencia exacta con las opciones
de app-server se contrastó en la [comprobación técnica inicial](integracion-codex.md):
su esquema admite además `untrusted` y políticas granulares; `untrusted` se probó
con una solicitud de aprobación real rechazada. Los nombres y
combinaciones de la interfaz deben reflejar las capacidades efectivas de la
instalación, respetando las restricciones que Codex aplique.

Las referencias para esa integración son la
[documentación de seguridad de Codex](https://learn.chatgpt.com/docs/security),
la [configuración](https://learn.chatgpt.com/docs/config-file/config-reference) y el
[protocolo de app-server](https://learn.chatgpt.com/docs/app-server). Las diferencias
según el método de acceso se consultan en [autenticación](https://learn.chatgpt.com/docs/auth).

En la TUI, las etiquetas cortas de acceso son Solo lectura (`read_only`),
Proyecto (`workspace`) y Total (`full_access`). La política se muestra como
A petición (`on-request`), Estricto (legado, `untrusted`) o Nunca (`never`). Los
valores de la API y sus efectos siguen siendo los del contrato tipado. Consulta
la discrepancia entre la documentación vigente y el esquema local de Codex en
[la guía de integración](integracion-codex.md#politica-untrusted-en-codex-local-y-documentacion-actual).

Solo lectura deja inspeccionar archivos, pero bloquea la escritura. Proyecto
permite editar el proyecto y mantiene la red desactivada por defecto. Total quita
los límites del sandbox para archivos y red. A petición permite las acciones
dentro de esos límites y solicita aprobación al cruzarlos. Nunca suprime las
preguntas, pero conserva los límites del sandbox. Al combinar Nunca con Total no
quedan ni barreras del sandbox ni solicitudes de aprobación.

## Propuesta: alcance de la configuración de acceso

Guardar un modo predeterminado por proyecto y permitir una selección específica
por agente. El valor predeterminado inicial y el alcance definitivo de esta
configuración siguen pendientes.

La primera entrega permite elegir acceso y política de aprobación individualmente
en el editor de agentes. El equipo estándar asigna lectura al Director y Reviewer,
y escritura de workspace al Implementador, todos con `on-request`. Full Access
y `never` se seleccionan por separado. El valor predeterminado a nivel de proyecto
sigue pendiente. Los modos efectivos se muestran durante la ejecución.

## Acordado: funciones y capacidad

El orquestador crea las tareas y las incorpora al flujo del proyecto. El usuario
puede conversar con él y con los demás agentes desde la interfaz.

Cada agente ejecuta como máximo una tarea a la vez. Varios agentes pueden trabajar
simultáneamente en tareas distintas.

Cuando termina su parte, el agente queda libre aunque el siguiente esté ocupado.
El resultado queda registrado y pendiente de entrega. Puede empezar otra tarea
mientras Karajan espera a que el destinatario esté disponible.

El estado del agente y el estado de una tarea son independientes: una tarea
esperando su siguiente etapa no mantiene ocupado al agente que ya terminó.

## Acordado: skills

Existen skills propias de un agente y un catálogo global para reutilizarlas sin
duplicarlas. Una skill global solo queda disponible para los agentes a los que se
asigne; no debe aparecer para los demás por el hecho de estar en el catálogo.

Cada asignación puede tener dos modos:

- **Activa:** sus instrucciones se aplican siempre mientras el agente trabaja.
- **De ocasión:** el agente dispone de ella y la usa cuando la necesita.

La selección de skills es individual, incluso cuando su contenido es compartido.

Referencias: [formato y uso de skills](https://learn.chatgpt.com/docs/build-skills)
y [operaciones de skills en app-server](https://learn.chatgpt.com/docs/app-server#skills).
Los modos activa/de ocasión y la selección por agente son requisitos de Karajan;
queda por verificar cómo aplicarlos con el aislamiento requerido en Codex. La
[prueba inicial](integracion-codex.md) confirmó el descubrimiento, no ese aislamiento.

## Acordado: renovación del contexto

Si una conversación supera el 50 % de contexto durante una tarea, el agente puede
continuar esa tarea. El umbral no provoca su interrupción.

Al terminar, antes de empezar otra tarea, si supera el 50 %, se abre una
conversación nueva de Codex. La nueva conversación recibe la definición del agente,
sus skills aplicables y el contexto necesario para la nueva tarea.

Una conversación nueva tendrá el contexto inicial que requiera Codex y la
configuración del agente; no se promete un consumo literal del 0 %.

## Propuesta: estados del agente

- `libre`: puede recibir trabajo.
- `trabajando`: ejecuta una tarea.
- `esperando_respuesta`: su tarea necesita una aclaración.
- `esperando_aprobacion`: requiere una decisión del usuario.
- `pausado`: no recibe trabajo nuevo.
- `error`: requiere recuperación o intervención.

El estado de conexión con Codex debe registrarse aparte de la ocupación. Una
desconexión no demuestra que la tarea haya terminado.

## Propuesta: eficiencia y métricas

- Mantener instrucciones y skills activas acotadas al papel del agente.
- Cargar las skills de ocasión cuando hagan falta, según permita la integración.
- Entregar referencias y resúmenes relevantes en vez de copiar conversaciones.
- Mostrar por separado ocupación del contexto, tokens consumidos y cuotas de uso.
- Mostrar como no disponible una métrica que Codex no exponga.
- Contemplar límites configurables por agente o tarea una vez comprobado qué se
  puede medir y controlar.

Renovar una conversación puede reducir el historial acumulado, pero obliga a
enviar otra vez su contexto inicial. La regla del 50 % es una política del producto;
no se asume que cada renovación ahorre tokens por sí misma.

Para conversaciones y renovación, consultar [threads de app-server](https://learn.chatgpt.com/docs/app-server#threads).
Para métricas, consultar en la [guía de app-server](https://learn.chatgpt.com/docs/app-server)
las notificaciones `thread/tokenUsage/updated` y las operaciones
`account/rateLimits/read` y `account/rateLimits/updated`. Estas operaciones y
notificaciones se recibieron en la [prueba real](integracion-codex.md#contexto-tokens-y-cuotas),
que también verificó la diferencia entre consumo acumulado y contexto actual.
Las duraciones de las ventanas deben proceder de los datos recibidos; no se
codificarán suponiendo que siempre sean horarias o semanales.

La fecha, versión y criterio de consulta compartidos están en
[fuentes oficiales](README.md#fuentes-oficiales-y-criterio-de-actualización).

## Pendiente

- Catálogo real de modelos y parámetros configurables, incluido el razonamiento.
- Medición del porcentaje de contexto y comportamiento si no está disponible.
- Datos de uso y cuotas que expone la integración elegida.
- Aplicación de skills por agente sin filtrarlas a otros agentes.
- Política de conservación de conversaciones por debajo del umbral.
- Tratamiento de mensajes manuales y consultas cuando un agente ya está ocupado.
- Alcance y valor inicial del modo de acceso; mapeo de permisos y aprobaciones al
  protocolo de Codex.
- Si un agente bloqueado puede liberar capacidad temporalmente, y cómo se reanuda
  su tarea respetando el límite de una tarea activa.

