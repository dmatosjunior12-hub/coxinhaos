# CoxinhaOS — STATUS (baseline v0.3)

Estado atual do núcleo, fato de referência para o roteiro (docs/ROADMAP.md).

## Baseline v0.3 (Estágio 0 — concluído)

| Item | Valor |
|---|---|
| Versão | 0.3.0 (Cargo.toml) |
| Núcleo efetivo | **629 SLOC** (`cloc`, kernel+arch+platform). Os 503 do v0.3 eram kernel+arch, antes da separação de plataforma |
| `src/arch/mod.rs` | 63 efetivas |
| `src/arch/riscv32.rs` | 139 efetivas |
| `src/kernel/mod.rs` | 379 efetivas |
| `src/main.rs` | BSP + demo (5 tarefas de boot + 11 criadas em runtime), fora da contagem do núcleo |
| Syscalls | 1 (`sys_ipc`: SEND / RECV / WAIT_IRQ) |
| Tarefas U-mode | 5 de boot (timer, uart, app, test, supervisor) + 11 em runtime = 16 TCBs — mesmo ELF, partições separadas |
| Isolamento | PMP NAPOT, 8 entradas/tarefa, assado em `const fn` |
| Escalonador | `PRIO[16]` + `READY[16]`/`LEVELS` + cursor round-robin entre iguais, O(1) |
| Clock | tickless, sem contador de ticks; `wfi` em M-mode até `mip & mie != 0` |
| IPC | zero-copy, `.ipc_pool` = 16 blocos NAPOT de 256 B, posse PMP móvel |
| Empacotamento | single-ELF particionado via `memory.x` (kernel + `.task_*` + `.ipc_pool`) |
| Arquitetura alvo | QEMU `virt` RV32 (`riscv32imac-unknown-none-elf`) |
| Licença | MIT |

## Medições: v0.3 × atual

A tabela "Baseline v0.3" acima é histórica e foi preservada como registrada (inclui os 629 SLOC). Esta seção só acrescenta uma comparação com origem e método explícitos.

