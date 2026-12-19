# 🍗 CoxinhaOS (v0.3)

**Microkernel RTOS extremo, portável e blindado contra falhas de hardware — Rust puro (`#![no_std]`, zero `alloc`).**

Inspirado em seL4/F9, Resea, SKRTOS_sparrow e uLipe/ulmk. Alvo de referência: **QEMU `virt` RV32**
(`riscv32imac-unknown-none-elf`), com fronteira de portabilidade pronta para ARM Cortex-M (STM32),
ESP32 (RISC-V) e RP2040/RP2350.

```
$ cargo run --release
[coxinhaos] boot ok | kernel M-mode @0x80000000 + 5 tasks U-mode | 1 syscall (sys_ipc) | PMP NAPOT + capabilities | tickless
[coxinhaos] PMP: cada task ve so a propria particao + MMIO do driver; .ipc_pool = 16 blocos NAPOT de 256 B
[coxinhaos] PREEMPT task 3 interrompida em U-mode pela IRQ 7 (trap de hardware, MPP=U)
[app] Ola do U-mode! Dormi 400 ms em tickless (wfi) e esta linha saiu do bloco zero-copy 0 (.ipc_pool, 256 B) direto na UART.

[coxinhaos] FAULT task 2 mcause=5 (load access (PMP negou leitura)) mtval=0x80000000
[coxinhaos] -> task marcada Faulted e fora do ready_bitmap
[coxinhaos] -> kernel, timer, uart e test SEGUEM VIVOS (isolamento por hardware)
[test] preempcao de hardware no meio do loop quente: t0 preservado (ok)
[timer->uart] watchdog: a task 2 morreu no PMP fault e o sistema SEGUE VIVO: timer, uart e kernel ok!

[coxinhaos] ready_bitmap=0, nenhuma IRQ pendente, nenhum prazo pendente, nenhuma task esperando reply: sistema em repouso -> shutdown limpo
```

A demo inteira roda em **U-mode**: 5 tarefas de boot (e 11 criadas em runtime) isoladas por PMP que só falam por uma única syscall,
com capacidades estáticas (`SEND_MASK`). A task 2 morre de propósito lendo `0x80000000`
(RAM do kernel); o fault handler a remove do `ready_bitmap` e o resto do sistema — kernel, driver
de timer, driver de UART e task de teste — continua vivo e termina o trabalho sozinho. A task 3 é
um teste de regressão vivo: um loop quente com um padrão preso em `t0` é **preemptado de verdade**
pelo MTIP do driver de timer (`PREEMPT ... MPP=U`) e só reporta `(ok)` se o contexto voltou intacto.

---

## 1. A arquitetura em um mapa

```
 U-mode  ┌──────────────┐ ┌──────────────┐ ┌──────────────┐ ┌──────────────┐
         │ task 0 TIMER │ │ task 1 UART  │ │ task 2 APP   │ │ task 3 TEST  │
         │ prio 0 (max) │ │ prio 1       │ │ prio 2       │ │ prio 3       │
         │ sem MMIO     │ │ MMIO: UART0  │ │ sem MMIO     │ │ sem MMIO     │
         └──────┬───────┘ └──────┬───────┘ └──────┬───────┘ └──────┬───────┘
                │        sys_ipc (a0..a5, ecall)  │                │
 ───────────────┼───────────────┼────────────────┼────────────────┼─────────
 M-mode  ┌──────▼───────────────▼────────────────▼────────────────▼───────┐
         │  coxinha_trap → sys_ipc / handle_irq / fault handler          │
         │  LEVELS/READY[16] ── pick(): nível + cursor (RR, sem quantum) │
         │  TCB_TABLE[16] (TrapFrame + PMP const-baked + Op)             │
         │  .ipc_pool: 16 blocos NAPOT de 256 B (posse móvel)            │
         └───────────────────────────────────────────────────────────────┘
```

| Arquivo | Papel | Linhas totais (wc -l) |
|---|---|---:|
| `crates/arch/src/lib.rs` | Fronteira de portabilidade: `TrapFrame`, `ArchPmpConfig` (NAPOT em `const fn`), `trait Architecture`, constantes ABI | 192 |
| `crates/arch-riscv/src/lib.rs` | **Todo** o `asm!` e CSRs: `_trap_vector`, `_arch_switch_to`, PMP, `mret`, `wfi`, `set_ipc_block_owner` | 155 |
| `crates/kernel/src/lib.rs` | Núcleo agnóstico: escalonador, `sys_ipc`, capacidades, fault handler, IRQ, bloco zero-copy, `tcb_table()` | 486 |
| `crates/platform/src/lib.rs` | `trait Platform`: relógio, timer, ack de IRQ, shutdown | 29 |
| `crates/platform-qemu/src/lib.rs` | Backend QEMU `virt` (CLINT, `sifive_test`) | 96 |
| `crates/console/src/lib.rs` | Console do kernel (M-mode): UART0 polled, fault, preempção, fim (fora do orçamento do núcleo) | 83 |
| `src/main.rs` | Boot estático + 5 tarefas U-mode de boot (timer/uart/app/test/supervisor) + tarefas de runtime (shell `ps`/`free`) + `panic_handler` | 691 |

