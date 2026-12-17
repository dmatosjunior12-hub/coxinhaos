# CoxinhaOS — Manifesto de compatibilidade com a API FreeRTOS

**Versão do manifesto:** 1.0.0  
**Estágios cobertos:** Est. 2 (Perfil A) e Est. 3 (Perfil B)  
**Base:** CoxinhaOS v0.3+ (microkernel `#![no_std]`, zero `alloc`, RV32 M-mode + U-mode, PMP NAPOT, uma única syscall `sys_ipc`)

---

## 1. Princípio de reimplementação (regra de não-cópia)

Nenhum arquivo-fonte, cabeçalho, macro inline ou blob binário do projeto FreeRTOS é copiado para este repositório. A camada de compatibilidade reimplementa **apenas nomes e assinaturas públicas** da API FreeRTOS, sobre a primitiva única do CoxinhaOS (`sys_ipc`). Os cabeçalhos compatíveis são gerados localmente e assinados por esta versão do manifesto.

**Regra CI (ausência de arquivos externos/headers copiados):** a build falha se aparecer qualquer cópia de arquivo/cabeçalho externo ao repositório. Verificação automatizada:

- `grep -RIl "FreeRTOS" src/ docs/` deve retornar apenas documentos de projeto, nunca cabeçalhos de implementação (`FreeRTOS.h`, `task.h`, `queue.h`, `semphr.h`, `event_groups.h`, `timers.h`).
- Cabeçalhos de compat locais usam nomes distintos (ex.: `cox_freertos_compat.h`) e trazem somente assinaturas públicas.
- Violação → build falha e CI é interrompido.

---

## 2. Modelo de execução

O CoxinhaOS expõe **uma única syscall** (`sys_ipc`, `ecall`, argumentos em `a0..a5`, saída em `a0..a5`). A camada de compatibilidade FreeRTOS é um multiplexador sobre `sys_ipc`: cada operação lógica (`SYS_*`) é codificada em `a0` (flags/destino) e os payloads em `a1..a4`, `a5`. Não há segunda camada de syscalls nem tabela própria de chamadas do kernel.

Abaixo, `SYS_IPC` designa a syscall subjacente; `SYS_TASK_*`, `SYS_OBJ_*` e `SYS_SLEEP` são códigos de operação lógicos enviados por `sys_ipc`.

---

## 3. Prioridade — inversão FreeRTOS → CoxinhaOS

| FreeRTOS | CoxinhaOS |
|---|---|
| `0` = menor prioridade | `0` = maior prioridade (nível mais alto vence; no mesmo nível o cursor alterna) |
| `configMAX_PRIORITIES-1` = maior | maior ID numérico = menor prioridade efetiva |

Regra de conversão (camada de compat):

```
prio_coxinha = (configMAX_PRIORITIES - 1) - prio_freertos
```

limitada a `[0, MAX_TASKS-1]`. Assim, prioridade 0 do FreeRTOS (menor) recebe o maior ID numérico do CoxinhaOS (menor prioridade efetiva), e vice-versa. A inversão é total e documentada; `vTaskPrioritySet` expõe a escala FreeRTOS e a camada converte internamente.

---

## 4. Perfil A — Estágio 2 (gerenciamento de tarefas)

Tabela: função pública (assinatura reimplementada) → syscall → notas.

