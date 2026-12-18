# CoxinhaOS — Documento de Arquitetura (v0.3)

> Microkernel RTOS extremo em Rust `#![no_std]` (zero `alloc`), RV32 M-mode + U-mode,
> isolamento por PMP NAPOT assado em `const fn`, uma única syscall (`sys_ipc`),
> escalonador por níveis (`LEVELS` + cursor round-robin), tickless com `wfi` e fault handler
> que isola e mata só a tarefa culpada.

---

## 1. Visão de 10.000 pés

```
                          ┌───────────────────────────────┐
  U-mode                  │ 5 tarefas de boot (mesmo ELF) │
                          │  task0 timer · task1 uart     │
                          │ task2 app · task3 test        │
                          │ task4 supervisor              │
                          └───────────────┬───────────────┘
                                          │ ecall (sys_ipc) / faults / IRQs
                          ┌───────────────▼───────────────┐
  M-mode                  │  coxinha_trap()               │
                          │   ├─ ecall   → sys_ipc        │
                          │   ├─ irq     → handle_irq     │
                          │   └─ fault   → handle_task_   │
                          │                fault          │
                          │  schedule():                  │
                          │  LEVELS.trailing_zeros()      │
                          │   ├─ ready?  → switch_to      │
                          │   ├─ waiter? → wfi (M-mode)   │
                          │   └─ nada    → shutdown       │
                          └───────────────┬───────────────┘
                                          │
             ┌────────────────────────────┼────────────────────────────┐
             ▼                            ▼                            ▼
        .task_timer                  .task_uart                    .task_app
        PMP: RX data stack            PMP: RX data stack +          PMP: RX data stack
        (nenhum MMIO)                 UART0 4K RW                    (nenhum MMIO)
```

Propriedades centrais:

| Propriedade | Mecanismo |
|---|---|
| Isolamento entre tarefas | PMP NAPOT por tarefa, recarregado em cada troca de contexto |
| Isolamento kernel↔tarefa | nenhuma entrada PMP cobre `0x80000000..0x80010000` em U-mode |
| Escalonamento O(1) | `LEVELS.trailing_zeros()` (nível mais alto) + cursor round-robin entre iguais |
| Kernel sem pilha por tarefa | TrapFrame vive no TCB; pilha única `KERNEL_STACK` 4 KiB |
| Kernel sem bloqueio interno | `Op` de 1 byte no TCB (continuação stackless) |
| Tickless | sem tick, sem contador: `wfi` no M-mode até `mip & mie != 0`; o relógio é do kernel — `mtimecmp` é armado só no menor prazo da fila de 8 sleeps (`SYS_CLOCK`/`SYS_SLEEP`) |
| Zero-copy IPC | 16 blocos NAPOT de 256 B; posse PMP move com o `SEND` |
| Recuperação de falhas | `handle_task_fault`: mata só a tarefa, libera recursos, segue |

---

## 2. Mapa de memória físico (QEMU `virt`, 0x80000000)