**SLOC do núcleo (cloc): 673**, abrangendo `crates/kernel`, `crates/arch-riscv`, `crates/platform-qemu`, `crates/platform` e `crates/arch`. Exclui comentários, linhas em branco e `crates/console` (fora do orçamento do núcleo).

### Contagem

`crates/arch/src/lib.rs` 192 · `crates/arch-riscv/src/lib.rs` 155 · `crates/kernel/src/lib.rs` 486 → 833 linhas totais nestes três ficheiros. O SLOC de 673 (cloc) soma as cinco crates do escopo do kernel, não apenas estas três.
O salto sobre a v0.2 (484, só kernel+arch) vem do Estágio 1 (tarefas de runtime, `SLEEP`/`CLOCK`/`STAT`, prioridades) e da camada `platform`, além da errata. Evolução por fatia: `docs/STATUS.md`. O `src/main.rs` (691 totais) é BSP + demo e fica fora da contagem do núcleo.

---

## 2. As sacadas de redução extrema (e as proteções)

### 2.1 Prioridade por nível + cursor — sem listas encadeadas

Cada tarefa tem `PRIO[t]` (0 = maior prioridade; no boot `prio = id`). **Não existe
`next`/`prev`, nem fila.** O nível mais alto vence e, dentro dele, um cursor rotaciona:

```rust
let p = LEVELS.trailing_zeros() as usize;   // nível mais alto com tarefa pronta
let bm = READY[p] as u32;                   // bitmap das tarefas prontas no nível p
let after = bm & !((1 << (CURSOR[p] + 1)) - 1);  // ids depois do último despachado
let next = (if after != 0 { after } else { bm }).trailing_zeros();  // senão, volta ao topo
```

Cada nível é um bitmap de 16 bits; bloquear/acordar é mexer em um bit e o cursor só rotaciona no evento de escalonamento.

### 2.2 Tickless com desarme automático de IRQ (blindagem anti-tempestade)

O kernel **não tem contador de ticks (tickless)**. O relógio é gerenciado pelo kernel
via syscall `SLEEP(ms)`: o chamador calcula `mtime + ms × TICKS_PER_MS`, grava o prazo numa
fila estática de 8 slots, bloqueia e o kernel arma `mtimecmp` só no menor prazo pendente. Se
não houver nada runnable, o kernel executa **`wfi` em M-mode** (CPU dorme de verdade; zero ticks).
Quando o prazo vence, o CLINT levanta MTIP, `wfi` acorda, o poll `mip & mie` captura a IRQ, o
kernel desarma `mtimecmp` (`u64::MAX`, hi primeiro depois lo) e acorda todas as tarefas cujo
prazo já venceu. Não existe `WAIT_IRQ`, nem `IRQ_LATCH`, nem driver de timer em U-mode — o CLINT
é acessado apenas pelo kernel em M-mode.

### 2.3 Single Kernel Stack, indexada por core

Não existe pilha privilegiada por tarefa. `_trap_vector` salva os 31 GPRs + `mepc` **dentro do
TCB ativo** (`mscratch` = ponteiro do TCB; `csrrw sp, mscratch, sp` troca o sp de usuário pelo
TCB em um ciclo) e só então `la sp, _kernel_stack_top` (a `KERNEL_STACK` única de 4 KiB, em
`.kernel_stack` = `0x8000F000..0x80010000`). Como o kernel é *stackless* (item 2.4), a pilha
nunca cresce: todo trap recomeça do topo.

### 2.4 Continuação stackless

O kernel nunca suspende função no meio. Bloquear = gravar um `enum Op` no TCB:

```rust
enum Op { None, RecvReply(u8), Sleep(u8) }   // RecvReply(0xFF) = RECV de qualquer um
```

…e voltar ao laço de despacho. Não há `sleep()`/`yield()` bloqueantes dentro do kernel nem continuação de pilha (as syscalls `SLEEP`/`YIELD` só marcam estado e voltam ao despacho).

### 2.5 Uma única syscall (`sys_ipc`) + `mepc += 4`

Sem mutex, semáforo, fila. Tudo é `sys_ipc` com flags `SEND=1`, `RECV=2`,
`TASK_CREATE=8`, `TASK_EXIT=16`, `TASK_KILL=32`, `TASK_YIELD=64`, `CLOCK=128`,
`SLEEP=256`, `STAT=512`.
No trap de `ecall` de U-mode (`mcause == 8`) o kernel **soma 4 ao pc salvo antes de retornar**
(`tcb(cur).tf.pc += 4`), senão a tarefa reexecutaria o mesmo `ecall` infinitamente.