| Função pública | Syscall | Notas |
|---|---|---|
| `BaseType_t xTaskCreate(TaskFunction_t pxTaskCode, const char * const pcName, uint16_t usStackDepth, void *pvParameters, UBaseType_t uxPriority, TaskHandle_t *pxCreatedTask)` | `SYS_TASK_CREATE` | Cria tarefa; `uxPriority` sofre inversão (§3). Retorna `pdPASS`/`pdFAIL`. |
| `TaskHandle_t xTaskCreateStatic(TaskFunction_t pxTaskCode, const char * const pcName, uint32_t ulStackDepth, void *pvParameters, UBaseType_t uxPriority, StackType_t *pxStackBuffer, StaticTask_t *pxTaskBuffer)` | `SYS_TASK_CREATE_STATIC` | Idêntico com buffers estáticos fornecidos pelo caller; sem alocação dinâmica (`#![no_std]`, zero `alloc`). |
| `void vTaskDelete(TaskHandle_t xTaskToDelete)` | `SYS_TASK_DELETE` | Remove tarefa do `READY`; libera TCB e blocos zero-copy dela. `NULL` = deleta a si mesma. |
| `void vTaskDelay(const TickType_t xTicksToDelay)` | `SYS_SLEEP` | Bloqueia a tarefa corrente por `xTicksToDelay` ticks; wake por IRQ de timer (sem fila de sono). |
| `void vTaskDelayUntil(TickType_t *pxPreviousWakeTime, const TickType_t xTimeIncrement)` | `SYS_SLEEP` (absoluto) | Acorda em `*pxPreviousWakeTime + xTimeIncrement`; atualiza `*pxPreviousWakeTime`. |
| `TickType_t xTaskGetTickCount(void)` | `SYS_OBJ_QUERY` | Retorna o relógio monotônico do kernel (tickless; derivado do `mtime` do CLINT). |
| `void vTaskSuspend(TaskHandle_t xTaskToSuspend)` | `SYS_TASK_SUSPEND` | Tarefa alvo entra em `Blocked`; `NULL` = suspende a si mesma. |
| `void vTaskResume(TaskHandle_t xTaskToResume)` | `SYS_TASK_RESUME` | Acorda tarefa suspensa de volta ao `READY`. |
| `UBaseType_t uxTaskPriorityGet(TaskHandle_t xTask)` | `SYS_TASK_PRIO_GET` | Retorna prioridade na escala FreeRTOS (0 = menor). |
| `UBaseType_t uxTaskPrioritySet(TaskHandle_t xTask, UBaseType_t uxNewPriority)` | `SYS_TASK_PRIO_SET` | Define prioridade com inversão (§3); retorna a anterior. |
| `void vTaskPrioritySet(TaskHandle_t xTask, UBaseType_t uxNewPriority)` | `SYS_TASK_PRIO_SET` | Mesma operação de `uxTaskPrioritySet`, sem retorno. |
| `TaskHandle_t xTaskGetCurrentTaskHandle(void)` | `SYS_TASK_SELF` | Retorna o handle (ID) da tarefa em execução. |
| `const char *pcTaskGetName(TaskHandle_t xTask)` | `SYS_OBJ_QUERY` | Retorna o nome registrado na criação. |
| `void vTaskStartScheduler(void)` | no-op | O escalonador do CoxinhaOS inicia no boot (`init_cpu` + primeiro `schedule`); existe para compatibilidade e não faz nada. |
| `void taskENTER_CRITICAL(void)` / `void taskEXIT_CRITICAL(void)` | `SYS_IPC` | Entra/sai de seção crítica: máscara de IRQs locais (equivalente a `MIE=0` no kernel) e restaura; aninhável por contador por tarefa. |

Limite do Perfil A: `MAX_TASKS = 16` tarefas simultâneas (implementado: `TCB_TABLE[16]`, 11 criadas em runtime na demo).

---

## 5. Perfil B — Estágio 3 (sincronização e comunicação)

