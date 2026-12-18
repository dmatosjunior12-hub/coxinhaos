//! CoxinhaOS — núcleo sem `asm!` nem `alloc`, ligado ao backend selecionado no build.
//!
//! * **Prioridade por nível**: cada tarefa tem prioridade própria (`PRIO`);
//!   `READY[p]` é o bitmap do nível p e `LEVELS.trailing_zeros()` dá o nível
//!   mais alto. Dentro do nível, um cursor roda em round-robin (sem quantum).
//! * **Stackless**: bloquear = gravar um `Op` (1 byte) no TCB e sair; o
//!   kernel nunca suspende função no meio.
//! * **Uma syscall**: `sys_ipc` com `SEND` / `RECV` / `TASK_*` / `CLOCK` /
//!   `SLEEP` / `STAT`.
//! * **Relogio do kernel (tickless)**: `CLOCK` le `mtime`; `SLEEP(ms)` agenda o
//!   prazo numa fila estatica de 8 slots e arma o comparador so no menor prazo;
//!   a IRQ do timer acorda quem venceu e rearma no proximo. Sem tick periodico.
//! * **Direct Process Switch** só quando nenhum nível de prioridade maior tem
//!   tarefa pronta: `LEVELS & ((1 << PRIO[dst]) - 1) == 0`.
//! * **Capacidades estáticas**: `SEND_MASK[t]` (quem `t` pode endereçar),
//!   `CREATE_MASK` e `KILL_MASK[t]`. Sem máscara → `ST_DENIED`.
//! * **Caixa de entrada de 1 slot**: cheia → `ST_BUSY` (nada é transferido).
//! * **`STAT`**: só o kernel vê a tabela de TCBs; `ps`/`free` leem por aqui,
//!   um slot por chamada (`a1 = estado | prio << 8`; slot `0xFF` devolve os
//!   totais em `a1`/`a2`/`a3`). Nada de array em U-mode.

use crate::arch::riscv32::Riscv32;
use crate::arch::{Architecture, ArchPmpConfig, TrapFrame, A0, A1, A2, A3, A4, A5, SP};
use crate::platform::{CurrentPlatform, Platform};

pub const MAX_TASKS: usize = 16;
pub const IPC_BLOCKS: usize = 16;
pub const IPC_BLOCK_SIZE: usize = 256;
pub const NO_BLOCK: u8 = 0xFF;
pub const NO_OWNER: u8 = 0xFF;
pub const ANY: u8 = 0xFF;

pub const FLAG_SEND: usize = 1;
pub const FLAG_RECV: usize = 2;
pub const FLAG_TASK_CREATE: usize = 8;
pub const FLAG_TASK_EXIT: usize = 16;
pub const FLAG_TASK_KILL: usize = 32;
pub const FLAG_TASK_YIELD: usize = 64;
pub const FLAG_CLOCK: usize = 128;
pub const FLAG_SLEEP: usize = 256;
pub const FLAG_STAT: usize = 512;

/// Slots da fila de prazos (tarefas dormindo ao mesmo tempo).
pub const SLEEP_MAX: usize = 8;

/// Imagem de uma tarefa criada em runtime: (pc, sp, PMP). Fornecida pelo BSP
/// em `set_task_image` — o núcleo não conhece endereço de código de tarefa.
pub type TaskImage = fn(usize) -> (usize, usize, ArchPmpConfig);

pub const ST_OK: usize = 0;
pub const ST_DEAD: usize = 1;
pub const ST_BAD: usize = 2;
pub const ST_BUSY: usize = 3;
pub const ST_DENIED: usize = 4;
pub const MBOX_TAG: usize = 0x4D42; // a3 padrao no ack de mailbox cheia

/// Continuação de 1 byte: o que a tarefa está esperando.
#[derive(Clone, Copy, PartialEq)]
pub enum Op { None, RecvReply(u8), Sleep(u8) }