| Região | Endereço | Tam. | PMP (U-mode) | Uso |
|---|---:|---:|---|---|
| kernel `.text/.rodata/.data/.bss` | 0x80000000 | ≤ 60 KiB | **nenhum** | código/dados do kernel, TCB_TABLE, READY |
| `.kernel_stack` | 0x8000F000 | 4 KiB | **nenhum** | pilha única do M-mode |
| `.task_timer.text` | 0x80010000 | 4 KiB | RX | timer: dorme por `SYS_SLEEP`, sem MMIO |
| `.task_timer.data` | 0x80011000 | 4 KiB | RW | WATCH_TEXT (103 B) |
| `.task_timer.stack` | 0x80012000 | 4 KiB | RW | pilha da task 0 (topo 0x80013000) |
| `.task_uart.text` | 0x80013000 | 4 KiB | RX | driver de UART |
| `.task_uart.data` | 0x80014000 | 4 KiB | RW | (vazia; reservada) |
| `.task_uart.stack` | 0x80015000 | 4 KiB | RW | pilha da task 1 (topo 0x80016000) |
| `.task_app.text` | 0x80016000 | 4 KiB | RX | app cliente |
| `.task_app.data` | 0x80017000 | 4 KiB | RW | APP_TEXT (155 B) |
| `.task_app.stack` | 0x80018000 | 4 KiB | RW | pilha da task 2 (topo 0x80019000) |
| `.task_test.text` | 0x80019000 | 4 KiB | RX | teste de preempção (t0 vivo sob MTIP) |
| `.task_test.data` | 0x8001A000 | 4 KiB | RW | TEST_OK / TEST_FAIL |
| `.task_test.stack` | 0x8001B000 | 4 KiB | RW | pilha da task 3 (topo 0x8001C000) |
| `.task_sup.text` | 0x8001C000 | 4 KiB | RX | supervisor |
| `.task_sup.data` | 0x8001D000 | 4 KiB | RW | dados do supervisor |
| `.task_sup.stack` | 0x8001E000 | 4 KiB | RW | pilha do supervisor |
| `.task_worker.text` | 0x8001F000 | 4 KiB | RX | código dos workers |
| `.task_stacks` | 0x80020000 | 64 KiB | RW por pilha | 16 pilhas de 4 KiB indexadas por ID |
| `.ipc_pool` | 0x80030000 | 4 KiB | posse móvel | 16 blocos × 256 B (NAPOT) |

### MMIO (QEMU virt)

| Periférico | Endereço | Janela PMP da tarefa | Dono |
|---|---:|---|---|
| CLINT (msip/mtimecmp/mtime) | 0x02000000 | — (só o kernel) | kernel (`SYS_CLOCK`/`SYS_SLEEP`) |
| UART0 (16550) | 0x10000000 | NAPOT 4 KiB RW | task 1 |
| PLIC | 0x0C000000 | — (só o kernel) | kernel |
| sifive_test (poweroff) | 0x00100000 | — (só o kernel) | kernel |

`mtimecmp` (hart 0) = `0x02004000` (u64), `mtime` = `0x0200BFF8` (u64), `timebase` = 10 MHz.

### Tabela PMP por tarefa (8 entradas, pré-assadas)

| Entrada | Task 0 (timer) | Task 1 (uart) | Task 2 (app) | Task 3 (test) |
|---|---|---|---|---|
| 0 | timer.text RX | uart.text RX | app.text RX | test.text RX |
| 1 | timer.data RW | uart.data RW | app.data RW | test.data RW |
| 2 | timer.stack RW | uart.stack RW | app.stack RW | test.stack RW |
| 3 | *(OFF)* | UART0 4 KiB RW | *(OFF)* | *(OFF)* |
| 4 | bloco 1 (watchdog) RW | *(OFF → recebe no SEND)* | bloco 0 (msg) RW | bloco 2 (relatório) RW |
| 5–7 | livres (posse móvel) | livres | livres | livres |

Todas as entradas têm `L=0` (lock off → M-mode ignora PMP), `A=NAPOT` e são
escritas em `pmpaddr0..7`/`pmpcfg0..1` a cada `context_switch_to`.

---

## 3. Estruturas de dados

### 3.1 TCB (`#[repr(C)]`, layout casado com o asm)

```
offset 0     tf: TrapFrame            regs[0..32] (4*i) + pc (128)         132 B
offset 132   arch: ArchPmpConfig      addr[8] (132..160) + cfg[2] (164,168) 40 B
offset 172   op: Op                   1 B tag (+1 B payload)  → RecvReply(u8)|Sleep(u8)
offset 174   state: State             Ready | Blocked | Faulted
offset 175   mbox_valid, mbox_from, mbox_block ... mbox[4]
```

