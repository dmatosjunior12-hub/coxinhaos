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

## Estágio 1 — em andamento (fatia 2: escalonador)

* **Prioridade configurável**: `PRIO[id]` (0 = maior). No boot `prio = id`; `CREATE` lê a
  prioridade do filho em `a2` (clamp 0..15) e ela vale para o filho, sem `SYS_TASK_PRIO`.
* **Round-robin entre iguais, sem quantum**: `READY[p]` é o bitmap de cada nível,
  `LEVELS.trailing_zeros()` dá o nível mais alto e `CURSOR[p]` roda dentro do nível
  (`trailing_zeros` continua O(1)). A rotação acontece no evento de escalonamento
  (bloqueio/wake/exit/yield); quantum exigiria MTIP em M-mode, fora do contrato D1/D3.
* **Aceite**: W6/W7 na mesma prioridade relatam 6,7,6,7; a mutação que volta a escolher
  `READY[p].trailing_zeros()` puro dá 6,6,7,7 → linha `FALHA` no QEMU.

## Estágio 1 — em andamento (fatia 3: YIELD e reciclagem)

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
| `[timer->uart] watchdog: ... SEGUE VIVO` | isolamento: kernel/timer/uart sobrevivem à falha da task 2 |
| `ready_bitmap=0 ... shutdown limpo` | repouso detectado, desligamento com `FINISHER_PASS` (exit 0) |

## Gates de verificacao (deve passar antes de avancar de estagio)

1. **Build sem warnings**: `cargo build --release` e `cargo build --release --no-default-features` limpos (zero warnings).
2. **QEMU determinístico vs referência**: saida idêntica a `docs/saida_esperada.txt` em duas execucoes consecutivas.
3. **`-d int` estavel**: `qemu-system-riscv32 ... -d int` produz 159 `user_ecall` (o CI aceita a faixa 60..250, porque o numero muda a cada fatia da demo) + exatamente 1 `fault_load` + 1 `m_timer` async; zero `illegal_instruction`; zero IRQ em loop.
4. **Teste de mutacao**: reintroduzir o bug `t0` fora da restauração (arch/riscv32.rs) deve fazer a task 3 reportar `FALHA`; restaurado, `(ok)`. Também: `wait_irq(39)` → `ST_BAD`; `flags == 0` → `ST_BAD`; revogar `APP→TIMER` → `ST_DENIED`.

## Métricas e limites (não misturar)

- **SLOC Rust:** medido por `cloc` em `src/kernel`, `src/arch` e `src/platform`; comentários e linhas em branco não contam. O BSP/demo em `src/main.rs` fica fora. Limite atual: **700 SLOC** (Estágio 1; medido 629); o ROADMAP prevê 950 até o Estágio 2 e 1150 no Estágio 3. O valor histórico de 503 no baseline v0.3 foi contado antes da separação de plataforma e não foi recalculado com a mesma ferramenta.
- **ELF release:** tamanho do **arquivo ELF** em bytes (não é orçamento de flash), medido com `stat`; limite atual do Estágio 1: **72 KiB**. O teto de 64 KiB era do Estágio 0 (4 tarefas); o Estágio 1 mediu 66.756 bytes no build com `trace` (fatia 2) e 67.508 na fatia 3, então o teto subiu junto com esta justificativa. Os 950 KiB (Est. 2) e 1150 KiB (Est. 3) do parecer são tetos de estágio, ainda não aplicados.
- **RAM/link:** os limites de regiões continuam sendo os `ASSERT`s de `memory.x` (janela M-mode e páginas de tarefa); eles não são substituídos pelos limites de SLOC ou ELF.

O gate de CI em `scripts/check-kernel-budget.sh` mede SLOC e bytes em verificações distintas. Se um orçamento futuro mudar, atualize o script e este documento juntos, explicando a decisão.