#[derive(Clone, Copy, PartialEq)]
pub enum State { Free, Ready, Blocked, Faulted, Dead }

/// TCB. Layout `#[repr(C)]` casado com o asm: `tf` em 0 (mscratch aponta
/// para cá em U-mode) e `arch` em 132 (`pmpaddr0..7` em 132..164,
/// `pmpcfg0/1` em 164/168).
#[repr(C)]
pub struct TaskControlBlock {
    pub tf: TrapFrame,
    pub arch: ArchPmpConfig,
    pub op: Op,
    pub state: State,
    mbox_valid: bool,
    mbox_from: u8,
    mbox_block: u8,
    mbox: [usize; 4],
}

impl TaskControlBlock {
    pub const fn new() -> Self {
        Self { tf: TrapFrame::NEW, arch: ArchPmpConfig::EMPTY, op: Op::None,
               state: State::Free, mbox_valid: false, mbox_from: 0, mbox_block: 0, mbox: [0; 4] }
    }
}

// Layout do TCB e contrato com o asm: se alguem reordenar campos, o BUILD
// quebra aqui em vez do silicio.
const _: () = {
    assert!(core::mem::offset_of!(TaskControlBlock, tf) == 0);
    assert!(core::mem::offset_of!(TaskControlBlock, arch) == 132);
    assert!(core::mem::offset_of!(TrapFrame, pc) == 128);
    assert!(core::mem::size_of::<ArchPmpConfig>() == 40);
};

static mut TCB_TABLE: [TaskControlBlock; MAX_TASKS] = [const { TaskControlBlock::new() }; MAX_TASKS];
/// Prioridade efetiva por tarefa (0 = maior). No boot, prio = id.
static mut PRIO: [u8; MAX_TASKS] = [0; MAX_TASKS];
/// READY[p] = bitmap das tarefas prontas no nível de prioridade p.
static mut READY: [u16; MAX_TASKS] = [0; MAX_TASKS];
/// Bit p ligado = nível p tem pelo menos uma tarefa pronta.
static mut LEVELS: u32 = 0;
/// Último id despachado em cada nível — é o cursor do round-robin.
static mut CURSOR: [u8; MAX_TASKS] = [0; MAX_TASKS];
static mut CUR: u8 = 0;
static mut BLOCK_OWNER: [u8; IPC_BLOCKS] = [NO_OWNER; IPC_BLOCKS];
static mut SEND_MASK: [u32; MAX_TASKS] = [0; MAX_TASKS];
static mut CREATE_MASK: u32 = 0;
static mut KILL_MASK: [u32; MAX_TASKS] = [0; MAX_TASKS];
static mut TASK_IMAGE: Option<TaskImage> = None;
/// Fila de prazos: `SLEEPERS[s]` = deadline em ticks, `SLEEP_WHO[s]` = id dono.
static mut SLEEPERS: [u64; SLEEP_MAX] = [0; SLEEP_MAX];
static mut SLEEP_WHO: [u8; SLEEP_MAX] = [0; SLEEP_MAX];
/// Bit `s` ligado = slot `s` da fila ocupado.
static mut SLEEPING: u8 = 0;

#[inline(always)]
fn tcb(i: usize) -> *mut TaskControlBlock {
    unsafe { core::ptr::addr_of_mut!(TCB_TABLE).cast::<TaskControlBlock>().add(i) }
}

/// Único acesso aos TCBs. O `&mut` nasce e morre dentro da closure, então
/// nunca existem dois `&mut` vivos para o mesmo TCB (anti-aliasing).
#[inline(always)]
pub fn with_tcb<R>(i: usize, f: impl FnOnce(&mut TaskControlBlock) -> R) -> R {
    unsafe { f(&mut *tcb(i)) }
}

fn ready_on(i: usize) {
    unsafe {
        let p = PRIO[i] as usize;
        READY[p] |= 1 << i;
        LEVELS |= 1 << p;
    }
}
fn ready_off(i: usize) {
    unsafe {
        let p = PRIO[i] as usize;
        READY[p] &= !(1 << i);
        if READY[p] == 0 { LEVELS &= !(1 << p); }
    }
}