| Função pública | Syscall | Notas |
|---|---|---|
| `QueueHandle_t xQueueCreate(UBaseType_t uxQueueLength, UBaseType_t uxItemSize)` | `SYS_OBJ_CREATE` | Cria fila de objetos (caixa de correio do kernel). |
| `BaseType_t xQueueSend(QueueHandle_t xQueue, const void *pvItemToQueue, TickType_t xTicksToWait)` | `SYS_IPC` | Envia item para fila; bloqueia até `xTicksToWait` se cheia. |
| `BaseType_t xQueueReceive(QueueHandle_t xQueue, void *pvBuffer, TickType_t xTicksToWait)` | `SYS_IPC` | Recebe item da fila; bloqueia até `xTicksToWait` se vazia. |
| `SemaphoreHandle_t xSemaphoreCreateBinary(void)` | `SYS_OBJ_CREATE` | Semaforo binário (fila de 1 slot, item 0). |
| `SemaphoreHandle_t xSemaphoreCreateCounting(UBaseType_t uxMaxCount, UBaseType_t uxInitialCount)` | `SYS_OBJ_CREATE` | Semaforo contável. |
| `SemaphoreHandle_t xSemaphoreCreateMutex(void)` | `SYS_OBJ_CREATE` | Mutex (semaforo binário; herança de prioridade planejada p/ Est. 4+). |
| `BaseType_t xSemaphoreTake(SemaphoreHandle_t xSemaphore, TickType_t xBlockTime)` | `SYS_IPC` | Decrementa/aguarda o semáforo. |
| `BaseType_t xSemaphoreGive(SemaphoreHandle_t xSemaphore)` | `SYS_IPC` | Incrementa/libera o semáforo. |
| `BaseType_t xTaskNotify(TaskHandle_t xTaskToNotify, uint32_t ulValue, eNotifyAction eAction)` | `SYS_IPC` | Envia notificação/valor a outra tarefa; acorda se bloqueada. |
| `uint32_t xTaskNotifyWait(uint32_t ulBitsToClearOnEntry, uint32_t ulBitsToClearOnExit, uint32_t *pulNotificationValue, TickType_t xTicksToWait)` | `SYS_IPC` | Aguarda notificação da tarefa corrente. |
| `EventGroupHandle_t xEventGroupCreate(void)` | `SYS_OBJ_CREATE` | Cria grupo de eventos (flags de sincronização). |
| `EventBits_t xEventGroupSetBits(EventGroupHandle_t xEventGroup, const EventBits_t uxBitsToSet)` | `SYS_IPC` | Define bits do grupo; acorda tarefas esperando. |
| `EventBits_t xEventGroupWaitBits(EventGroupHandle_t xEventGroup, const EventBits_t uxBitsToWaitFor, BaseType_t xClearOnExit, BaseType_t xWaitForAllBits, TickType_t xTicksToWait)` | `SYS_IPC` | Aguarda bits do grupo (todos ou qualquer um). |

Todos os objetos do Perfil B (filas, semáforos, mutex, grupos de evento) são alocados em estruturas estáticas do kernel (sem `alloc`); notificações reusam o latch de IRQ/caixa de 1 slot já existente.

---

## 6. Mapeamento consolidado função → syscall

| Família | Syscall lógica | Usada por |
|---|---|---|
| `SYS_SLEEP` | `sys_ipc` (op sleep) | `vTaskDelay`, `vTaskDelayUntil` |
| `SYS_TASK_CREATE[_STATIC]` | `sys_ipc` (op task create) | `xTaskCreate`, `xTaskCreateStatic` |
| `SYS_TASK_DELETE` | `sys_ipc` (op task delete) | `vTaskDelete` |
| `SYS_TASK_SUSPEND` / `SYS_TASK_RESUME` | `sys_ipc` (op task suspend/resume) | `vTaskSuspend`, `vTaskResume` |
| `SYS_TASK_PRIO_GET` / `SYS_TASK_PRIO_SET` | `sys_ipc` (op task prio) | `uxTaskPriorityGet/Set`, `vTaskPrioritySet` |
| `SYS_TASK_SELF` | `sys_ipc` (op task self) | `xTaskGetCurrentTaskHandle` |
| `SYS_OBJ_CREATE` / `SYS_OBJ_QUERY` / `SYS_OBJ_DELETE` | `sys_ipc` (op objeto) | filas, semáforos, mutex, event groups, `xTaskGetTickCount`, `pcTaskGetName` |
| `SYS_IPC` (op base) | `sys_ipc` | `xQueueSend/Receive`, `xSemaphoreTake/Give`, `xTaskNotify/NotifyWait`, `xEventGroupSetBits/WaitBits`, `taskENTER/EXIT_CRITICAL` |

`vTaskStartScheduler` não gera syscall (no-op).

---

## 7. Versão do manifesto

- **1.0.0** — Perfil A (Est. 2) e Perfil B (Est. 3) definidos; mapeamento sobre `sys_ipc`; inversão de prioridade; regra CI de não-cópia.

---

## 8. Limites conhecidos

- Sem heap/alocação dinâmica (`#![no_std]`, zero `alloc`): tudo estático.
- `MAX_TASKS = 16` (implementado no Estágio 1).
- Preempção só por IRQ de hardware; round-robin entre iguais por cursor de evento, sem quantum.
- Tickless: não há contador de ticks global no kernel; `xTaskGetTickCount` deriva do `mtime`.
