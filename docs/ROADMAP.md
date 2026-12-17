# CoxinhaOS — ROADMAP (8 estágios, 0–7)

Roteiro de execução conforme o **Prompt Mestre v1.1** (§6). Cada estágio termina com:
build limpo sem warnings, saída do QEMU determinística vs referência, `-d int` estável,
teste de mutação do que foi adicionado, `docs/STATUS.md` atualizado e gate de SLOC/ELF
(separados; definições em `docs/STATUS.md`).

> Estágio 0 já concluído (baseline v0.3, verificado no QEMU).

| Est. | Nome | Entrega (com o que vem de fora) | Aceite executável no QEMU | Δ núcleo | Acum. |
|------|------|---------------------------------|---------------------------|----------|-------|
| **0** | *(concluído, v0.3)* | kernel base, demo 4 tasks, errata de 24 achados fechada | `docs/saida_esperada.txt`, exit 0 (repouso) / 1 (deadlock/pânico), `-d int` estável | — | **503** |
| **1** | Núcleo usável | tempo (`SYS_CLOCK`/`SYS_SLEEP` tickless, fila de prazos), `MAX_TASKS=16` (bitmap u32), prioridade configurável + round-robin entre iguais, `SYS_TASK_CREATE`/`EXIT`/`KILL`/`YIELD`, pool fixo de stacks | 16 TCBs vivos (11 criados em runtime; a 12ª criação devolve `ST_BUSY`); 2 tarefas iguais alternam 6,7,6,7; `sleep` acorda no ms; shell mínimo `ps`/`free` | +110–190 | **≤ ~700** |
| **2** | Workspace + FreeRTOS Perfil A | workspace multi-crate; `syscall-abi`; `freertos-shim` A; `userlib`; build C+Rust; app C de exemplo | app C em U-mode: `xTaskCreate`×3, `vTaskDelay(100)` alterna, `xTaskGetTickCount` coerente | +0 | **≤ ~950** |
| **3** | Objetos + Perfil B + VFS (LittleFS) | `SYS_OBJ_*` (fila, semáforo, mutex c/ herança de prioridade, notificação, event group; pool const de 32; `Op` 1 B); shim B; **LittleFS** em `servers/vfs` + `SYS_SHARE` (bloco grande) | app C usa `xQueueSend`/`Receive`, `xSemaphoreTake`/`Give` (herança de prioridade demonstrável), `xTaskNotify`; VFS grava/lê arquivo | +130–200 | **≤ ~1150** ⚠ (D5) |
| **4** | Display + LVGL + launcher dos exemplos | `servers/lvgl` com **LVGL**; framebuffer simulado no QEMU (virtio-gpu/console dump); input simulado; launcher montado com widgets/exemplos do próprio LVGL | launcher LVGL renderiza no framebuffer simulado; tela troca com input; RAM do pool LVGL dentro do orçamento | +0 | **≤ ~1150** |
| **5** | Ecossistema JS existente | **QuickJS** (ou Duktape) em `servers/js-runtime`; adaptadores: **KryonOS** (`app.json`+`main.js`) e **Bruce** (`require("display"/"storage"/"gpio"/"keyboard"/"dialog")`, scripts de `/BruceJS`); instalador = copiar arquivos para o VFS (sem loja própria) | rodar um `main.js` de app KryonOS real desenhando no LVGL e lendo arquivo do VFS; rodar um `.js` estilo Bruce usando display+storage | +0 | **≤ ~1150** |
| **6** | Placa real (ESP32‑C6/C3) | `arch-esp32c*` (boot, clock, UART, timer, INTC), `memory.x` da placa, flash loader, `hal-peripherals` real (SPI display/touch), CI com `espflash`/QEMU‑c3 | firmware de demo + shim A/B + launcher na placa; display e touch físico | 0 (crate próprio) | — |
| **7** | Horizontes (condicionais) | `net`: **lwIP** + blobs Wi‑Fi (D2); `store-client`: catálogos existentes (Bruce App Store / Tactility App Hub) por HTTP; `js-runtime` ganha `require("wifi")`; loader **ELF de posição fixa** (Tactility) | definido após o Estágio 6 | — | — |

## Sinais de alerta (parar e replanejar)

* Kernel passou do teto → mover para módulo.
* Precisou de `alloc` no kernel → errado.
* Componente externo pediu reescrita → reavaliar a escolha (existe outro?) ou isolar.
* Wi‑Fi exigiu IDF inteiro → decidir D2 antes de investir.
* LVGL pediu mais RAM → redimensionar `memory.x` (é dado de build).

## Decisões embutidas (D1–D9)

Ver `docs/PARECER_FASE_PLANO.md`.

## Cortes v1.0 → v1.1

Ver `docs/PARECER_FASE_PLANO.md` (tabela do que saiu e entrou).