/// Próxima tarefa: prioridade mais alta e, dentro dela, rotação pelo cursor
/// (round-robin entre iguais, sem quantum: a rotação acontece no evento de
/// escalonamento). `trailing_zeros` continua sendo O(1).
fn pick() -> Option<usize> {
    let levels = unsafe { LEVELS };
    if levels == 0 { return None; }
    let p = levels.trailing_zeros() as usize;
    let bm = unsafe { READY[p] } as u32;
    let cur = unsafe { CURSOR[p] } as u32;
    let after = bm & !((1u32 << (cur + 1)) - 1); // ids depois do último despachado
    let next = (if after != 0 { after } else { bm }).trailing_zeros() as usize;
    unsafe { CURSOR[p] = next as u8 };
    Some(next)
}
fn set_a0(cur: usize, status: usize) {
    with_tcb(cur, |t| t.tf.regs[A0] = ((NO_OWNER as usize) << 8) | status)
}
fn block(i: usize, op: Op) { with_tcb(i, |t| { t.op = op; t.state = State::Blocked; }); ready_off(i); }
fn wake_task(i: usize, a0: usize) { with_tcb(i, |t| { t.op = Op::None; t.state = State::Ready; t.tf.regs[A0] = a0; }); ready_on(i); }

/// Menor prazo agendado — o que o comparador do timer deve perseguir.
fn next_deadline() -> Option<u64> {
    (0..SLEEP_MAX).filter(|s| unsafe { SLEEPING } & (1u8 << *s) != 0)
        .map(|s| unsafe { SLEEPERS[s] }).min()
}

/// Arma o comparador no menor prazo. Sem prazo, o `ack` da IRQ ja desarmou.
fn arm_next() {
    if let Some(d) = next_deadline() { CurrentPlatform::arm_at(d) }
}

/// Poe `cur` para dormir `ms` e arma o comparador se preciso; `false` = fila cheia.
fn sleep_start(cur: usize, ms: usize) -> bool {
    let Some(slot) = (0..SLEEP_MAX).find(|s| unsafe { SLEEPING } & (1u8 << *s) == 0) else { return false };
    let ticks = (ms as u64).wrapping_mul(CurrentPlatform::TICKS_PER_MS as u64);
    let at = CurrentPlatform::now().wrapping_add(ticks);
    unsafe { SLEEPERS[slot] = at; SLEEP_WHO[slot] = cur as u8; SLEEPING |= 1u8 << slot; }
    block(cur, Op::Sleep(slot as u8));
    arm_next();
    true
}

/// Acorda quem venceu o prazo (varios podem vencer de uma vez) e rearma no proximo.
fn sleep_wake() {
    let now = CurrentPlatform::now();
    for s in 0..SLEEP_MAX {
        if unsafe { SLEEPING } & (1u8 << s) == 0 || unsafe { SLEEPERS[s] } > now { continue }
        unsafe { SLEEPING &= !(1u8 << s) };
        wake_task(unsafe { SLEEP_WHO[s] } as usize, ((NO_OWNER as usize) << 8) | ST_OK);
    }
    arm_next();
}
#[inline(always)]
fn put_payload(d: &mut TaskControlBlock, from: usize, p: [usize; 4], block: u8) {
    d.tf.regs[A0] = (from << 8) | ST_OK;
    d.tf.regs[A1] = p[0];
    d.tf.regs[A2] = p[1];
    d.tf.regs[A3] = p[2];
    d.tf.regs[A4] = p[3];
    d.tf.regs[A5] = block as usize;
}

// ---------------------------------------------------------------------------
// Boot: spawn, capacidades, posse de blocos
// ---------------------------------------------------------------------------