`mscratch` = ponteiro para o TCB ativo **durante o U-mode**; `_trap_vector` faz
`csrrw sp, mscratch, sp` e grava o quadro direto no TCB. `Tcb.arch` é a cópia
mutável da configuração PMP const-assada (o kernel a altera só em
`set_ipc_block_owner`).

### 3.2 Estado global do kernel (BSS, ~1,5 KiB)

```rust
static mut TCB_TABLE: [TaskControlBlock; 16];
static mut PRIO: [u8; 16];               // prioridade efetiva (0 = maior)
static mut READY: [u16; 16];             // READY[p] = bitmap do nível p
static mut LEVELS: u32;                  // bit p = nível p tem tarefa pronta
static mut CURSOR: [u8; 16];             // último id despachado em cada nível
static mut CUR: u8;                      // tarefa ativa
static mut BLOCK_OWNER: [u8; 16];        // 0xFF = livre
static mut SLEEPERS: [u64; 8];           // fila de prazos (8 slots)
static mut SLEEP_WHO: [u8; 8];           // id dono de cada slot
```

### 3.3 ABI de `sys_ipc` (zero-translation)

| Reg | Entrada | Saída |
|---|---|---|
| `a0` | `(flags << 8) \| destino` (destino 0xFF = "qualquer") | `(remetente << 8) \| status` |
| `a1..a4` | payload (4 palavras) | payload do remetente |
| `a5` | bloco zero-copy (0..15) ou 0xFF | bloco recebido |

`flags`: `SEND=1`, `RECV=2`, `TASK_CREATE=8`, `TASK_EXIT=16`, `TASK_KILL=32`,
`TASK_YIELD=64`, `CLOCK=128`, `SLEEP=256`, `STAT=512`. `status`: `OK=0`, `DEAD=1`,
`BAD=2`, `BUSY=3` (caixa cheia; `a3=MBOX_TAG`), `DENIED=4` (sem capacidade).

**Capacidades estáticas** (const-assadas no boot, testadas por AND em O(1)):
`SEND_MASK[t]` = bitmask de destinos que `t` pode endereçar;
`CREATE_MASK` = quem pode criar tarefas; `KILL_MASK[t]` = quem a tarefa `t` pode matar.
Sem bit → `ST_DENIED`, sem tocar em estado nenhum.
`IRQ_MASK` não existe mais: o timer é do kernel (`SLEEP`), nenhuma tarefa espera IRQ.

| Combinação | Semântica |
|---|---|
| `SEND` | entrega payload a `destino`; se ele espera → Direct Process Switch; senão caixa de 1 slot; retorna `OK`, `DEAD` (task morta) ou `BAD` |
| `RECV` | consome a caixa se houver; senão bloqueia até um `SEND` (de qualquer um, destino 0xFF) |
| `SEND\|RECV` | chamada síncrona: envia + bloqueia esperando reply do destino |

---

## 4. Linha do tempo da demo (v0.2) — ordem observada no QEMU

