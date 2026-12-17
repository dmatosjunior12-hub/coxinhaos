# CoxinhaOS — Parecer da Fase/Plano (FreeRTOS + JS + LVGL)

**Versão:** 1.0.0  
**Base:** CoxinhaOS v0.3 (microkernel `#![no_std]`, zero `alloc`, RV32 M-mode + U-mode, PMP NAPOT, syscall única `sys_ipc`, alvo de referência QEMU `virt` RV32)

---

## Contexto

O plano estende o CoxinhaOS com (i) uma camada de compatibilidade FreeRTOS (Perfil A em Est. 2, Perfil B em Est. 3 — ver `docs/COMPATIBILIDADE.md`), (ii) um motor JavaScript QuickJS e (iii) um launcher dos exemplos LVGL, mantendo o alvo ESP32-C6/C3 (RISC-V) e a ABI atual do kernel preservada.

---

## Decisões embutidas D1–D9

| Decisão | Conteúdo |
|---|---|
| **D1 — Ordem (estágios)** | Est. 1 = núcleo base (v0.3 já entregue); Est. 2 = Perfil A FreeRTOS (tarefas) com teto ≤ 950; Est. 3 = Perfil B FreeRTOS (filas/semáforo/mutex/notificação/event group) com teto ≤ 1150; Est. 4+ = herança de prioridade, timeouts, quantum; Wi-Fi só em Est. 7 (D2). |
| **D2 — Wi-Fi sem rádio até Est. 7** | A pilha de rede/Wi-Fi é compilada e testada sem hardware de rádio (mock de rádio / driver stub) até o Estágio 7; nenhum código de radiofrequência entra antes disso. |
| **D3 — Execução por formatos existentes** | Tudo roda sobre os formatos já presentes: single-ELF com partições em `memory.x`, TCB estático, PMP NAPOT const-baked, syscall única `sys_ipc`. Não se introduz ELF loader, segundo formato de binário ou novo traço de syscall. |
| **D4 — Alvo ESP32-C6/C3** | O alvo concreto de silício é ESP32-C6 e ESP32-C3 (RISC-V RV32IMC); o QEMU `virt` continua como alvo de referência e CI. Portabilidade segue duas traits: `Architecture` (CPU: trap e PMP) e `Platform` (hardware: ack de IRQ e shutdown). `src/kernel/` depende só de `CurrentPlatform` e do backend selecionado. |
| **D5 — Teto do ELF release** | ≤ 950 KiB (Est. 2, núcleo + Perfil A) e ≤ 1150 KiB (Est. 3, + Perfil B). É tamanho do arquivo ELF em bytes, não SLOC; o SLOC do núcleo tem orçamento separado em `docs/STATUS.md`. Orçamento de flash do binário de compat + runtime, validado no build de release (`opt-level=z`, LTO). |
| **D6 — ABI atual preservada** | A syscall única `sys_ipc` (registradores `a0..a5`, status `OK/DEAD/BAD/BUSY/DENIED`, flags `SEND/RECV/WAIT_IRQ`) não muda. A camada FreeRTOS é multiplexada sobre ela. |
| **D7 — MAX_TASKS = 16** | O kernel suporta até 16 tarefas simultâneas; implementado no Estágio 1 (`TCB_TABLE[16]`, `READY` é `[u16; 16]` por nível + `LEVELS: u32`). |
| **D8 — Motor JS: QuickJS** | O motor JavaScript embarcado é QuickJS (pequeno, escrito em C, fácil de vincular); nada de V8/JerryScript/Espruino. |
| **D9 — Launcher dos exemplos LVGL** | Existe um único launcher que carrega e executa os exemplos LVGL sobre a camada de compat; os exemplos LVGL não são vinculados diretamente no kernel. |

---

## Cortes v1.0 → v1.1

Tabela do que saiu e entrou entre a versão base do plano (v1.0) e a v1.1.

| Item | v1.0 | v1.1 | Motivo do corte / inclusão |
|---|---:|---:|---|
| Perfil A (tarefas: `xTaskCreate`, `vTaskDelete`, `vTaskDelay`, …) | ✅ presente | ✅ mantido | Essencial; sem cortes. |
| Perfil B (filas, semáforo, mutex, notificação, event group) | ❌ ausente | ✅ entra | Prioridade do Est. 3; síncrono sobre `sys_ipc`. |
| QuickJS (motor JS) | ❌ ausente | ✅ entra | Decisão D8; substitui a hipótese anterior de "sem JS". |
| Launcher dos exemplos LVGL | ❌ ausente | ✅ entra | Decisão D9; exemplos LVGL via launcher, não no kernel. |
| Wi-Fi com rádio | ❌ ausente | ❌ continua ausente | D2: rádio só em Est. 7; fica de fora da v1.1. |
| Herança de prioridade (mutex) | ❌ ausente | ❌ continua ausente | Fica para Est. 4+; mutex v1.1 sem herança. |
| Round-robin / quantum | ❌ ausente | ❌ continua ausente | Não há quantum; preempção só por IRQ (D1/D3). |
| Heap / `alloc` | ❌ ausente | ❌ continua ausente | `#![no_std]`, zero `alloc`; tudo estático. |
| `MAX_TASKS` | 8 (v0.3) | 16 (planejado) | D7; `READY` passa `u8` → `u16`. |
| Segunda syscall / tabela própria de syscalls | ❌ ausente | ❌ continua ausente | D3/D6: syscall única `sys_ipc` preservada. |

---

## Regras de validação

- Build de release limpo (`cargo build --release --no-default-features` para produção).
- Binário dentro do teto D5 (≤ 950 KiB Est. 2 / ≤ 1150 KiB Est. 3).
- CI aplica a regra de não-cópia de `docs/COMPATIBILIDADE.md` (§1).
- Alvo de referência: QEMU `virt` RV32; alvo de silício: ESP32-C6/C3.