/// Registra a tarefa no slot `id`. O slot é ZERADO antes (`TaskControlBlock::new`):
/// nada de estado velho de um ocupante anterior (regs, mbox, Faulted...).
pub fn spawn(id: usize, pc: usize, sp: usize, arch: ArchPmpConfig) {
    with_tcb(id, |t| {
        *t = TaskControlBlock::new();
        t.tf.regs[SP] = sp;
        t.tf.pc = pc;
        t.arch = arch;
        t.state = State::Ready;
    });
    unsafe { PRIO[id] = id as u8 };
    ready_on(id);
}

/// Dá a posse inicial de um bloco zero-copy a uma tarefa (PMP + tabela).
/// `false` = a tarefa não tem slot de PMP livre (boot deve abortar).
pub fn grant_block(block: usize, owner: usize) -> bool {
    if !Riscv32::set_ipc_block_owner(block, Some(owner)) {
        return false;
    }
    unsafe { BLOCK_OWNER[block] = owner as u8 };
    true
}

/// Capacidade: `from` pode fazer SEND para `to`.
pub fn grant_send(from: usize, to: usize) { unsafe { SEND_MASK[from] |= 1 << to } }
/// Capacidade: `task` pode criar tarefas (FLAG_TASK_CREATE).
pub fn grant_create(task: usize) { unsafe { CREATE_MASK |= 1 << task } }
/// Capacidade: `from` pode matar `to` (FLAG_TASK_KILL).
pub fn grant_kill(from: usize, to: usize) { unsafe { KILL_MASK[from] |= 1 << to } }
/// Imagem única das tarefas criadas em runtime (fornecida pelo BSP).
pub fn set_task_image(f: TaskImage) { unsafe { TASK_IMAGE = Some(f) } }

// ---------------------------------------------------------------------------
// Escalonador: nível mais alto (LEVELS) + cursor round-robin dentro do nível
// ---------------------------------------------------------------------------

/// Dispatch. Com `MIE=0` o kernel nunca e preemptido: IRQ e observada por
/// poll (`mip & mie`). Sem tarefa pronta mas com prazo pendente, a CPU
/// dorme em `wfi` no M-mode (tickless: sem tick, sem contador).
pub fn schedule() -> ! {
    loop {
        if let Some(irq) = Riscv32::pending_irq() {
            handle_irq(irq);
            continue;
        }
        if let Some(next) = pick() {
            unsafe { CUR = next as u8 };
            Riscv32::context_switch_to(unsafe { &*tcb(next) });
        }
        if has_waiter() {
            Riscv32::wait_for_interrupt();
            continue;
        }
        let deadlock = is_deadlocked();
        crate::console::quiesce(deadlock);
        CurrentPlatform::shutdown(!deadlock); // M7: deadlock sai != 0; repouso sai 0
    }
}

/// M7: sem tarefa pronta e sem ninguem em WaitIrq, ainda ha tarefa viva
/// bloqueada esperando reply (RecvReply(x!=ANY)) ou esperando recvs que nao
/// vem -> deadlock. Servidor ocioso (RecvReply(ANY)) ou tarefa sem estado de
/// espera = repouso normal (fim da demo).
fn is_deadlocked() -> bool {
    (0..MAX_TASKS).any(|i| with_tcb(i, |t| {
        t.state == State::Blocked && matches!(t.op, Op::RecvReply(x) if x != ANY)
    }))
}

/// Alguem espera prazo (`Op::Sleep`)? Com alguem assim a CPU dorme em `wfi` no
/// M-mode em vez de considerar o sistema em repouso.
fn has_waiter() -> bool {
    (0..MAX_TASKS).any(|i| with_tcb(i, |t| t.state == State::Blocked && matches!(t.op, Op::Sleep(_))))
}