```
 t=0.0   M-mode  init_cpu: mtvec, mie.MTIE=1, mcounteren/scounteren.TM=1, mtimecmp=u64::MAX
                 spawn 0..3 (TCB zerado) · capacidades · blocos 0→app, 1→timer, 2→test
                 READY=0b1111 → next=0 (timer)
         U-mode  task0: RECV(any) → bloqueia                READY=0b1110 → next=1 (uart)
         U-mode  task1: RECV(any) → bloqueia                READY=0b1100 → next=2 (app)
         U-mode  task2: SEND|RECV → timer {REQ_DELAY, 400}
                 timer já esperava → completa → DIRECT SWITCH (higher=0) → timer
         U-mode  task0: recebeu (from=2) → mtimecmp=mtime+4_000_000 → WAIT_IRQ(7) → bloqueia
                 READY=0b1000 → next=3 (test): loop quente com padrão em t0 (700 ms, rdtime)
 t≈0.4   ⚡ MTIP (armado pelo driver) — TRAP DE HARDWARE EM U-MODE:
         async:1, mcause=0x80000007, MPP=U, mepc∈[0x80019000..]  (dentro da task 3)
         "PREEMPT task 3 interrompida em U-mode pela IRQ 7 (trap de hardware, MPP=U)"
         ack_and_mask(7): mtimecmp=MAX (+read-back) → wake(timer) → schedule:
         READY=0b1001 → trailing_zeros → timer
         U-mode  task0: SEND→app (reply OK+ST_OK). app é prio 2; READY tem timer(0) pronto
                 → higher = READY & 0b11 = bit0 ≠ 0 → SEM direct switch (A2)
                 timer volta ao schedule; RECV → bloqueia. READY=0b1100 → next=2 (app)
         U-mode  task2: "[app] Ola..." copia APP_TEXT → bloco 0 → SEND|RECV → uart (posse viaja)
         U-mode  task1: imprime bloco 0 (MMIO UART0) → ack a2=ACK_TAG devolve bloco → block
         U-mode  task2: SEND puro → timer {REQ_WATCHDOG, 800} → DIRECT SWITCH → timer
         U-mode  task0: mtimecmp=mtime+8_000_000 → WAIT_IRQ(7) → bloqueia → next=2 (app)
         U-mode  task2: lê 0x80000000 → LOAD ACCESS FAULT mcause=5 mtval=0x80000000
                 handle_task_fault(2): Faulted, bit2→0, bloco 0 liberado, dump console
                 READY=0b1000 → next=3 (test retoma o loop quente do ponto exato)
 t≈0.7   U-mode  task3: loop termina; t0 == padrão (restaurado pelo _arch_switch_to)
                 → "[test] ... t0 preservado (ok)" via bloco 2 → UART → ack → RECV → bloq.
                 READY=0; há waiter (timer em Sleep) → wfi M-mode  ← CPU dorme ~0.8 s
 t≈1.2   MTIP ↑ → poll mip&mie → handle_irq(7) → mtimecmp=MAX → wake(timer) → timer:
         kind==REQ_WATCHDOG → SEND|RECV → UART (bloco 1; a UART devolve no ack — repetível)
         U-mode  task1: imprime "[timer->uart] watchdog: ..." → ack → bloqueia
         U-mode  task0: recebe ack(bloco 1 de volta) → RECV → bloqueia
         READY=0; sem waiter; IRQ_LATCH=0; is_deadlocked()=false → quiesce(false) → FINISHER_PASS → exit(0)
```

### Traps observados no QEMU (`-d int`)

```
19 × user_ecall   (mcause=8; um por sys_ipc)
 1 × fault_load   (mcause=5, mtval=0x80000000; o fault intencional da task 2)
 1 × m_timer      (async:1, mcause=0x80000007; a preempção da task 3 — trap de hardware)
 0 × illegal_instruction · 0 × irq de loop
```

## 5. Máquina de estados de uma tarefa

```
                    spawn()
                      │
                      ▼
                 ┌─────────┐   block (SEND wait / RECV / SLEEP)
                 │  READY  │◄──────────────────────────────┐
                 │ bit=1   │─────────────────────────────┐ │
                 └────┬────┘                             │ │ wake (SEND chega /
      trailing_zeros  │                                  │ │  IRQ chega)
                      ▼                                  ▼ │
                  running (U-mode)                ┌──────────────┐
                      │ ecall                    │   BLOCKED    │
                      └──→ sys_ipc ─────────────►│ bit=0        │
                                               │ Op: RecvReply│
                                               │     Sleep    │
                                               └──────────────┘
                      │
                      │ fault (PMP / illegal)
                      ▼
                 ┌──────────┐
                 │ FAULTED  │  bit=0, Op=None, blocos liberados,
                 │ terminal │  waiters acordados com ST_DEAD
                 └──────────┘
```