### 2.6 ABI Zero-Translation (sem `struct Message`)

Os argumentos são os próprios registradores do `TrapFrame`:

```
entrada: a0 = (flags << 8) | destino     a5 = bloco zero-copy (0..15 | 0xFF = nenhum)
         a1..a4 = 4 palavras de payload
saída:   a0 = (remetente << 8) | status  a5 = bloco recebido
         a1..a4 = payload recebido      status: 0 OK · 1 DEAD · 2 BAD
```

O kernel copia `dst_tcb.regs[A1..A4] = src_tcb.regs[A1..A4]` direto, sem struct intermediária.

### 2.7 IPC síncrono com Direct Process Switch + doação de time-slice

Se o destino de um `SEND` já está bloqueado em `Recv`/`RecvReply` (dele ou "qualquer um"), o
kernel completa o destino e **entrega a CPU a ele sem passar pelo escalonador** — o remetente
fica pronto e retoma quando o destino bloquear (doação do time-slice restante). `SEND|RECV`
juntos formam a chamada síncrona (pedido + espera de reply); `SEND` puro devolve `ST_OK` (ou
`ST_DEAD` se o destino está morto) e entrega a mensagem na caixa de entrada de 1 slot.

### 2.8 Janela zero-copy alinhada em bloco fixo (blindagem PMP/MPU)

Nada de ponteiro arbitrário de pilha. O `.ipc_pool` é uma região de 4 KiB em `0x80030000`
dividida em **16 blocos NAPOT de 256 B** — o alinhamento é garantido pelo linker (`ASSERT`) e
as máscaras NAPOT são assadas em `const fn`. A tarefa escreve no bloco e passa **só o índice**
em `a5`; o kernel valida a posse (`BLOCK_OWNER[16]`) e **move a permissão PMP** do bloco de
quem envia para quem recebe (`set_ipc_block_owner`), então o bloco atravessa o sistema sem
nenhuma cópia. O app escreve a mensagem no bloco 0 e a UART a lê do mesmo bloco.

### 2.9 Static Register Baking (`const fn` para MPU/PMP)

Todo endereço/máscara NAPOT é calculado em tempo de compilação, com validação que **quebra o
build** se a região for torta (tamanho não potência de 2, base desalinhada — regra de hardware):

```rust
pub const fn napot(base: usize, size: usize) -> u32 {
    assert!(size >= 8, "NAPOT: tamanho minimo 8 bytes");
    assert!(size.is_power_of_two(), "NAPOT: tamanho deve ser potencia de 2");
    assert!(base & (size - 1) == 0, "NAPOT: base deve estar alinhada ao tamanho");
    ((base as u32) >> 2) | (((size as u32) >> 3) - 1)
}
```

Na troca de contexto o kernel só despeja os valores prontos: `lw t0, 132+4*n(a0); csrw pmpaddrN, t0`
e `pmpcfg0/1`. As 8 entradas por tarefa: `0` texto RX · `1` dados RW · `2` pilha RW ·
`3` MMIO RW do driver · `4..7` blocos IPC de posse móvel.

### 2.10 Single-ELF partitioning + MMIO direto em U-mode

Sem ELF loader. O `memory.x` separa kernel e tarefas no mesmo binário, em partições alinhadas:

```
0x80000000  kernel (M-mode) + rodata/data/bss           ~4 KiB usados
0x8000F000  .kernel_stack 4 KiB (pilha global única)
0x80010000  .task_timer  text 4K · data 4K · stack 4K
0x80013000  .task_uart   text 4K · data 4K · stack 4K
0x80016000  .task_app    text 4K · data 4K · stack 4K
0x80019000  .task_test   text 4K · data 4K · stack 4K
0x8001C000  .task_sup    text 4K · data 4K · stack 4K
0x8001F000  .task_worker text 4K
0x80020000  .task_stacks 16 pilhas de 4 KiB por ID
0x80030000  .ipc_pool    16 blocos NAPOT de 256 B
```

Cada driver recebe o MMIO físico do seu periférico direto na região PMP estática: task 1 →
UART0 `0x10000000` (4 KiB). O CLINT é acessado apenas pelo kernel em M-mode (timer via `SLEEP`).
A task 2 (app) não tem MMIO nenhum — não teria como tocar hardware mesmo que quisesse.

---

## 3. Fronteiras rígidas de separação

1. **Arquitetura (`crates/arch/src/lib.rs`)** — `trait Architecture`: `init_cpu`,
   `context_switch_to`, `set_ipc_block_owner(tcbs, id, owner)`, `wait_for_interrupt`
   e `pending_irq`. A `trait Platform` em `crates/platform` fornece relógio,
   reconhecimento de IRQ e `shutdown`.