/// A unica IRQ ligada em `mie` e a do timer. Ela chega por trap (U-mode
/// rodando) ou por poll de `mip & mie` no `schedule`; nos dois casos so ha
/// prazos a acordar — IRQ sem prazo e ack e segue.
fn handle_irq(irq: u8) {
    CurrentPlatform::ack_and_mask_irq(irq); // ANTI-TEMPESTADE: desarma antes de acordar
    if irq == CurrentPlatform::timer_irq() { sleep_wake() }
}

// ---------------------------------------------------------------------------
// Trap router (chamado pelo asm da arquitetura)
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn coxinha_trap(cause: usize, tval: usize, mpp: usize) -> ! {
    if mpp == 3 {
        crate::console::fatal(cause, tval); // trap em M-mode = bug do kernel
        CurrentPlatform::shutdown(false); // exit != 0: CI enxerga o panico
    }
    let cur = unsafe { CUR as usize };
    if cause & (1 << 31) != 0 {
        let irq = (cause & 0x7FFF_FFFF) as u8;
        #[cfg(feature = "trace")]
        crate::console::report_preempt(cur, irq); // N2: UART polled em M-mode custa ~ms; so com "trace"
        handle_irq(irq);
    } else if cause == 8 {
        with_tcb(cur, |t| t.tf.pc += 4); // REGRA CRITICA: mepc += 4 (ecall)
        sys_ipc(cur);
    } else {
        handle_task_fault(cur, cause, tval);
    }
    schedule()
}

/// Fault handler separado: violacao de PMP/MPU ou instrucao ilegal. Tira a
/// tarefa do bitmap, marca `Faulted`, libera os blocos dela, acorda quem
/// esperava reply dela com ST_DEAD e devolve o controle ao escalonador.
pub fn handle_task_fault(id: usize, cause: usize, tval: usize) {
    reap(id, true);
    crate::console::report_fault(id, cause, tval);
}

/// Tira a tarefa de cena (fault, EXIT ou KILL): fora do READY, libera os
/// blocos dela e acorda quem esperava reply com ST_DEAD (M6).
fn reap(id: usize, faulted: bool) {
    let op = with_tcb(id, |t| { let op = t.op; t.state = if faulted { State::Faulted } else { State::Dead }; t.op = Op::None; op });
    if let Op::Sleep(s) = op {
        unsafe { SLEEPING &= !(1u8 << s) };
        arm_next(); // prazo de tarefa morta sai da fila
    }
    ready_off(id);
    for i in 0..MAX_TASKS {
        if i != id && with_tcb(i, |o| o.op == Op::RecvReply(id as u8)) {
            wake_task(i, ((NO_OWNER as usize) << 8) | ST_DEAD);
        }
    }
    for b in 0..IPC_BLOCKS {
        if unsafe { BLOCK_OWNER[b] } == id as u8 {
            unsafe { BLOCK_OWNER[b] = NO_OWNER };
            Riscv32::set_ipc_block_owner(b, None);
        }
    }
}

/// Tarefas vivas (Ready|Blocked) — o que o `ps` lista como processo.
fn live_tasks() -> usize {
    (0..MAX_TASKS).filter(|i| matches!(with_tcb(*i, |t| t.state), State::Ready | State::Blocked)).count()
}

/// Slots reutilizaveis (Free|Dead) — o que o `ps` chama de livre.
fn free_slots() -> usize {
    (0..MAX_TASKS).filter(|i| matches!(with_tcb(*i, |t| t.state), State::Free | State::Dead)).count()
}

/// Blocos zero-copy com dono — numerador do `free`.
fn blocks_used() -> usize {
    (0..IPC_BLOCKS).filter(|b| unsafe { BLOCK_OWNER[*b] } != NO_OWNER).count()
}

// ---------------------------------------------------------------------------
// sys_ipc — a única syscall (estilo Resea)
// ---------------------------------------------------------------------------