Regras:

* `READY` bit = tarefa executável (running ∈ READY).
* Bloquear = `bit→0` + gravar `Op`. Acordar = `bit→1` + `Op→None`.
* `Faulted` é terminal; o slot do TCB pode ser reutilizado por um `spawn` futuro.
* Direct Process Switch não mexe no estado do remetente além do `RecvReply` natural:
  o destino completo é selecionado via `context_switch_to` sem passar pelo bitmap.

---

## 6. Tratamento de trap (fluxo detalhado)

```
_trap_vector (mtvec, DIRECT):
  csrrw sp, mscratch, sp        sp = &TCB ativo ; mscratch = sp do usuário
  sw x1..x31 → 4*i(sp)          (x2 vem do mscratch; gravado em 8(sp))
  tf.pc = mepc                  (128(sp))
  a0 = mcause ; a1 = mtval ; a2 = (mstatus >> 11) & 3   (MPP)
  sp = _kernel_stack_top
  call coxinha_trap(a0, a1, a2) → nunca retorna
```

`coxinha_trap` (Rust):

```
if MPP == 3 (veio do M-mode) → console::fatal + shutdown   (bug do kernel)
if mcause & (1<<31):                                        (interrupção)
    handle_irq(mcause & 0x7fffffff)
       └─ apenas timer: desarma mtimecmp e acorda tarefas em Sleep cujo prazo venceu
elif mcause == 8:                                            (ecall de U-mode)
    tf.pc += 4                       ← REGRA: mepc += 4 (não reexecuta o ecall)
    sys_ipc(CUR)
else:
    handle_task_fault(CUR, mcause, mtval)
schedule()
```

**Por que IRQ por poll e não por trap?** O kernel roda com `MIE=0`, então IRQ nunca
preempte código Rust: `schedule()` faz poll de `mip & mie` (barato, sem lock) e o
`wfi` acorda no evento. O único trap assíncrono possível seria o de timer durante
U-mode — e como o `mret` restaura `MIE=1` só para o U-mode enquanto `mie.MTIE=1`
está ligado, um MTIP durante a execução de uma tarefa **trapa para `_trap_vector`**
(caso em que `handle_irq` roda com o TrapFrame da própria tarefa já salvo e o
`schedule()` decide quem roda). As duas vias convergem no mesmo `handle_irq`.

---

## 7. Posse de bloco zero-copy (por que é seguro)

* Bloco `b` = `IPC_POOL + b*256`, NAPOT codificado por `ArchPmpConfig::napot`
  em tempo de compilação (`BLOCK_NAPOT: [u32; 16]`).
* `BLOCK_OWNER[b]` é a verdade do kernel; `set_ipc_block_owner(b, Some(t))`
  **remove** o NAPOT de todas as tarefas e **adiciona** na 1ª entrada livre (4..7)
  de `tcb(t).arch`.
* No `SEND` com `a5 != 0xFF`: se `BLOCK_OWNER[b] != cur` → `ST_BAD` (ninguém lê o
  bloco de outro). Caso contrário a posse viaja junto com a mensagem.
* No `RECV`, `a5` devolve o bloco recebido — é assim que o app recupera
  o bloco 0 depois do `SEND|RECV` para a UART, e o timer recupera o bloco 1 depois
  do ack.
* Em `handle_task_fault`, todo bloco cujo dono é a tarefa morta é devolvido ao
  pool (`BLOCK_OWNER = 0xFF` + `set_ipc_block_owner(b, None)`).

Invariante: **um bloco tem no máximo um dono em `tcb.arch` de uma tarefa viva**, e
o endereço/máscara é sempre NAPOT-legal (validado no build). Um ponteiro de pilha
arbitrário nunca entra em PMP — a tarefa só pode nomear blocos 0..15.

---

## 8. O que quebra se você mexer (armadilhas)