2. **Backend RISC-V (`crates/arch-riscv`)** — contém o `asm!` de CPU. O kernel
   não contém `asm!`, mas seleciona concretamente `Riscv32` e `QemuVirt`; um port
   para outra arquitetura exige adaptar essa seleção.
3. **Fault handler separado** — `handle_task_fault(task_id, cause, tval)` limpa o bit da tarefa
   no `ready_bitmap`, marca `TaskState::Faulted`, libera os blocos zero-copy dela, acorda quem
   esperava reply dela com `ST_DEAD` e volta ao escalonador. O dump (`mcause`, `mtval`) vai
   pela console do kernel.

---

## 4. Estrutura de arquivos

```
coxinhaos/
├── Cargo.toml            # no_std, zero deps; release: opt-level=z, lto, codegen-units=1, panic=abort
├── .cargo/config.toml    # target riscv32imac-unknown-none-elf, -Tmemory.x, runner qemu
├── memory.x              # mapa QEMU virt @0x80000000: kernel, .task_timer, .task_uart,
│                         # .task_app, .ipc_pool (ASSERTs de link-time contra drift)
├── rust-toolchain.toml   # channel stable + target + llvm-tools
├── crates/
│   ├── arch/             # TrapFrame, ArchPmpConfig (const fn NAPOT), trait Architecture, constantes ABI
│   ├── arch-riscv/       # _trap_vector, _arch_switch_to, PMP/mret/wfi (todo o asm + CSRs)
│   ├── kernel/           # TCB_TABLE[16], PRIO/READY[16]/LEVELS/CURSOR, sys_ipc, fault handler
│   ├── platform/         # trait Platform (relógio, timer, ack de IRQ, shutdown)
│   ├── platform-qemu/    # backend QEMU virt (CLINT, sifive_test)
│   └── console/          # console do kernel (UART0 polled, fault, preempção)
├── src/main.rs           # boot estático + 5 tarefas U-mode de boot + shell em runtime + `panic_handler`
└── docs/
    ├── ARQUITETURA.md    # diagramas de tempo, mapa de memória e decisões de projeto
    └── saida_esperada.txt # saída de referência do QEMU (verificada no CI manual)
```

---

## 5. Como compilar e rodar

### Pré-requisitos

```bash
rustup target add riscv32imac-unknown-none-elf
# QEMU: pacote qemu-system-misc (Debian/Ubuntu) ou qemu-system-riscv (Fedora/Arch)
#   Debian/Ubuntu:  sudo apt install qemu-system-misc
```

### Build + execução

```bash
cargo build --release
cargo run --release        # usa o runner do .cargo/config.toml:
                           # qemu-system-riscv32 -machine virt -nographic -bios none -kernel <bin>
```

Ou direto no QEMU:

```bash
qemu-system-riscv32 -machine virt -nographic -bios none \
    -kernel target/riscv32imac-unknown-none-elf/release/coxinhaos
```

A demo termina sozinha em ~1,2 s (400 ms do delay + 800 ms do watchdog) e sai pelo
`sifive_test` (`FINISHER_PASS`, código 0). Saída esperada em `docs/saida_esperada.txt`.

Build de produção sem o trace de UART em M-mode (feature `trace`, ver N2 em §6.10):

```bash
cargo build --release --no-default-features   # sem a linha PREEMPT; resto idêntico
```

### O que observar na saída (a ordem dos eventos é o teste)

| Evento | O que prova |
|---|---|
| `boot ok` | kernel inicializou `mtvec`/`mie`/`mcounteren`, desarmou o `mtimecmp` (reset = 0 dispararia MTIP eterno) e `mhartid != 0` fica parqueado em `wfi` |
| `PREEMPT task 3 ... IRQ 7 (MPP=U)` | o MTIP do CLINT **preemptou o U-mode** pelo vetor de trap (trap assíncrono de hardware, não poll; o timer existe como tarefa 0 em U-mode, mas acessa o CLINT apenas via syscall `SLEEP` do kernel, sem acesso direto) |
| `[app] Ola do U-mode!...` | a mensagem atravessou **bloco zero-copy 0** (256 B) e foi impressa pela task 1 em U-mode via MMIO direto na UART0 |
| `FAULT task 2 mcause=5 (load access...) mtval=0x80000000` | a leitura de `0x80000000` casou load access fault **por PMP** (fault handler separado) |
| `task marcada Faulted e fora do ready_bitmap` | escalonador seguiu com `ready_bitmap` sem a task 2 |
| `[test] ... t0 preservado (ok)` | o padrão preso em `t0` sobreviveu à preempção (regressão do bug A1) |
| `[timer->uart] watchdog...` | a IRQ do timer disparou depois do fault, o kernel desarmou o CLINT, acordou a tarefa 0, que viu `ST_DEAD` na task morta e mandou o watchdog pela UART — **sistema vivo** |
| `ready_bitmap=0 ... nenhuma task esperando reply ... shutdown limpo` | o kernel detectou **repouso** (todos em `RecvReply(ANY)` ou mortos) e desligou com `FINISHER_PASS`. Se houvesse task bloqueada esperando reply concreto (deadlock), imprimiria `DEADLOCK` e sairia com **exit 1** (M7) |