fn sys_ipc(cur: usize) {
    let (a0, p1, p2, p3, p4, blk) = with_tcb(cur, |t| {
        (t.tf.regs[A0], t.tf.regs[A1], t.tf.regs[A2], t.tf.regs[A3], t.tf.regs[A4], t.tf.regs[A5] as u8)
    });
    let flags = a0 >> 8;
    let target = a0 & 0xFF;

    // N7: flags==0 ou bits desconhecidos: se cair fora, a0 volta INALTERADO e
    // o chamador leria "status" = destino. Resposta explicita: ST_BAD.
    if flags == 0
        || flags & !(FLAG_SEND | FLAG_RECV | FLAG_TASK_CREATE | FLAG_TASK_EXIT | FLAG_TASK_KILL | FLAG_TASK_YIELD | FLAG_CLOCK | FLAG_SLEEP | FLAG_STAT) != 0
    {
        set_a0(cur, ST_BAD);
        return;
    }
    let ops = flags & (FLAG_TASK_CREATE | FLAG_TASK_EXIT | FLAG_TASK_KILL | FLAG_TASK_YIELD);
    if ops != 0 {
        if ops.count_ones() != 1 { set_a0(cur, ST_BAD); return; }
        sys_task(cur, ops, target);
        return;
    }
    if flags == FLAG_CLOCK {
        // CLOCK: a1 = ticks lo, a2 = ticks hi (64 bits em RV32).
        let now = CurrentPlatform::now();
        with_tcb(cur, |t| { t.tf.regs[A1] = now as usize; t.tf.regs[A2] = (now >> 32) as usize; });
        set_a0(cur, ST_OK);
        return;
    }
    if flags == FLAG_SLEEP {
        if !sleep_start(cur, p1) { set_a0(cur, ST_BUSY) } // a0 volta no wake
        return;
    }

    if flags == FLAG_STAT {
        // STAT: por slot devolve estado|prio<<8 em a1; slot 0xFF devolve os totais.
        if target >= MAX_TASKS {
            let (live, blocks, free) = (live_tasks(), blocks_used(), free_slots());
            with_tcb(cur, |t| { t.tf.regs[A1] = live; t.tf.regs[A2] = blocks; t.tf.regs[A3] = free; });
        } else {
            let (st, pr) = with_tcb(target, |t| (t.state as usize, unsafe { PRIO[target] } as usize));
            with_tcb(cur, |t| t.tf.regs[A1] = st | (pr << 8));
        }
        set_a0(cur, ST_OK);
        return;
    }

    if flags & FLAG_SEND != 0 {
        if target >= MAX_TASKS || target == cur {
            set_a0(cur, ST_BAD);
            return;
        }
        if unsafe { SEND_MASK[cur] } & (1 << target) == 0 {
            set_a0(cur, ST_DENIED); // sem capacidade p/ esse destino
            return;
        }
        let (dstate, dop, dfull) = with_tcb(target, |d| (d.state, d.op, d.mbox_valid));
        if matches!(dstate, State::Free | State::Faulted | State::Dead) {
            set_a0(cur, ST_DEAD);
            return;
        }
        let waiting = dstate == State::Blocked && (dop == Op::RecvReply(ANY) || dop == Op::RecvReply(cur as u8));
        if !waiting && dfull {
            with_tcb(cur, |t| t.tf.regs[A3] = MBOX_TAG); // a3=MBOX_TAG: caixa cheia
            set_a0(cur, ST_BUSY); // nada se perde, nada muda (posse intacta)
            return;
        }
        // Bloco zero-copy: so o dono transfere; a posse viaja no SEND.
        if blk != NO_BLOCK {
            if (blk as usize) >= IPC_BLOCKS || unsafe { BLOCK_OWNER[blk as usize] } != cur as u8 {
                set_a0(cur, ST_BAD);
                return;
            }
            if !Riscv32::set_ipc_block_owner(blk as usize, Some(target)) {
                set_a0(cur, ST_BAD); // destino sem slot de PMP livre: posse intacta
                return;
            }
            unsafe { BLOCK_OWNER[blk as usize] = target as u8 };
        }
        if waiting {
            with_tcb(target, |d| { d.op = Op::None; d.state = State::Ready; put_payload(d, cur, [p1, p2, p3, p4], blk); });
            ready_on(target);
        } else {
            with_tcb(target, |d| { d.mbox = [p1, p2, p3, p4]; d.mbox_from = cur as u8; d.mbox_block = blk; d.mbox_valid = true; });
        }
        with_tcb(cur, |t| t.tf.regs[A0] = ((target as usize) << 8) | ST_OK);
        if flags & FLAG_RECV != 0 { block(cur, Op::RecvReply(target as u8)) } // chamada sincrona
        // DIRECT PROCESS SWITCH so se ninguem de prioridade maior esta pronto.
        if waiting && unsafe { LEVELS & ((1u32 << PRIO[target] as u32) - 1) } == 0 {
            unsafe { CUR = target as u8 };
            Riscv32::context_switch_to(unsafe { &*tcb(target) });
        }
        return;
    }

    if flags & FLAG_RECV != 0 {
        let got = with_tcb(cur, |t| {
            if t.mbox_valid { t.mbox_valid = false; Some((t.mbox_from as usize, t.mbox, t.mbox_block)) } else { None }
        });
        if let Some((from, m, b)) = got {
            with_tcb(cur, |t| put_payload(t, from, m, b));
            return;
        }
        block(cur, Op::RecvReply(ANY));
    }
}