| Mexer em | Consequência |
|---|---|
| Ordem dos campos do `TaskControlBlock` | asm lê `tf` em 0 e `arch` em 132; quebra o switch. Há `const _: () = assert!(size_of...)` sugerido para CI. |
| Remover `t0` de `out("t0")` no `sys_call` | o compilador pode manter valor vivo em `t0` atravessando o ecall e corromper a tarefa |
| Esquecer `mtimecmp=MAX` no desarme do timer | loop infinito de reentrada de IRQ (MTIP fica colado em 1) |
| Esquecer `tf.pc += 4` no ecall | a tarefa reexecuta o ecall para sempre (loop de syscall) |
| Deixar `mtimecmp=0` no boot com `mie.MTIE=1` | MTIP nasce ativo → interrupção fantasma antes do primeiro prazo de `SLEEP` |
| PMP com `L=1` | M-mode também passa a ser filtrado → kernel perde acesso ao próprio TCB |
| Região PMP fora de potência de 2 | `assert!` de `const fn napot` quebra o **build** (proposital) |
| `.ipc_pool` desalinhado de 256 B | `ASSERT` do `memory.x` quebra o **link** (proposital) |
| Nova `.task_*.text` sem endereço explícito no `memory.x` | o linker empacota a seção DENTRO da página da task vizinha → fetch access fault em runtime (aconteceu com `.task_test`; o `ASSERT(ADDR(...) == ...)` agora pega no link) |
| Editar só o `memory.x` e rodar `cargo build` | sem `build.rs` com `rerun-if-changed`, o cargo não re-linka e o linker usa o mapa velho |
| `rdtime` em U-mode com S-mode presente | exige `mcounteren.TM=1` **e** `scounteren.TM=1`; senão `illegal instruction` |
| `csrr t0` com `lateout(reg) _` disputando registrador | o assembler pode alocar o mesmo reg para input e lateout; use regs fixos ou literais no asm do teste |
| `wfi` em U-mode | instrução ilegal (mcause=2) num hart com S-mode; o `wfi` é sempre do kernel em M-mode |

---

## 9. Como a demo foi validada

1. `cargo build --release` — limpo, sem warnings (rustc 1.100.1, `riscv32imac-unknown-none-elf`).
2. `qemu-system-riscv32 -machine virt -nographic -bios none -kernel target/riscv32imac-unknown-none-elf/release/coxinhaos`
   → sai com código **0** em ~1.2 s; saída byte-a-byte igual a `docs/saida_esperada.txt`,
   determinística em execuções repetidas.
3. `-d int -D log`: 215 traps — 213 `user_ecall` + 1 `fault_load` (`mtval=0x80000000`) +
   1 `m_timer` (`async:1`, `mcause=0x80000007` — a preempção de hardware da task 3);
   nenhum `illegal_instruction`, nenhuma IRQ repetida.
4. ELF inspecionado: `.task_timer.text=0x80010000` (226 B), `.task_uart.text=0x80013000` (108 B),
   `.task_app.text=0x80016000` (114 B), `.task_test.text=0x80019000` (158 B),
   `.ipc_pool=0x80030000` (4096 B).
5. O binário inteiro tem ~47 KiB (sem `alloc`, sem libc, zero dependências).
6. Testes de mutação (em cópias descartáveis, cada bug reintroduzido deve falhar):
   A1 sem restauração de `t0` → `[test] FALHA: t0 foi corrompido durante a preempcao!`;
   A3 `shutdown(false)` → exit code 1; A4 sem `APP→TIMER` → app recebe `ST_DENIED`.
7. v0.3 (segunda rodada): deadlock sintético → linha `DEADLOCK` + exit 1 (demo normal exit 0);
   `flags==0` → `ST_BAD`; `--no-default-features` compila limpo e roda sem a linha PREEMPT
   (feature `trace`); watchdog agora decide por sonda `ST_DEAD`.