Verificação de ausência de loops (opcional):

```bash
qemu-system-riscv32 -machine virt -nographic -bios none -d int -D /tmp/int.log \
    -kernel target/riscv32imac-unknown-none-elf/release/coxinhaos
grep 'desc=' /tmp/int.log | sed 's/.*desc=//' | sort | uniq -c
# 1 fault_load   (o fault intencional da task 2)
# 1 m_timer      (async:1 — a preempção de hardware da task 3, MPP=U)
# 213 user_ecall  (as chamadas IPC; ZERO interrupções em loop, ZERO illegal_instruction)
```

---

## 6. Decisões de projeto e pegadinhas de hardware documentadas

### 6.1 `wfi` em U-mode é instrução ilegal quando S-mode existe

Primeira iteração do design estacionava o driver no `wfi` dele (U-mode). **QEMU (e a spec)
levantam illegal instruction** (`mcause=2`, `tval=0x10500073`) porque, num hart com S-mode, o
`wfi` em U-mode é ilegal independente do bit `mstatus.TW`
(`helper_wfi` do QEMU: `(prv_s || (!rvs && prv_u)) && TW` **ou** `rvs && prv_u`). Correção: o
`wfi` é executado pelo **kernel em M-mode** com `MIE=0`; o QEMU acorda o `wfi` respeitando
apenas os enables individuais de `mie` (`riscv_cpu_has_work` → `riscv_cpu_all_pending`), e a IRQ
é consumida pelo poll `mip & mie` — o kernel Rust nunca é preemptido.

### 6.2 `mtime` "estável" não existe em QEMU

A leitura canônica hi-lo-hi do `mtime` em RV32 com retry até `lo` repetir gira para sempre em
QEMU, que avança `mtime` a cada 100 ns. O driver relê o `hi` uma vez e só refaz o `lo` se o
`hi` tiver virado (janela de 2^32 ticks = ~7 min, segura para delays de ms).

### 6.3 `mtimecmp` no reset: desarme antes de qualquer coisa

`mtimecmp` reseta em 0 e `mtime >= 0` — o `mip.MTIP` nasceria grudado. `init_cpu()` grava
`u64::MAX` em `mtimecmp` **antes** de habilitar `mie.MTIE`.

### 6.4 Ordem segura de escrita do `mtimecmp` (RV32)

`hi = 0xFFFF_FFFF`, depois `lo`, depois `hi = valor`. Sem isso um match espúrio pode disparar
no meio da escrita de 64 bits.

### 6.5 `t0` É restaurado no switch — e é isso que a task 3 testa

Na v0.1 o `_arch_switch_to` deixava `t0` de fora (era o ponteiro-base da restauração) e
dependia do wrapper de syscall declarar `out("t0")`. Isso não protegia as tarefas: uma
preempção por IRQ cai no vetor de trap sem passar pelo wrapper. Desde a v0.2 TODOS os GPRs são
restaurados do `TrapFrame` e o `a0` (args do switch) é carregado por último (`lw a0, 40(a0)`,
base == destino, válido). A task 3 segura um padrão em `t0` durante ~700 ms de loop quente,
é preemptada pelo MTIP no meio e só reporta `(ok)` se o `t0` voltou intacto — com o bug
reintroduzido o relatório vira `FALHA` (verificado).

### 6.6 IRQ nunca preempte o kernel

O kernel roda com `mstatus.MIE=0` o tempo todo (o `mret` devolve `MPIE=1` para o U-mode, mas
trap em M-mode com `MIE=0` não acontece). Assim não existe reentrância de kernel: um trap em
M-mode (bug) cai em `console::fatal` e desliga. A IRQ de M-mode para U-mode é sempre habilitada
pela spec, mas como nada roda em U-mode durante um trap, o poll captura tudo no laço de
despacho.

### 6.7 O que é de propósito *não* feito (minimalismo)

* Sem quantum: rotação (round-robin) só entre tarefas de mesma prioridade, com o cursor avançando a cada decisão do escalonador; o nível mais alto (menor número) vence sempre.
* Caixa de entrada de **1 slot** por tarefa (caixa cheia → `ST_BUSY` e nada é transferido).
* Sem SMP: `TCB_TABLE` e `READY` são globais; o desenho do `_trap_vector` já isola a pilha por
  core via `_kernel_stack_top` (trocável por um array indexado por `mhartid`).