// ---------------------------------------------------------------------------
// FLAG_TASK_*: tarefas em runtime (mesma syscall; D3/D6)
// ---------------------------------------------------------------------------

fn sys_task(cur: usize, op: usize, target: usize) {
    match op {
        FLAG_TASK_CREATE => {
            if unsafe { CREATE_MASK } & (1 << cur) == 0 {
                set_a0(cur, ST_DENIED);
                return;
            }
            let Some(image) = (unsafe { TASK_IMAGE }) else {
                set_a0(cur, ST_BAD);
                return;
            };
            // recicla slot de tarefa morta (Dead); Faulted fica de fora para a demo
            let Some(id) = (0..MAX_TASKS)
                .find(|i| with_tcb(*i, |t| matches!(t.state, State::Free | State::Dead)))
            else {
                set_a0(cur, ST_BUSY);
                return;
            };
            let arg = with_tcb(cur, |t| t.tf.regs[A1]);
            let prio = with_tcb(cur, |t| t.tf.regs[A2]).min(MAX_TASKS - 1);
            let (pc, sp, arch) = image(id);
            with_tcb(id, |t| {
                *t = TaskControlBlock::new();
                t.tf.pc = pc;
                t.tf.regs[SP] = sp;
                t.tf.regs[A0] = id;
                t.tf.regs[A1] = arg;
                t.arch = arch;
                t.state = State::Ready;
            });
            unsafe { PRIO[id] = prio as u8 };
            ready_on(id);
            with_tcb(cur, |t| t.tf.regs[A0] = (id << 8) | ST_OK);
        }
        FLAG_TASK_KILL => {
            if target >= MAX_TASKS || target == cur {
                set_a0(cur, ST_BAD);
            } else if unsafe { KILL_MASK[cur] } & (1 << target) == 0 {
                set_a0(cur, ST_DENIED);
            } else if matches!(with_tcb(target, |t| t.state), State::Free | State::Faulted | State::Dead) {
                set_a0(cur, ST_DEAD);
            } else {
                reap(target, false);
                set_a0(cur, ST_OK);
            }
        }
        FLAG_TASK_YIELD => {
            // Cede a vez dentro do nível: o cursor volta para o próprio id e o
            // pick escolhe o próximo do nível (schedule() no fim do trap).
            set_a0(cur, ST_OK);
            unsafe { CURSOR[PRIO[cur] as usize] = cur as u8 };
        }
        _ => reap(cur, false), // FLAG_TASK_EXIT: o trap cai direto no schedule()
    }
}