| Medida | v0.3 (zip v1.3) | Atual | Origem e método |
|---|---|---|---|
| Núcleo (SLOC efetivas) | 503 (kernel+arch) | 673 (5 crates do gate) | 503 histórico pelo método registrado (zip v1.3); 673 medido com `cloc`, conforme resultado relatado |
| Tarefas de boot / `MAX_TASKS` | 4 / 8 | 5 / 16 | leitura do código (`crates/kernel`) |
| Flags de `sys_ipc` | SEND, RECV, WAIT_IRQ | SEND, RECV, CREATE, EXIT, KILL, YIELD, CLOCK, SLEEP, STAT | `crates/arch/src/lib.rs` |
| `user_ecall` / traps no `-d int` | 20 / 22 | 213 / 215 | v0.3: docs do zip; atual: STATUS (fatia 5) e ARQUITETURA, não reproduzido aqui |
| `.ipc_pool` | `0x80020000` | `0x80030000` | `memory.x` (zip v1.3 e PR #14) |
| ELF release | ~47 KiB (doc v0.3) | 68.172 B | docs do PR #14; o CI só impõe o teto de 72 KiB |

Os valores da coluna v0.3 vêm do zip v1.3 enviado pelo autor do projeto; não foram revalidados pelo CI.


## Estágio 1 — em andamento (fatia 2: escalonador)

* **Prioridade configurável**: `PRIO[id]` (0 = maior). No boot `prio = id`; `CREATE` lê a
  prioridade do filho em `a2` (clamp 0..15) e ela vale para o filho, sem `SYS_TASK_PRIO`.
* **Round-robin entre iguais, sem quantum**: `READY[p]` é o bitmap de cada nível,
  `LEVELS.trailing_zeros()` dá o nível mais alto e `CURSOR[p]` roda dentro do nível
  (`trailing_zeros` continua O(1)). A rotação acontece no evento de escalonamento
  (bloqueio/wake/exit/yield); quantum exigiria MTIP em M-mode, fora do contrato D1/D3.
* **Aceite**: W6/W7 na mesma prioridade relatam 6,7,6,7; a mutação que volta a escolher
  `READY[p].trailing_zeros()` puro dá 6,6,7,7 → linha `FALHA` no QEMU.

## Estágio 1 — em andamento (fatias 3 e 4)

* **YIELD sem `DEFER`**: ceder a vez é só puxar o cursor para trás (`CURSOR[p] = cur`); a tarefa
  continua pronta e o `pick()` escolhe o próximo id do mesmo nível (roda para o topo no fim).
  Sozinha no nível, ela volta com `ST_OK` na hora. O bitmap `DEFER` e o caso especial dele no
  `schedule()` saíram.
* **Reciclagem de slot**: `CREATE` aceita slot `Dead` (fault continua fora) e o `with_tcb` já zera
  o TCB; as capacidades são por id, então valem para o id reciclado.
* **Regra do código de U-mode**: nada de `memset`, `memcpy`, `fmt` ou caminho de pânico. Com
  `opt-level="z"` + `lto`, qualquer array zerado vira `call memset`, que mora no texto do kernel;
  o PMP só libera a página da própria tarefa, então a chamada vira *instruction access fault* e o
  sintoma parece "pc salvo corrompido". Estado em U-mode é escalar; array só no `main` de M-mode.
* **Aceite**: a tarefa criada com `JOB_YIELD` cede na entrada e a seguinte, que não cede, relata
  primeiro; depois da morte do 5, a criação seguinte devolve o id 5 (reciclagem); com os 16 TCBs
  ocupados, a criação seguinte → `ST_BUSY`.

### Fatia 4 — `SYS_CLOCK` / `SYS_SLEEP` (tickless)

* **O relógio é do kernel**: `CLOCK` lê `mtime` (64 bits em `hi`/`lo`, sem rasgo de leitura) e
  devolve `OK` com o valor em `a1`/`a2`. `SLEEP(ms)` calcula `mtime + ms × TICKS_PER_MS`, grava o
  prazo na fila estática de 8 slots, bloqueia a tarefa e **arma o comparador só no menor prazo**.
* **Quem acorda**: o handler da IRQ do timer desperta todos com `deadline <= mtime` e rearma no
  próximo prazo. `kill`/fault de quem dorme devolve o slot. Sem tick periódico: se a única tarefa
  pronta é quem dorme, o kernel faz `wfi` — `has_waiter()` passou a contar `Op::Sleep`.
* **A IRQ do timer saiu do U-mode**: a task TIMER não tem MMIO do CLINT no PMP nem `IRQ_MASK` para
  MTI; ela dorme por `SYS_SLEEP` e responde no prazo. `wait_irq` saiu do demo (a syscall `WAIT_IRQ`
  foi removida do kernel na fatia 5; `STAT` entra para snapshot de TCBs).
* **`m_timer` no `-d int` mede trap entregue, não prazo vencido**: `mstatus.MIE` só mascara
  interrupção em M-mode, então todo prazo que vence com a CPU no `schedule()`/`wfi` é resolvido por
  poll de `mip & mie` e não aparece no log do QEMU. Só o prazo que vence com U-mode rodando (400 ms,
  preemptando a task 3) vira trap — por isso `m_timer=1` é o valor correto nesta demo.
* **Aceite**: três sleeps criados **fora de ordem** (30, 10, 20 ms) acordam na ordem 10, 20, 30 e
  relatam o relógio lido no wake (`[stage4] clock ok; sono 30/10/20 acordou 10/20/30 ok`); duas
  execuções idênticas; `user_ecall=213`, `fault_load=1`, `illegal_instruction=0`, exit 0.

### Fatia 5 — `WAIT_IRQ` fora do kernel + shell `ps`/`free` em U-mode

* **`WAIT_IRQ` removida do kernel**: `FLAG_WAIT_IRQ`, `IRQ_LATCH`, `IRQ_MASK` e `wake()` saíram.
  `Op` encolheu para `{None, RecvReply, Sleep}`; `handle_irq()` trata só o timer.
* **`STAT` entra no lugar**: novo `FLAG_STAT` (512) em `sys_ipc` expõe estado+prioridade de cada slot
  em `a1` e, no slot `0xFF`, totais `live`/`blocks`/`free` em `a1`/`a2`/`a3`. Helpers `live_tasks()`,
  `free_slots()` e `blocks_used()` adicionados ao kernel.
* **Shell em U-mode**: `task_worker` com `JOB_SHELL` renderiza `ps` (estado+prioridade de cada tarefa)
  e `free` (blocos/slots/livre) no bloco 3 emprestado, via `STAT`. `task_sup` faz dreno `SLEEP` 1 ms
  antes de criar o shell.
* **Zero arrays zerados em U-mode**: nada de `memset`/`memcpy`/`fmt`/`panic`; estado em U-mode é
  escalar; o PMP nega acesso ao `.rodata` do kernel, então strings vivem em `#[link_section]`.
* **Aceite**: `[shell] ps: 0BL/0 ... 5RD/8` lista cada tarefa via `STAT`; `[shell] free: 3/16 blocos...`
  mostra totais; `[stage5] ps/free ok` confirma o shell rodou em U-mode e totais bateram com a
  varredura slot a slot; `user_ecall=213`, `fault_load=1`, `m_timer=1`, `illegal=0`, exit 0.
  SLOC 671 / 700; ELF 68.136 B / 72 KiB; saída idêntica em duas execuções.
* **Limitações conhecidas**: sem entrega de IRQ de dispositivo a drivers U-mode (mecanismo ainda não decidido; não consta no ROADMAP); `STAT` sem máscara de capacidade (qualquer tarefa lê todos os slots).

## Como rodar

```bash
# 1. Alvo (uma única vez)
rustup target add riscv32imac-unknown-none-elf

# 2. Build (demo, com feature trace ligada por padrao)
cargo build --release

# 3. Execucao via runner do .cargo/config.toml (QEMU)
cargo run --release
```

O `cargo run --release` invoca `qemu-system-riscv32 -machine virt -nographic -bios none -kernel <bin>`. A demo termina sozinha em ~1,2 s com `FINISHER_PASS` (exit 0). Saída de referência em `docs/saida_esperada.txt`.

Ou direto no QEMU:

```bash
qemu-system-riscv32 -machine virt -nographic -bios none \
    -kernel target/riscv32imac-unknown-none-elf/release/coxinhaos
```

Build de producao sem o trace de UART em M-mode (feature `trace`, default para a demo):

```bash
cargo build --release --no-default-features
```

## Saida de referencia

`docs/saida_esperada.txt` e a saida esperada do QEMU (verificada no CI). Evento -> o que prova:

| Linha de referencia | O que prova |
|---|---|
| `boot ok` | `mtvec`/`mie`/`mcounteren` inic., `mtimecmp` desarmado, `mhartid != 0` parqueado |
| `PREEMPT task 3 ... IRQ 7 (MPP=U)` | preempcao de hardware real do U-mode pelo vetor de trap |
| `[app] Ola do U-mode! ... bloco zero-copy 0` | mensagem atravessou o `.ipc_pool` sem copia, impressa pela UART em U-mode |
| `FAULT task 2 mcause=5 ... mtval=0x80000000` | load access por PMP no kernel; fault handler mata so a task 2 |
| `[test] ... t0 preservado (ok)` | contexto restaurado integralmente apos preempcao |
| `[stage1] RR 6,7,6,7 ok; ... 16 TCBs -> ST_BUSY` | round-robin por cursor, YIELD sem `DEFER`, reciclagem de slot `Dead` e tabela cheia |
| `[stage4] clock ok; sono 30/10/20 acordou 10/20/30 ok` | `SYS_CLOCK` monotônico e `SYS_SLEEP` acordando por prazo, não por ordem de criação |
| `[shell] ps: 0BL/0 ... 5RD/8` | shell lista estado+prioridade de cada tarefa via `STAT` |
| `[shell] free: 3/16 blocos...` | contagem de blocos/slots/livre via `STAT` slot 0xFF |
| `[stage5] ps/free ok` | shell rodou em U-mode e totais bateram com varredura slot a slot |
| `[timer->uart] watchdog: ... SEGUE VIVO` | isolamento: kernel/timer/uart sobrevivem à falha da task 2 |
| `ready_bitmap=0 ... shutdown limpo` | repouso detectado, desligamento com `FINISHER_PASS` (exit 0) |

## Gates de verificacao (deve passar antes de avancar de estagio)

1. **Build sem warnings**: `cargo build --release` e `cargo build --release --no-default-features` limpos (zero warnings).
2. **QEMU determinístico vs referência**: saida idêntica a `docs/saida_esperada.txt` em duas execucoes consecutivas.
3. **`-d int` estavel**: `qemu-system-riscv32 ... -d int` produz 213 `user_ecall` (o CI aceita a faixa 60..250, porque o numero muda a cada fatia da demo) + exatamente 1 `fault_load` + 1 `m_timer` async — o unico prazo que vence com U-mode rodando, o de 400 ms; os demais sao poll de `mip & mie` com `MIE=0` no M-mode e nao geram trap; zero `illegal_instruction`; zero IRQ em loop.
4. **Teste de mutacao**: reintroduzir o bug `t0` fora da restauração (`crates/arch-riscv/src/lib.rs`) deve fazer a task 3 reportar `FALHA`; restaurado, `(ok)`. Também: `flags == 0` → `ST_BAD`; revogar `APP→TIMER` → `ST_DENIED`; e, agora sem `WAIT_IRQ` no kernel, a mutação opcional é no `STAT`: trocar `live_tasks()` por `MAX_TASKS - free_slots()` faz a checagem de consistência falhar e imprime `[stage5] FALHA`.

## Métricas e limites (não misturar)

- **SLOC Rust:** medido por `cloc` nas crates `kernel`, `arch`, `arch-riscv`, `platform` e `platform-qemu` (lista em `scripts/check-kernel-budget.sh`); comentários e linhas em branco não contam. O BSP/demo em `src/main.rs` fica fora. Limite atual: **700 SLOC** (Estágio 1; medido 673 após a F2, 671 na fatia 5); o ROADMAP prevê 950 até o Estágio 2 e 1150 no Estágio 3. Os 503 históricos abrangiam kernel+arch; os 673 abrangem cinco crates. Os escopos não são diretamente comparáveis.
- **ELF release:** tamanho do **arquivo ELF** em bytes (não é orçamento de flash), medido com `stat`; limite atual do Estágio 1: **72 KiB**. O teto de 64 KiB era do Estágio 0 (4 tarefas); o Estágio 1 mediu 66.756 bytes no build com `trace` (fatia 2), 67.508 na fatia 3 e 68.136 na fatia 5, então o teto subiu junto com esta justificativa. Os 950 KiB (Est. 2) e 1150 KiB (Est. 3) do parecer são tetos de estágio, ainda não aplicados.
- **RAM/link:** os limites de regiões continuam sendo os `ASSERT`s de `memory.x` (janela M-mode e páginas de tarefa); eles não são substituídos pelos limites de SLOC ou ELF.

O gate de CI em `scripts/check-kernel-budget.sh` mede SLOC e bytes em verificações distintas. Se um orçamento futuro mudar, atualize o script e este documento juntos, explicando a decisão.