* Preempção só por IRQ de hardware (temporizador/PLIC), gerenciada pelo kernel em M-mode via
  `SLEEP`; não há tick nem quantum. Tarefas cooperam via `sys_ipc`.
* Sem reply-cap implícito (N5): as capacidades `SEND_MASK` são estáticas e simétricas por par;
  um servidor pode enviar mensagem não solicitada a quem tem grant. Modelo mais estrito (só
  responder a quem está em `RecvReply`) fica como trabalho futuro.
* A linha `PREEMPT` de trace é UART polled em M-mode (feature `trace`, default para a demo);
  em produção use `--no-default-features` (N2).

### 6.8 Port para ARM Cortex-M / ESP32 / RP2350

Um port Cortex-M precisaria adaptar o backend e a seleção concreta no kernel. Por exemplo:

* `init_cpu`: `VTOR`, `PendSV`, `SysTick` desligado, `MPU_CTRL/MPU_RNR/MPU_RBAR/MPU_RASR`;
* `context_switch_to`: restaura `r0-r12, lr, pc, xpsr` do `TrapFrame` e faz `bx lr` com
  `EXC_RETURN` para Thread mode;
* `set_ipc_block_owner`: reescreve o RASR com `SRD`/região de 256 B (const-baked igual ao NAPOT);
* `ack_and_mask_irq`: `NVIC_ICER`/`ICPR`; `wait_for_interrupt`: `wfi`/`wfe`.

A interface e as estruturas de proteção precisariam ser adaptadas ao novo alvo.

---

## 6.9 Errata da 1ª revisão (v0.2) — os 17 achados A1–B6, todos tratados

> **Medições históricas.** Números desta seção (ex.: `20 user_ecall` no N1, 22 traps) foram medidos na v0.3 e **não** valem hoje; `WAIT_IRQ`, `grant_irq` e `IRQ_MASK` citados aqui saíram na fatia 5. Valores atuais e comparação v0.3 × atual: `docs/STATUS.md`, seção *Medições: v0.3 × atual*.
Uma revisão estática apontou 17 defeitos (4 altos, 7 médios, 6 baixos) e 7 lacunas arquiteturais.
Todos os **defeitos** foram corrigidos na v0.2 (a 2ª rodada, N1–N7, está em §6.10); as lacunas de escopo (modelo de IPC híbrido,
escalonador sem quantum, ausência de supervisor de reinício, portabilidade só no papel) seguem
documentadas como limitação conhecida. O que mudou, achado por achado:

