# Tareas, flujos y comunicación

[Índice de documentación](README.md) · [Agentes](agentes.md)

## Referencias para implementar la comunicación

La [guía oficial de app-server](https://learn.chatgpt.com/docs/app-server) describe
el protocolo con Codex; su apartado de [threads](https://learn.chatgpt.com/docs/app-server#threads)
es la referencia para crear y recuperar conversaciones. Los
[esquemas de mensajes](https://learn.chatgpt.com/docs/app-server#message-schema)
permiten contrastar los formatos con la versión instalada.

Los contratos de tarea, traspaso y mensaje descritos aquí pertenecen a Karajan.
Antes de conectarlos con Codex se definirá qué operaciones del protocolo los
transportan y cómo se validan sus resultados. No se presupone que Codex conozca
estos contratos ni que su coordinación nativa implemente nuestras colas y flujos.

Para aprobaciones y continuidad sin la TUI, consultar la guía anterior y las notas
del [README de app-server 0.172.0](https://github.com/openai/codex/blob/rust-v0.172.0/codex-rs/app-server/README.md).
Se seguirá el [criterio de actualización de fuentes](README.md#fuentes-oficiales-y-criterio-de-actualización)
para confirmar esas capacidades antes de usarlas.

La [comprobación inicial](integracion-codex.md) verificó respuestas estructuradas,
recuperación del historial, llamada y respuesta de una herramienta dinámica e
interrupción de un turno. El campo `dynamicTools` es experimental en esta versión.
Los contratos de dominio y sus efectos sobre las colas todavía no se han probado.

## Acordado: orquestación por proyecto y plantillas

Cada carpeta de código registrada es un proyecto y tiene exactamente una
orquestación activa. Sus agentes y el orden de trabajo pueden ser diferentes a
los de otros proyectos.

Si el proyecto todavía no tiene orquestación, el usuario puede empezar desde cero
o elegir una plantilla. También puede crear plantillas y convertir una
orquestación existente en una plantilla reutilizable para otros proyectos.

## Primera implementación de plantillas

Una plantilla guarda el equipo completo y el flujo: nombres, funciones,
instrucciones, modelos, permisos y rutas entre etapas. Al aplicarla se crean
agentes y un flujo propios del proyecto de destino, con identidades nuevas.

La plantilla no incluye tareas, conversaciones, consumo de contexto, colas ni
historial de ejecución. Editar el equipo de un proyecto no modifica la plantilla
ni otros proyectos. La primera implementación no permite editar ni eliminar una
plantilla ya guardada.

Las asignaciones de skills quedan fuera mientras el aislamiento por agente siga
pendiente. También quedan pendientes el versionado de plantillas y la edición o
eliminación de una plantilla existente.

## Acordado: recorrido y concurrencia

Debe ser sencillo elegir el orden de agentes por el que pasa una tarea. El flujo
admite devoluciones y otras rutas según el resultado de una etapa. La revisión que
devuelve trabajo al implementador es un ejemplo, no un recorrido obligatorio.

Hay tres tipos de agente: Principal, General y Revisor. Existe un único Principal
que recibe encargos y crea tareas; los Generales y Revisores forman el recorrido
del tablero. Puede haber varios Revisores, incluso uno después de cada General.

Un General termina con `done` y pasa a la siguiente columna. Los Revisores pueden
configurar criterios de evaluación de la entrega anterior en su propio editor.
Cada regla tiene descripción, resultado identificable y destino: «siguiente»,
un agente de trabajo concreto o «finalizar». En la TUI se configura la condición
y el destino; Karajan genera el resultado identificable que usa el protocolo.
El Revisor recibe el encargo, la
última entrega y los hallazgos previos. Evalúa las reglas en orden y devuelve el
resultado de la primera que se cumpla. Si ninguna se cumple o no hay reglas,
devuelve `done`, que siempre significa seguir el orden del tablero. Los errores
y bloqueos se atienden explícitamente; no equivalen a terminar correctamente.
Un resultado fuera de los permitidos bloquea la tarea.

El orden normal se edita moviendo las columnas del tablero con Shift+flechas.
«Siguiente» sigue ese orden; los destinos a agentes concretos conservan su
identidad al mover columnas. En el último agente, «siguiente» finaliza el
recorrido. La columna del Principal queda fija al inicio. Los cambios se validan
y guardan mediante `reorder_agents` en la API compartida (CLI `krj reorder`).
La edición del flujo requiere que no haya tareas pendientes ni ejecuciones
activas. Los criterios y la configuración del agente se guardan juntos. Se
mantiene el límite de visitas por etapa para detener bucles de devoluciones.

En el tablero, una entrega lista que espera al destinatario permanece visible
en la columna del agente que la terminó, indicando a quién espera. Ese agente
queda libre y puede trabajar en otra tarea. Cuando el destinatario toma la tarea,
la tarjeta pasa a su columna. Las tareas finalizadas se consultan en el listado
Tareas con su encargo y resumen.

Las tareas las crea el orquestador. Se puede trabajar de una en una o mantener
varias avanzando a la vez, con un máximo de una tarea activa por agente.

Cuando un agente termina, su entrega se guarda. Si el destinatario está ocupado,
la tarea espera en la cola y el agente de origen queda libre para otro trabajo.

Los agentes pueden comunicarse para solicitar información o devolver trabajo.
El tablero debe permitir seguir tanto el recorrido como las esperas.

## Acordado: aislamiento e integración del código

Cada tarea que modifica código dispone de una rama y un `git worktree` propios.
Los agentes de su recorrido trabajan sobre ese mismo cambio, también cuando hay
devoluciones. Las tareas simultáneas no comparten el directorio de trabajo.

Integrar el cambio en la rama del proyecto es un paso explícito del flujo. Queda
por concretar la política de actualización de ramas y resolución de conflictos.

## Acordado: autonomía del flujo

El usuario inicia el trabajo conversando con el orquestador. Una vez creadas e
incorporadas las tareas al flujo, estas avanzan automáticamente por las rutas
configuradas, sin confirmar cada transición.

Los bloqueos, resultados sin ruta y límites de devoluciones llegan al orquestador
para decidir cómo continuar. Los permisos para ejecutar acciones dependen del
[modo de acceso elegido](agentes.md), incluidas las aprobaciones que Codex exija.

## Acordado: atención de consultas

Un agente ocupado atiende consultas en un punto seguro entre turnos, sin iniciar
una segunda tarea. Karajan debe detectar esperas circulares entre agentes y
escalarlas al orquestador para resolverlas.

El protocolo concreto de suspensión y reanudación, y la planificación de estas
consultas respecto a los demás mensajes, se concretarán durante el diseño técnico.

## Propuesta: contrato de tarea

La primera implementación utiliza JSON para el protocolo y los encargos, y SQLite
para persistirlos. `TaskBrief` y `Handoff` en [domain.rs](../src/domain.rs) representan los
contratos actuales; rechazan campos desconocidos. Los ejemplos YAML de esta
sección explican el diseño y no son archivos que la aplicación importe.

La tarea conserva su identificador durante todo el recorrido, incluidas las
devoluciones. Su encargo contiene objetivo, criterios, restricciones y referencias.

```yaml
id: KRJ-42
proyecto: proyecto-x
titulo: Añadir búsqueda de proyectos
objetivo: Permitir filtrar los proyectos por nombre.
criterios:
  - El listado se filtra al escribir.
  - La selección sigue siendo válida al cambiar el filtro.
restricciones:
  - Mantener los atajos de teclado existentes.
referencias:
  - src/projects/
  - docs/navigation.md
flujo: desarrollo
version_flujo: 1
prioridad: normal
dependencias: []
```

Las rutas son ejemplos, no archivos existentes. YAML se usa aquí para explicar el
contrato; el formato de almacenamiento y transporte aún no se ha decidido.

Karajan mantiene aparte el estado de ejecución: etapa actual, asignación, intentos,
colas, entregas e historial. El agente comunica un resultado; Karajan valida y
registra su efecto. Una tarea solo está completada cuando alcanza el final del
flujo, no cuando termina una etapa intermedia.

## Propuesta: definición del flujo

La interfaz permite ordenar agentes y definir destinos según sus resultados.
Internamente, cada etapa tiene identidad propia, de modo que un agente pueda
participar en más de un punto del recorrido.

```yaml
id: desarrollo
version: 1
inicio: implementar
etapas:
  implementar:
    agente: implementador
    resultados:
      terminado: revisar
  revisar:
    agente: reviewer
    resultados:
      aprobado: fin
      cambios_solicitados: implementar
```

La tarea guarda la versión del flujo con la que empezó. Editar el flujo no cambia
automáticamente tareas en curso.

Las referencias al flujo y a sus agentes se resuelven dentro del proyecto de la
tarea. Dos proyectos pueden usar el mismo nombre de flujo sin compartir estado.

Las transiciones definidas se ejecutan mediante reglas de Karajan: no necesitan
una llamada al modelo del orquestador por cada salto. Los casos sin ruta definida
se escalan para decidir cómo seguir.

## Propuesta: contrato de traspaso

Cada ejecución de una etapa produce un registro propio. Al repetir una etapa se
incrementa su intento, conservando las entregas anteriores.

```yaml
tarea: KRJ-42
etapa: revisar
intento: 1
resultado: cambios_solicitados
resumen: El filtro puede dejar una selección inválida.
hallazgos:
  - id: H1
    referencia: src/projects/list.rs
    problema: La selección puede quedar fuera del listado filtrado.
    cambio_solicitado: Ajustarla al cambiar el filtro.
    criterio: Enter funciona aunque el filtro reduzca el listado.
artefactos:
  - tipo: commit
    referencia: "<sha revisado>"
comprobaciones:
  - descripcion: Filtrar con el último proyecto seleccionado.
    resultado: fallo
bloqueos: []
```

El resultado debe estar entre los permitidos para la etapa. Su destino lo resuelve
el flujo. Los campos sin contenido se pueden omitir en el mensaje al modelo.

En la primera implementación, el esquema de salida exige todos los campos del
traspaso y permite arrays vacíos. Los nombres de los campos son los del contrato
Rust serializado en JSON. Cada tarea guarda una copia versionada de su flujo.
La creación por herramienta usa el identificador de llamada para que su repetición
no cree otra tarea; la tarea y su confirmación se guardan en la misma transacción.

Las referencias a artefactos deben identificar el trabajo revisado: commit,
parche, documento u otro resultado, según la tarea. Una ruta por sí sola puede
haber cambiado desde que se escribió el informe.

En una devolución, el siguiente intento recibe los hallazgos pendientes. La
corrección indica cuáles resuelve y aporta evidencia. La revisión posterior puede
confirmarlos o mantenerlos abiertos sin perder el historial.

## Propuesta: mensajes entre agentes

Los mensajes usan un sobre común con identificador, tarea, emisor, destinatario,
tipo, contenido, referencias y, cuando corresponda, identificador del mensaje al
que responden. Los tipos iniciales son:

- `consulta`: solicita una aclaración e indica si bloquea el trabajo actual.
- `respuesta`: contesta una consulta identificada.
- `traspaso`: entrega el resultado de una etapa.
- `bloqueo`: registra un impedimento que requiere resolución.

Una consulta no cambia la etapa de la tarea por sí misma. Una devolución sí lo
hace mediante un resultado del flujo. Karajan transporta y guarda los mensajes;
los agentes no necesitan copiar la conversación completa.

Si un destinatario está ocupado, el mensaje queda en cola hasta un punto seguro
entre turnos. La capacidad del emisor mientras espera una respuesta bloqueante
sigue pendiente; no se le asigna automáticamente una segunda tarea.

## Propuesta: estados de tarea y colas

- `pendiente`: espera el inicio de su primera etapa.
- `en_curso`: un agente ejecuta la etapa actual.
- `esperando_siguiente`: una etapa terminó y espera al agente de destino.
- `bloqueada`: no puede continuar por un impedimento registrado.
- `completada`: alcanzó el final del flujo.
- `cancelada`: se decidió detenerla.

Una devolución vuelve a poner la tarea en espera del agente correspondiente. No
borra el resultado anterior ni crea otra tarea.

Se propone ordenar las colas por prioridad y, a igual prioridad, por orden de
llegada. El comportamiento ante errores, reintentos y entregas duplicadas debe
definirse antes de implementar el planificador.

## Propuesta: control del consumo

- Entregar el encargo, el último resultado relevante y los hallazgos abiertos.
- Acceder a detalles mediante referencias cuando hagan falta.
- Conservar el historial completo para inspección, sin enviarlo por defecto.
- Evitar que el orquestador tenga que repetir resúmenes o confirmar cada avance.
- Paralelizar trabajo independiente y resolver dependencias antes de asignarlo.
- Permitir un límite configurable de devoluciones automáticas; al alcanzarlo,
  dejar la tarea pendiente de decisión del orquestador o del usuario.

Los resúmenes deben conservar requisitos, decisiones y problemas sin resolver.
Reducir tokens a costa de perder esa información puede provocar más trabajo y
revisiones posteriores.

## Pendiente

- Contenido definitivo, edición y versionado de plantillas; resolución de skills
  y rutas al aplicarlas a otro proyecto.
- Validación y versión definitiva de los contratos de tarea, traspaso y mensaje.
- Edición visual de flujos y posibles rutas adicionales.
- Qué cambios del encargo se permiten durante una ejecución y cómo se versionan.
- Límites de devoluciones, reintentos y escalado.
- Mecanismo de atención de consultas y detección de esperas circulares.
- Gestión de ramas y worktrees, acceso a artefactos e integración de cambios.
- Mecanismo de recuperación tras fallos y prevención de ejecuciones duplicadas.