| # | Sev | Correção aplicada |
|---|---|---|
| A1 | Alta | `_arch_switch_to` restaura `t0` como qualquer outro GPR e carrega `a0` por último (`lw a0, 40(a0)`, base==destino válido). **Teste de regressão vivo**: a task 3 mantém um padrão em `t0` durante 700 ms de loop quente, é preemptada pelo MTIP no meio (trap `async:1`, `m_timer`) e só reporta `(ok)` se `t0` voltou intacto. Verificado nos dois sentidos: com o bug reintroduzido, o relatório vira `FALHA` |
| A2 | Alta | Direct Process Switch só quando `READY & ((1<<dst)-1) == 0` — sem inversão de prioridade sobre tarefa mais prioritária pronta |
| A3 | Alta | `shutdown(ok: bool)`: `ok=false` escreve `FINISHER_FAIL` (`(1<<16)|0x3333`) → **exit code 1**. `panic_handler`, `fatal` e boot abortado usam `false`. Verificado: exit 1 |
| A4 | Alta | Capacidades estáticas const-assadas: `SEND_MASK[t]` (quem `t` pode endereçar). Sem máscara → `ST_DENIED`. Verificado: revogar `APP→TIMER` faz a app receber `ST_DENIED` e não bloquear |
| M1 | Média | Caixa de 1 slot cheia → `ST_BUSY` (com `a3=MBOX_TAG`); a posse do bloco é checada **antes** de qualquer mutação, então nada se perde nem fica órfão |
| M2 | Média | `set_ipc_block_owner` devolve `bool`: valida slot livre (4..7) antes de tocar em `BLOCK_OWNER`; sem slot → `ST_BAD` e posse intacta |
| M3 | Média | `spawn` começa com `*t = TaskControlBlock::new()` — o slot é zerado; nada de `Faulted`/`regs`/`mbox` velhos |
| M4 | Média | Eliminado o aliasing: `tcb()` é privado e devolve `*mut`; todo acesso passa por `with_tcb(i, |t| ...)`, closures que nascem e morrem em um única expressão — nunca há dois `&mut` vivos para o mesmo TCB |
| M5 | Média | `_start` para `mhartid != 0` em `wfi`. Disciplina de `mscratch`: **0 no kernel**, `&TCB` em U-mode; o vetor testa `sp==0` (trap de M-mode não toca TCB algum e vai ao caminho fatal). `mscratch=0` também no `init_cpu` |
| M6 | Média | Após `mtimecmp=MAX`, read-back até o registrador refletir o disarm (sem latch espúrio em HW real). |
| M7 | Média | **v0.2 era só documentação**; v0.3 separa de verdade: `is_deadlocked()` (task viva em `RecvReply(x≠ANY)`) → `quiesce(true)` + `shutdown(false)` → **exit 1**; repouso → exit 0. Testado: app bloqueado esperando reply da task 3 → "DEADLOCK ... exit != 0", QEMU exit 1 |
| B1 | Baixa | A UART imprime até NUL com `while n < IPC_BLOCK_SIZE`: nunca lê fora dos 256 B do bloco |
| B2 | Baixa | `arm_timer` não dá volta por overflow. v0.2 saturava em ~429 s; **v0.3 (N3)** passou a somar em 64 bits: `ms: u64`, `ticks = ms*10_000` em 64 bits, carry somado ao `hi` — 1 h dorme 1 h |
| B3 | Baixa | Protocolo de watchdog repetível: a UART devolve o bloco no ack (`a2=ACK_TAG`) e o timer mantém a posse do bloco 1 (`a5=NO_BLOCK` no SEND) — pode disparar o watchdog quantas vezes quiser, não uma só |
| B4 | Baixa | PLIC corrigido e separado do `mcause`: `IRQ_MEI` (causa 11) faz claim id → mascara enable → complete. (Caminho não exercitado na demo; só MTI dispara) |
| B5 | Baixa | Fonte única: `UART0/MTIMECMP/MTIME/IRQ_MTI` vêm de `arch::riscv32`; `main.rs` importa. Nenhum endereço duplicado |
| B6 | Baixa | `memory.x` ganhou `.task_test.{text,data,stack}` com endereços explícitos + `ASSERT(ADDR(.task_*.text) == ...)` para cada partição. (A falta disso foi pega na prática: o linker tinha colocado `.task_test.text` dentro da página da app → fetch fault.) `build.rs` re-linka quando `memory.x` muda |
| — | Doc | Offset do `arch` corrigido na doc (132..164, `pmpcfg` em 164/168). `report_fault` agora imprime o **tipo** do fault (`load access`, `store access`, `illegal instruction`, `fetch access`...) em vez de "leitura" sempre |

**Lacunas arquiteturais mantidas em aberto** (escopo consciente de protótipo didático):
IPC híbrido (rendezvous + mbox de 1 slot) sem timeout/cancelamento/RECV seletivo;
escalonador estático sem quantum (o isolamento é espacial, não temporal — um loop de prioridade
máxima trava o sistema); sem tarefa supervisora de reinício; portabilidade exercitada só em RV32
(`kernel/mod.rs` ainda importa `Riscv32` concreto; um port Cortex-M precisa extrair o tipo de
arquitetura via parâmetro); plataforma exige ≥8 entradas PMP, U-mode, timebase 10 MHz e
`sifive_test` (QEMU); o driver de timer recebe o CLINT inteiro (64 KiB, inclui `msip`/`mtime`).

---

## 6.10 Segunda rodada de revisão (v0.3) — achados N1–N7

> **Medições históricas.** Números desta seção (ex.: `20 user_ecall` no N1, 22 traps) foram medidos na v0.3 e **não** valem hoje; `WAIT_IRQ`, `grant_irq` e `IRQ_MASK` citados aqui saíram na fatia 5. Valores atuais e comparação v0.3 × atual: `docs/STATUS.md`, seção *Medições: v0.3 × atual*.
A revisão do código v0.2 apontou 17 achados da primeira rodada como corretos e trouxe
**7 novos** (N1–N7). O que foi feito em cada um:

| # | Sev | Estado | Correção aplicada |
|---|---|---|---|
| N1 | Média | ✅ corrigido | **Regressão desfeita**: o watchdog voltou a ser decidido por sonda real — `task_timer` depois do `WAIT_IRQ` sempre faz `SEND` ao remetente e só imprime se `st & 0xFF == ST_DEAD`. `kind == REQ_WATCHDOG` não liga mais o alarme sozinho. (Custo: +1 `ecall` → 20 no total) |
| N2 | Média | ✅ corrigido | `report_preempt` (UART polled em M-mode, ~ms por trap em HW real) agora está atrás da feature `trace` — `default = ["trace"]` para a demo reproduzir `saida_esperada.txt`; produção: `cargo build --release --no-default-features` (verificado: build limpo, exit 0, saída sem a linha PREEMPT) |
| N3 | Baixa | ✅ corrigido | `arm_timer(ms: u64)`: ticks em 64 bits (`ms * TICKS_PER_MS` cabe ~58 mil anos), carry somado ao `hi` com `wrapping_add`. Nada trunca, nada satura em 429 s; comentário atualizado. (B2 superseded) |
| N4 | Baixa | ✅ corrigido | `WAIT_IRQ` com `target >= 32` → `ST_BAD` antes de qualquer shift; `grant_irq` mascara `irq & 31` na origem. Testado: `wait_irq(39)` → `ST_BAD` |
| N5 | Baixa | 📄 documentado | Reply-cap implícito (só enviar a quem está em `RecvReply(cur)`) é mudança do modelo de capability — fica como limitação consciente de escopo (ver abaixo) |
| N6 | Baixa | ✅ corrigido | `scounteren` só é escrito se `misa.S` (bit 18) estiver setado — em núcleo M/U puro o `csrw` não trapava mais para `fatal` |
| N7 | Baixa | ✅ corrigido | `sys_ipc` com `flags == 0` ou bits desconhecidos → `ST_BAD` (antes a0 voltava inalterado e o chamador lia "status" = destino). Testado: `sys_call(0,...)` → `ST_BAD` |

**M7 de verdade** (era só doc na v0.2): `is_deadlocked()` = alguma task viva em
`State::Blocked` com `Op::RecvReply(x)` onde `x != ANY`. Se sim → console imprime
`DEADLOCK ...` e `shutdown(false)` → **exit 1**; se não (repouso: todos em `RecvReply(ANY)`
ou mortos) → `shutdown(true)` → exit 0. Verificado: cenário de app bloqueado esperando
reply da task 3 → mensagem DEADLOCK e QEMU exit 1; demo normal continua exit 0.

**Ainda em aberto, consciente**: N5 (reply-cap implícito); B6 continua sem checagem de
`objdump` no CI garantindo que as tasks não chamam `.text` do kernel (os ASSERTs de
posição já fecham o incidente real); modelo híbrido sem timeout; sem quantum; sem
supervisor de reinício; portabilidade só exercitada em RV32; a `task_test` depende de
tempo de parede (~700 ms de loop contra MTIP de 400 ms) e uma falha só aparece como
texto `FALHA` no stdout (quem decide é o diff contra `saida_esperada.txt`).

---

## 7. Roteiro de teste manual

Os itens abaixo reúnem verificações de versões anteriores e da demo atual; os
marcados como v0.3 são históricos. O CI do commit testado é a fonte para os
resultados atuais. O teste `wait_irq(39)` deixou de se aplicar após a remoção
da syscall.

| # | Verificação | Resultado |
|---|---|---|
| 1 | `cargo build --release` limpo, sem warnings | ✅ |
| 2 | `qemu-system-riscv32 ... -kernel ...` sai com código 0 (~1,2 s) | ✅ |
| 3 | Saída idêntica a `docs/saida_esperada.txt` (2 execuções, determinístico) | ✅ |
| 4 | `-d int`: 213 `user_ecall` + 1 `fault_load` + **1 `m_timer` async (a preempção)**; zero `illegal_instruction`, zero IRQ em loop | ✅ |
| 5 | Blocos `.task_*` nos endereços exatos (ELF: `.task_timer.text@0x80010000`, `.task_uart.text@0x80013000`, `.task_app.text@0x80016000`, `.task_test.text@0x80019000`) | ✅ |
| 6 | `ASSERT`s do linker: partições ≤ 4 KiB, `ipc_pool` = 4 KiB em `0x80030000`, `ADDR(.task_*.text)` fixo | ✅ |
| 7 | `const fn napot` quebra o build para região torta (validado com região de 3000 B) | ✅ |
| 8 | **Regressão A1**: com `t0` fora do `.irp` de restauração, a task 3 reporta `FALHA`; restaurado, `(ok)` | ✅ |
| 9 | **A3**: `shutdown(false)` → QEMU sai com código 1 (CI detecta pânico) | ✅ |
| 10 | **A4**: revogar `APP→TIMER` → app recebe `ST_DENIED` (não bloqueia, não há fallback) | ✅ |
| 11 | **M7 (v0.3)**: cenário de deadlock → linha `DEADLOCK ...` + QEMU exit 1; demo normal exit 0 | ✅ |
| 12 | **N7 (v0.3)**: `flags==0` → `ST_BAD` (a N4, `wait_irq(39)`, saiu com a `WAIT_IRQ` na fatia 5) | ✅ |
| 13 | **N2 (v0.3)**: `--no-default-features` sem `trace` → build limpo, exit 0, saída sem `PREEMPT` | ✅ |
| 14 | **N1 (v0.3)**: watchdog só imprime quando a sonda devolve `ST_DEAD` (task 2 faulted), não por `kind` | ✅ |

---

## 8. Licença

MIT.
