//! CoxinhaOS — boot estático e demo completa em User Mode (QEMU virt RV32).
//!
//! Cinco tarefas U-mode isoladas por PMP, falando só por `sys_ipc` com
//! capacidades estáticas (`SEND_MASK` / `CREATE_MASK` / `KILL_MASK`), mais um
//! shell criado em runtime:
//!
//! * **Task 0 (timer)**: recebe pedidos (`a1`: tipo, `a2`: ms) e dorme por
//!   `SLEEP`; quem arma `mtimecmp` é o kernel, dono do CLINT (MMIO só em
//!   M-mode). O driver não programa mais o comparador.
//! * **Task 1 (uart)**: driver da UART0 por MMIO direto. Imprime até NUL
//!   dentro do limite de 256 B do bloco zero-copy (nunca sai do bloco).
//! * **Task 2 (app)**: pede 400 ms ao timer, escreve a mensagem no bloco 0,
//!   manda a UART imprimir, arma o watchdog de 800 ms e lê `0x80000000`
//!   de propósito → PMP fault → fault handler mata só a task 2.
//! * **Task 3 (test)**: prova viva da correção de preempção. Mantém um
//!   padrão em `t0` dentro de um loop quente (`la t0` a cada iteração) e o
//!   confere via asm inline. Um timeslice de 10 ms preempta o loop pelo
//!   vetor de trap (MTIP em U-mode); se o `t0` do contexto não fosse
//!   restaurado, o padrão quebraria e a task reportaria FALHA.
//! * **Task 4 (supervisor)**: cria, cede a vez, mata, sonda e cronometra —
//!   os estágios 1, 4 e 5 da demo.
//! * **Shell (runtime, `JOB_SHELL`)**: lê o snapshot do kernel por `STAT`
//!   (um slot por chamada, valor em `a1`) e devolve `ps`/`free` no bloco que
//!   o supervisor empresta, provando que o render roda em U-mode sem ver a
//!   tabela de TCBs.

#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_volatile};

mod arch;
mod kernel;
mod platform;

use arch::riscv32::Riscv32;
use arch::{Architecture, ArchPmpConfig, PMP_R, PMP_W, PMP_X};
use kernel::{
    FLAG_CLOCK, FLAG_SLEEP, FLAG_STAT, FLAG_RECV, FLAG_SEND, FLAG_TASK_CREATE, FLAG_TASK_EXIT, FLAG_TASK_KILL, FLAG_TASK_YIELD,
    IPC_BLOCK_SIZE, MAX_TASKS, NO_BLOCK, ST_BUSY, ST_DEAD, ST_OK,
};
use platform::qemu_virt::UART0;
use platform::{CurrentPlatform, Platform};

// ---------------------------------------------------------------------------
// Fonte única das constantes do alvo (memory.x espelha os ASSERTs abaixo)
// ---------------------------------------------------------------------------

pub const RAM_BASE: usize = 0x8000_0000;
pub const TASK_TIMER_TEXT: usize = 0x8001_0000;
pub const TASK_TIMER_DATA: usize = 0x8001_1000;
pub const TASK_TIMER_STACK: usize = 0x8001_2000;
pub const TASK_UART_TEXT: usize = 0x8001_3000;
pub const TASK_UART_DATA: usize = 0x8001_4000;
pub const TASK_UART_STACK: usize = 0x8001_5000;
pub const TASK_APP_TEXT: usize = 0x8001_6000;
pub const TASK_APP_DATA: usize = 0x8001_7000;
pub const TASK_APP_STACK: usize = 0x8001_8000;
pub const TASK_TEST_TEXT: usize = 0x8001_9000;
pub const TASK_TEST_DATA: usize = 0x8001_A000;
pub const TASK_TEST_STACK: usize = 0x8001_B000;
pub const TASK_SUP_TEXT: usize = 0x8001_C000;
pub const TASK_SUP_DATA: usize = 0x8001_D000;
pub const TASK_SUP_STACK: usize = 0x8001_E000;
pub const TASK_WORKER_TEXT: usize = 0x8001_F000;
pub const STACK_POOL: usize = 0x8002_0000;
pub const IPC_POOL: usize = 0x8003_0000;
pub const PAGE: usize = 0x1000;

pub const TIMER: usize = 0;
pub const UART: usize = 1;
pub const APP: usize = 2;
pub const TEST: usize = 3;
pub const SUP: usize = 4;

// arg da tarefa criada em runtime (vai em a1 e volta como a1 no worker)
pub const JOB_REPORT: usize = 0;
pub const JOB_SPIN: usize = 1;
pub const JOB_LOOP2: usize = 2; // duas rodadas: usado no teste de round-robin
pub const JOB_YIELD: usize = 3; // cede a vez na entrada: testa o YIELD sem DEFER
pub const JOB_SHELL: usize = 4; // shell `ps`/`free`: le o snapshot do kernel (STAT)
/// >= 100: a tarefa dorme (job - 100) ms, depois reporta ao supervisor.
pub const JOB_SLEEP_BASE: usize = 100;
// prioridade das tarefas de runtime (0 = maior; o supervisor é 4)
pub const PRIO_WORKER: usize = 8;

// protocolo do driver de timer (a1)
pub const REQ_DELAY: usize = 0;
pub const REQ_WATCHDOG: usize = 1;
// ack da UART: a2=ACK_TAG (a1=n bytes) — devolve a posse do bloco ao remetente
pub const ACK_TAG: usize = 0xDEAD_BEEF;

// ---------------------------------------------------------------------------
// PMP pré-assado em tempo de compilação (const fn valida NAPOT)
// ---------------------------------------------------------------------------

const TIMER_PMP: ArchPmpConfig = ArchPmpConfig::EMPTY
    .region(0, TASK_TIMER_TEXT, PAGE, PMP_R | PMP_X)
    .region(1, TASK_TIMER_DATA, PAGE, PMP_R | PMP_W)
    .region(2, TASK_TIMER_STACK, PAGE, PMP_R | PMP_W);

const UART_PMP: ArchPmpConfig = ArchPmpConfig::EMPTY
    .region(0, TASK_UART_TEXT, PAGE, PMP_R | PMP_X)
    .region(1, TASK_UART_DATA, PAGE, PMP_R | PMP_W)
    .region(2, TASK_UART_STACK, PAGE, PMP_R | PMP_W)
    .region(3, UART0, 0x1000, PMP_R | PMP_W);

const APP_PMP: ArchPmpConfig = ArchPmpConfig::EMPTY
    .region(0, TASK_APP_TEXT, PAGE, PMP_R | PMP_X)
    .region(1, TASK_APP_DATA, PAGE, PMP_R | PMP_W)
    .region(2, TASK_APP_STACK, PAGE, PMP_R | PMP_W);

const TEST_PMP: ArchPmpConfig = ArchPmpConfig::EMPTY
    .region(0, TASK_TEST_TEXT, PAGE, PMP_R | PMP_X)
    .region(1, TASK_TEST_DATA, PAGE, PMP_R | PMP_W)
    .region(2, TASK_TEST_STACK, PAGE, PMP_R | PMP_W);

const SUP_PMP: ArchPmpConfig = ArchPmpConfig::EMPTY
    .region(0, TASK_SUP_TEXT, PAGE, PMP_R | PMP_X)
    .region(1, TASK_SUP_DATA, PAGE, PMP_R | PMP_W)
    .region(2, TASK_SUP_STACK, PAGE, PMP_R | PMP_W);

/// Imagem das tarefas criadas em runtime: código compartilhado em
/// `.task_worker.text` e pilha própria no pool (slot = id). O núcleo não
/// conhece nenhum desses endereços — só chama esta função do BSP.
fn worker_image(id: usize) -> (usize, usize, ArchPmpConfig) {
    let stack = STACK_POOL + id * PAGE;
    let pmp = ArchPmpConfig::EMPTY
        .region(0, TASK_WORKER_TEXT, PAGE, PMP_R | PMP_X)
        .region(1, stack, PAGE, PMP_R | PMP_W);
    (task_worker as *const () as usize, stack + PAGE, pmp)
}

// ---------------------------------------------------------------------------
// Console do kernel (M-mode): UART0 polled. Reporta fault, preempção, fim.
// ---------------------------------------------------------------------------

pub mod console {
    use core::ptr::{read_volatile, write_volatile};
    use super::UART0;

    fn putc(c: u8) {
        unsafe {
            while read_volatile((UART0 + 5) as *const u8) & 0x20 == 0 {}
            write_volatile(UART0 as *mut u8, c);
        }
    }
    pub fn puts(s: &[u8]) {
        for &b in s {
            putc(b);
        }
    }
    pub fn dec(v: usize) {
        if v >= 10 {
            dec(v / 10);
        }
        putc(b'0' + (v % 10) as u8);
    }
    pub fn hex(v: usize) {
        puts(b"0x");
        for i in (0..8).rev() {
            let d = (v >> (i * 4)) & 0xF;
            putc(if d < 10 { b'0' + d as u8 } else { b'a' + (d - 10) as u8 });
        }
    }
    pub fn boot() {
        puts(b"[coxinhaos] boot ok | kernel M-mode @0x80000000 + 5 tasks U-mode (+ shell) | 1 syscall (sys_ipc) | PMP NAPOT + capabilities | tickless\n");
        puts(b"[coxinhaos] PMP: cada task ve so a propria particao + MMIO do driver; .ipc_pool = 16 blocos NAPOT de 256 B\n");
    }
    #[cfg(feature = "trace")]
    pub fn report_preempt(cur: usize, irq: u8) {
        puts(b"[coxinhaos] PREEMPT task ");
        dec(cur);
        puts(b" interrompida em U-mode pela IRQ ");
        dec(irq as usize);
        puts(b" (trap de hardware, MPP=U)\n");
    }
    /// Motivo legível do fault (o relatório anterior dizia "leitura" sempre).
    fn fault_kind(cause: usize) {
        match cause {
            0 => puts(b"misaligned fetch"),
            1 => puts(b"fetch access (PMP negou execucao)"),
            2 => puts(b"illegal instruction"),
            4 => puts(b"misaligned load"),
            5 => puts(b"load access (PMP negou leitura)"),
            6 => puts(b"misaligned store"),
            7 => puts(b"store access (PMP negou escrita)"),
            _ => puts(b"excecao"),
        }
    }
    pub fn report_fault(id: usize, cause: usize, tval: usize) {
        puts(b"\n[coxinhaos] FAULT task ");
        dec(id);
        puts(b" mcause=");
        dec(cause);
        puts(b" (");
        fault_kind(cause);
        puts(b") mtval=");
        hex(tval);
        puts(b"\n[coxinhaos] -> task marcada Faulted e fora do ready_bitmap\n");
        puts(b"[coxinhaos] -> kernel, timer, uart e test SEGUEM VIVOS (isolamento por hardware)\n");
    }
    pub fn quiesce(deadlock: bool) {
        if deadlock {
            puts(b"\n[coxinhaos] DEADLOCK: nenhuma task pronta, nenhuma IRQ pendente, ninguem dormindo, mas ha task bloqueada esperando reply -> shutdown com exit != 0\n");
        } else {
            puts(b"\n[coxinhaos] ready_bitmap=0, nenhuma IRQ pendente, nenhum prazo pendente, nenhuma task esperando reply: sistema em repouso -> shutdown limpo\n");
        }
    }
    pub fn fatal(cause: usize, tval: usize) {
        puts(b"\n[coxinhaos] PANIC: trap nao tratado em M-mode mcause=");
        dec(cause);
        puts(b" mtval=");
        hex(tval);
        puts(b" -> FINISHER_FAIL (exit != 0)\n");
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    console::fatal(0xDEAD, 0);
    CurrentPlatform::shutdown(false) // exit != 0: CI enxerga o panico
}

// ---------------------------------------------------------------------------
// Entrada: _start (park de hart != 0, zera BSS) -> coxinha_boot -> schedule()
// ---------------------------------------------------------------------------

core::arch::global_asm!(
    r#"
    .section .text.entry, "ax"
    .balign 4
    .global _start
_start:
    csrr  t0, mhartid
    beqz  t0, 1f
0:  wfi                       # hart secundario: parqueia (sem lock, sem corrupcao)
    j     0b
1:  la    sp, _kernel_stack_top
    la    t0, __bss_start
    la    t1, __bss_end
2:  bgeu  t0, t1, 3f
    sw    zero, 0(t0)
    addi  t0, t0, 4
    j     2b
3:  call  coxinha_boot
4:  j     4b
"#
);

#[no_mangle]
pub extern "C" fn coxinha_boot() -> ! {
    Riscv32::init_cpu();
    CurrentPlatform::init();
    let timer_entry: extern "C" fn() -> ! = task_timer;
    let uart_entry: extern "C" fn() -> ! = task_uart;
    let app_entry: extern "C" fn() -> ! = task_app;
    let test_entry: extern "C" fn() -> ! = task_test;
    let sup_entry: extern "C" fn() -> ! = task_sup;
    kernel::spawn(TIMER, timer_entry as usize, TASK_TIMER_STACK + PAGE, TIMER_PMP);
    kernel::spawn(UART, uart_entry as usize, TASK_UART_STACK + PAGE, UART_PMP);
    kernel::spawn(APP, app_entry as usize, TASK_APP_STACK + PAGE, APP_PMP);
    kernel::spawn(TEST, test_entry as usize, TASK_TEST_STACK + PAGE, TEST_PMP);
    kernel::spawn(SUP, sup_entry as usize, TASK_SUP_STACK + PAGE, SUP_PMP);
    kernel::set_task_image(worker_image);
    kernel::grant_create(SUP);
    for i in 5..kernel::MAX_TASKS {
        kernel::grant_send(i, SUP);
        kernel::grant_send(SUP, i);
        kernel::grant_kill(SUP, i);
    }
    kernel::grant_send(SUP, UART);
    kernel::grant_send(UART, SUP);
    // capacidades: quem pode enviar a quem, quem pode esperar qual IRQ
    for (from, to) in [
        (APP, TIMER),
        (APP, UART),
        (TIMER, APP),
        (TIMER, UART),
        (UART, APP),
        (UART, TIMER),
        (UART, TEST),
        (TEST, UART),
    ] {
        kernel::grant_send(from, to);
    }
    // blocos zero-copy iniciais: app fala com a UART (bloco 0); timer guarda
    // o watchdog no bloco 1 (mantem a posse: a UART so le durante o print);
    // test usa o bloco 2 para o relatorio
    if !kernel::grant_block(0, APP)
        || !kernel::grant_block(1, TIMER)
        || !kernel::grant_block(2, TEST)
        || !kernel::grant_block(3, SUP)
    {
        console::fatal(0xBAD0, 0);
        CurrentPlatform::shutdown(false);
    }
    console::boot();
    kernel::schedule()
}

// ---------------------------------------------------------------------------
// ABI de usuário: wrappers finos da syscall única (inlined nas tarefas)
// ---------------------------------------------------------------------------

#[inline(always)]
unsafe fn sys_call(
    a0: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
) -> (usize, usize, usize, usize, usize, usize) {
    let (r0, r1, r2, r3, r4, r5);
    core::arch::asm!(
        "ecall",
        inout("a0") a0 => r0,
        inout("a1") a1 => r1,
        inout("a2") a2 => r2,
        inout("a3") a3 => r3,
        inout("a4") a4 => r4,
        inout("a5") a5 => r5,
        out("t0") _,
        options(nostack)
    );
    (r0, r1, r2, r3, r4, r5)
}

/// SYS_SLEEP: bloqueia `ms` ms; o kernel agenda o prazo, arma o comparador e
/// acorda no prazo com a0=status. `a5=NO_BLOCK` (sem bloco zero-copy envolvido).
#[inline(always)]
unsafe fn sys_sleep(ms: usize) -> usize {
    sys_call(FLAG_SLEEP << 8, ms, 0, 0, 0, NO_BLOCK as usize).0 & 0xFF
}

#[inline(always)]
unsafe fn uart_putc(c: u8) {
    while read_volatile((UART0 + 5) as *const u8) & 0x20 == 0 {}
    write_volatile(UART0 as *mut u8, c);
}

/// Copia uma string NUL-terminated para o bloco `blk` do pool zero-copy.
#[inline(always)]
unsafe fn put_block(blk: usize, src: *const u8) -> usize {
    let dst = (IPC_POOL + blk * IPC_BLOCK_SIZE) as *mut u8;
    let mut i = 0;
    loop {
        let c = read_volatile(src.add(i));
        write_volatile(dst.add(i), c);
        i += 1;
        if c == 0 || i >= IPC_BLOCK_SIZE {
            break;
        }
    }
    i
}

/// Escreve `s` no bloco `blk` a partir de `at`; devolve a posicao seguinte.
/// `s` vem sempre de um `static` em `.task_*.data|text`: literal inline cairia
/// no `.rodata` do kernel, que o PMP da tarefa nega (load access fault).
#[inline(always)]
unsafe fn put_str(blk: usize, at: usize, s: &[u8]) -> usize {
    for (i, &c) in s.iter().enumerate() {
        put_ch(blk, at + i, c);
    }
    at + s.len()
}

/// Escreve 1 byte no bloco `blk` em `at`.
#[inline(always)]
unsafe fn put_ch(blk: usize, at: usize, c: u8) -> usize {
    write_volatile((IPC_POOL + blk * IPC_BLOCK_SIZE + at) as *mut u8, c);
    at + 1
}

/// Escreve `v` em decimal no bloco `blk`. Sem array local: `[0u8; 4]`
/// chamaria `memset` do kernel e o PMP negaria a execucao.
#[inline(always)]
unsafe fn put_dec(blk: usize, at: usize, v: usize) -> usize {
    let (mut p, mut i) = (1usize, at);
    while v / p >= 10 { p *= 10 }
    while p != 0 {
        i = put_ch(blk, i, b'0' + ((v / p) % 10) as u8);
        p /= 10;
    }
    i
}

/// Duas letras do `State` no bloco, sem literal e sem lookup: Free (0) e Dead
/// (4) nao aparecem no `ps`; 1 = "RD", 2 = "BL", 3 = "FA".
#[inline(always)]
unsafe fn put_state(blk: usize, at: usize, st: usize) -> usize {
    let w: u32 = if st == 2 { 0x4C42 } else if st == 3 { 0x4146 } else { 0x4452 };
    let at = put_ch(blk, at, w as u8);
    put_ch(blk, at, (w >> 8) as u8)
}

// ---------------------------------------------------------------------------
// Task 0 — Driver de Timer (U-mode, MMIO direto no CLINT)
// ---------------------------------------------------------------------------

#[unsafe(link_section = ".task_timer.data")]
static WATCH_TEXT: [u8; 103] = *b"[timer->uart] watchdog: a task 2 morreu no PMP fault e o sistema SEGUE VIVO: timer, uart e kernel ok!\n\0";

#[unsafe(link_section = ".task_timer.text")]
#[no_mangle]
pub extern "C" fn task_timer() -> ! {
    unsafe {
        put_block(1, WATCH_TEXT.as_ptr()); // bloco 1: texto de watchdog (posse do timer)
    }
    loop {
        // RECV de qualquer um: (a1=tipo, a2=ms); acks da UART vem com a2=ACK_TAG
        let (r0, kind, ms, _, _, _) =
            unsafe { sys_call((FLAG_RECV << 8) | 0xFF, 0, 0, 0, 0, NO_BLOCK as usize) };
        if ms == ACK_TAG {
            continue; // so devolucao do bloco 1 pela UART
        }
        let sender = r0 >> 8;
        // o kernel agenda o prazo, arma o comparador e acorda com a0=status
        unsafe { sys_sleep(ms) };
        // N1: o watchdog NAO e "kind == REQ_WATCHDOG" (isso imprimia sempre).
        // Sonda o cliente com o reply: so ST_DEAD (task faulted) liga o alarme.
        let _ = kind;
        let (st, _, _, _, _, _) =
            unsafe { sys_call((FLAG_SEND << 8) | sender, 0, 0, 0, 0, NO_BLOCK as usize) };
        if st & 0xFF == ST_DEAD {
            // watchdog: manda o bloco 1 p/ UART imprimir (a1=1: reply esperado).
            // O SEND|RECV ja espera o ack, que devolve o bloco 1 no a5 -> o
            // timer pode repetir o watchdog quantas vezes quiser (B3).
            unsafe { sys_call(((FLAG_SEND | FLAG_RECV) << 8) | UART, 1, 0, 0, 0, 1) };
        }
    }
}

// ---------------------------------------------------------------------------
// Task 1 — Driver de UART (U-mode, MMIO direto na UART0)
// ---------------------------------------------------------------------------

#[unsafe(link_section = ".task_uart.text")]
#[no_mangle]
pub extern "C" fn task_uart() -> ! {
    loop {
        let (r0, _, _, _, _, blk) =
            unsafe { sys_call((FLAG_RECV << 8) | 0xFF, 0, 0, 0, 0, NO_BLOCK as usize) };
        let sender = r0 >> 8;
        if blk < 16 {
            let base = (IPC_POOL + blk * IPC_BLOCK_SIZE) as *const u8;
            let mut n = 0usize;
            unsafe {
                // imprime ate NUL; NUNCA passa dos 256 B do bloco (B1: sem DoS)
                while n < IPC_BLOCK_SIZE {
                    let c = read_volatile(base.add(n));
                    if c == 0 {
                        break;
                    }
                    uart_putc(c);
                    n += 1;
                }
            }
            // ack: a1=n bytes, a2=ACK_TAG, a5=blk devolve a posse do bloco
            unsafe { sys_call((FLAG_SEND << 8) | sender, n, ACK_TAG, 0, 0, blk) };
        }
    }
}

// ---------------------------------------------------------------------------
// Task 2 — App cliente (U-mode)
// ---------------------------------------------------------------------------

#[unsafe(link_section = ".task_app.data")]
static APP_TEXT: [u8; 127] = *b"[app] Ola do U-mode! Dormi 400 ms em tickless (wfi) e esta linha saiu do bloco zero-copy 0 (.ipc_pool, 256 B) direto na UART.\n\0";

#[unsafe(link_section = ".task_app.text")]
#[no_mangle]
pub extern "C" fn task_app() -> ! {
    unsafe {
        // 1) pede 400 ms ao driver de timer e dorme ate o reply (chamada sincrona)
        sys_call(((FLAG_SEND | FLAG_RECV) << 8) | TIMER, REQ_DELAY, 400, 0, 0, NO_BLOCK as usize);
        // 2) escreve a mensagem no bloco zero-copy 0 (posse inicial do app)
        put_block(0, APP_TEXT.as_ptr());
        // 3) manda a UART imprimir; a posse do bloco 0 viaja no SEND (a5=0)
        sys_call(((FLAG_SEND | FLAG_RECV) << 8) | UART, 1, 0, 0, 0, 0);
        // 4) arma o watchdog de 800 ms: SEND puro, a5=bloco 1? nao tem posse dele;
        //    o timer imprime o proprio WATCH_TEXT do bloco 1 quando o cliente morre
        sys_call((FLAG_SEND << 8) | TIMER, REQ_WATCHDOG, 800, 0, 0, NO_BLOCK as usize);
        // 5) PROVA DE ISOLAMENTO: leitura de 0x80000000 (RAM do kernel)
        //    nao casa com nenhum PMP entry da task -> load access fault.
        let _ = read_volatile(RAM_BASE as *const u32);
        loop {}
    }
}

// ---------------------------------------------------------------------------
// Task 3 — Teste de preempção (U-mode): t0 sobrevive a MTIP no meio do loop
// ---------------------------------------------------------------------------

#[unsafe(link_section = ".task_test.data")]
static TEST_OK: [u8; 73] = *b"[test] preempcao de hardware no meio do loop quente: t0 preservado (ok)\n\0";
#[unsafe(link_section = ".task_test.data")]
static TEST_FAIL: [u8; 54] = *b"[test] FALHA: t0 foi corrompido durante a preempcao!\n\0";

/// Teste de preempção (A1): um padrão fica em `t0` o tempo todo durante ~700 ms
/// de loop quente, enquanto `a0` é zerado a cada volta (o bug A1 faria t0 := a0).
/// O MTIP (400 ms, armado pelo driver de timer) preempta o U-mode pelo vetor de
/// trap com `t0` vivo; o `_arch_switch_to` restaura o TrapFrame — inclusive t0.
/// Com o bug A1 (t0 não restaurado), `ok` vira 0 e o relatório muda p/ FALHA.
#[unsafe(link_section = ".task_test.text")]
#[no_mangle]
pub extern "C" fn task_test() -> ! {
    unsafe {
        let ok: usize;
        core::arch::asm!(
            ".option push",
            ".option norvc",
            "li    t0, 0x12345678",        // padrão vivo em t0 durante 700 ms
            "mv    a0, zero",
            "csrr  a1, time",              // a1 = t0 inicial (mtime)
            "2:",
            "csrr  t2, time",              // loop quente: não toca t0
            "sub   t3, t2, a1",
            "li    t4, 7000000",           // 700 ms * 10 MHz
            "mv    a0, zero",              // a0 volátil: o bug A1 escreveria t0 := a0
            "bltu  t3, t4, 2b",
            "li    t3, 0x12345678",
            "xor   t3, t0, t3",
            "snez  a2, t3",                // a2 = (t0 != padrão)
            "xori  a2, a2, 1",             // a2 = 1 se t0 sobreviveu à preempção
            ".option pop",
            lateout("a2") ok,
            out("a0") _, out("a1") _, out("t0") _, out("t2") _, out("t3") _, out("t4") _,
        );
        put_block(2, if ok == 1 { TEST_OK.as_ptr() } else { TEST_FAIL.as_ptr() });
        // a UART imprime e devolve o bloco 2 no ack (a2=ACK_TAG)
        sys_call(((FLAG_SEND | FLAG_RECV) << 8) | UART, 1, 0, 0, 0, 2);
        sys_call((FLAG_RECV << 8) | 0xFF, 0, 0, 0, 0, NO_BLOCK as usize);
        loop {}
    }
}

// ---------------------------------------------------------------------------
// Task 4 — Supervisor do Estágio 1 (U-mode): cria, cede a vez, mata e sonda
// ---------------------------------------------------------------------------

#[unsafe(link_section = ".task_sup.data")]
static SUP_OK: [u8; 97] = *b"[stage1] RR 6,7,6,7 ok; yield 2o antes ok; reciclagem 5 ok; kill/ST_DEAD ok; 16 TCBs -> ST_BUSY\n\0";
#[unsafe(link_section = ".task_sup.data")]
static SUP_FAIL: [u8; 55] = *b"[stage1] FALHA em RR/yield/reciclagem/kill/probe/busy\n\0";
#[unsafe(link_section = ".task_sup.data")]
static SUP_OK4: [u8; 54] = *b"[stage4] clock ok; sono 30/10/20 acordou 10/20/30 ok\n\0";
#[unsafe(link_section = ".task_sup.data")]
static SUP_FAIL4: [u8; 30] = *b"[stage4] FALHA em clock/sono\n\0";
#[unsafe(link_section = ".task_sup.data")]
static SUP_FAIL5: [u8; 40] = *b"[stage5] FALHA em ps/free (shell/STAT)\n\0";
// textos da linha do stage5, sem NUL (put_str escreve `len` bytes)
#[unsafe(link_section = ".task_sup.data")]
static SUP_S5A: [u8; 21] = *b"[stage5] ps/free ok: ";
#[unsafe(link_section = ".task_sup.data")]
static SUP_S5B: [u8; 8] = *b" slots, ";
#[unsafe(link_section = ".task_sup.data")]
static SUP_S5C: [u8; 11] = *b"/16 blocos\n";

#[unsafe(link_section = ".task_sup.text")]
#[no_mangle]
pub extern "C" fn task_sup() -> ! {
    unsafe {
        let mut ok = true;
        // (1) W5 nasce; o YIELD sozinho no nivel volta ST_OK na hora; W5 relata.
        ok &= sys_call(FLAG_TASK_CREATE << 8, JOB_REPORT, PRIO_WORKER, 0, 0, 0).0 == ((5 << 8) | ST_OK);
        ok &= (sys_call(FLAG_TASK_YIELD << 8, 0, 0, 0, 0, 0).0 & 0xFF) == ST_OK;
        let (from, id, _, _, _, _) =
            sys_call((FLAG_RECV << 8) | 0xFF, 0, 0, 0, 0, NO_BLOCK as usize);
        ok &= (from >> 8) == 5 && id == 5;
        sys_call((FLAG_SEND << 8) | (from >> 8), 0, 0, 0, 0, NO_BLOCK as usize); // reply: W5 sai
        // (2) duas tarefas iguais, duas rodadas cada: o cursor tem de dar 6,7,6,7.
        for k in 0..2 {
            ok &= sys_call(FLAG_TASK_CREATE << 8, JOB_LOOP2, PRIO_WORKER, 0, 0, 0).0
                == (((6 + k) << 8) | ST_OK);
        }
        for i in 0..4 {
            let (from, id, _, _, _, _) =
                sys_call((FLAG_RECV << 8) | 0xFF, 0, 0, 0, 0, NO_BLOCK as usize);
            ok &= (from >> 8) == id && id == (if i % 2 == 0 { 6 } else { 7 });
            sys_call((FLAG_SEND << 8) | (from >> 8), 0, 0, 0, 0, NO_BLOCK as usize);
        }
        // (3) W5 saiu por EXIT na rodada anterior: a sonda devolve ST_DEAD.
        ok &= (sys_call((FLAG_SEND << 8) | 5, 0, 0, 0, 0, NO_BLOCK as usize).0 & 0xFF) == ST_DEAD;
        // (4) reciclagem: o slot do 5 volta a rodar.
        ok &= sys_call(FLAG_TASK_CREATE << 8, JOB_REPORT, PRIO_WORKER, 0, 0, 0).0 == ((5 << 8) | ST_OK);
        let (from, id, _, _, _, _) =
            sys_call((FLAG_RECV << 8) | 0xFF, 0, 0, 0, 0, NO_BLOCK as usize);
        ok &= (from >> 8) == 5 && id == 5;
        sys_call((FLAG_SEND << 8) | (from >> 8), 0, 0, 0, 0, NO_BLOCK as usize);
        // (5) YIELD: y1 cede a vez na entrada e y2, que nao cede, passa na frente.
        let y1 = sys_call(FLAG_TASK_CREATE << 8, JOB_YIELD, PRIO_WORKER, 0, 0, 0).0 >> 8;
        let y2 = sys_call(FLAG_TASK_CREATE << 8, JOB_REPORT, PRIO_WORKER, 0, 0, 0).0 >> 8;
        for k in 0..2 {
            let (from, id, _, _, _, _) =
                sys_call((FLAG_RECV << 8) | 0xFF, 0, 0, 0, 0, NO_BLOCK as usize);
            ok &= (from >> 8) == id && id == (if k == 0 { y2 } else { y1 });
            sys_call((FLAG_SEND << 8) | (from >> 8), 0, 0, 0, 0, NO_BLOCK as usize);
        }
        // (6) sete relatam uma vez e a oitava gira em loop até o KILL.
        // Sem array zerado: código de U-mode que zera array chama memset (texto do kernel),
        // que o PMP da task 4 não permite executar. O id do girador vem do CREATE (escalar).
        let mut seen = 0u32;
        let mut spin = usize::MAX;
        for k in 0..8 {
            let job = if k == 7 { JOB_SPIN } else { JOB_REPORT };
            let a = sys_call(FLAG_TASK_CREATE << 8, job, PRIO_WORKER, 0, 0, 0).0;
            ok &= (a & 0xFF) == ST_OK;
            let id = a >> 8;
            ok &= (seen & (1 << id)) == 0;
            seen |= 1 << id;
            if k == 7 { spin = id }
        }
        ok &= (sys_call((FLAG_TASK_KILL << 8) | spin, 0, 0, 0, 0, 0).0 & 0xFF) == ST_OK;
        for _ in 0..7 {
            let (from, id, _, _, _, _) = sys_call((FLAG_RECV << 8) | 0xFF, 0, 0, 0, 0, NO_BLOCK as usize);
            ok &= (from >> 8) == id && id != spin && (seen & (1 << id)) != 0;
            sys_call((FLAG_SEND << 8) | (from >> 8), 0, 0, 0, 0, NO_BLOCK as usize);
        }
        // (6b) KILL em 5..15: nenhum girador sobrevive e as 11 criacoes seguintes
        // acham slot, sem depender de quem ja saiu por EXIT.
        for i in 5..MAX_TASKS {
            sys_call((FLAG_TASK_KILL << 8) | i, 0, 0, 0, 0, 0);
        }
        // (7) enche a tabela: 11 vivas esperando reply e a proxima criacao -> ST_BUSY.
        seen = 0;
        for _ in 0..11 {
            let a = sys_call(FLAG_TASK_CREATE << 8, JOB_REPORT, PRIO_WORKER, 0, 0, 0).0;
            ok &= (a & 0xFF) == ST_OK;
            let id = a >> 8;
            ok &= (seen & (1 << id)) == 0;
            seen |= 1 << id;
            let (from, _, _, _, _, _) = sys_call((FLAG_RECV << 8) | 0xFF, 0, 0, 0, 0, NO_BLOCK as usize);
            ok &= (from >> 8) == id;
        }
        ok &= (sys_call(FLAG_TASK_CREATE << 8, JOB_REPORT, PRIO_WORKER, 0, 0, 0).0 & 0xFF) == ST_BUSY;
        // mata todos 5..15 para liberar slots (estao Blocked esperando reply)
        for i in 5..MAX_TASKS {
            sys_call((FLAG_TASK_KILL << 8) | i, 0, 0, 0, 0, 0);
        }
        // (8) Estagio 4: CLOCK monotono + SLEEP fora de ordem (30,10,20 -> acorda 10,20,30)
        let (_, c1l, c1h, _, _, _) = sys_call(FLAG_CLOCK << 8, 0, 0, 0, 0, 0);
        let t1 = ((c1h as u64) << 32) | (c1l as u64);
        sys_call((FLAG_SLEEP << 8) | 0, 50, 0, 0, 0, 0); // dorme 50 ms
        let (_, c2l, c2h, _, _, _) = sys_call(FLAG_CLOCK << 8, 0, 0, 0, 0, 0);
        let t2 = ((c2h as u64) << 32) | (c2l as u64);
        ok &= t2 > t1; // clock monotono
        // 3 workers dormem 30, 10, 20 ms (fora de ordem); acordam 10, 20, 30
        let s1 = sys_call(FLAG_TASK_CREATE << 8, JOB_SLEEP_BASE + 30, PRIO_WORKER, 0, 0, 0).0 >> 8;
        let s2 = sys_call(FLAG_TASK_CREATE << 8, JOB_SLEEP_BASE + 10, PRIO_WORKER, 0, 0, 0).0 >> 8;
        let s3 = sys_call(FLAG_TASK_CREATE << 8, JOB_SLEEP_BASE + 20, PRIO_WORKER, 0, 0, 0).0 >> 8;
        // Deve receber na ordem: s2 (10 ms), s3 (20 ms), s1 (30 ms)
        let (from, id, _, _, _, _) = sys_call((FLAG_RECV << 8) | 0xFF, 0, 0, 0, 0, NO_BLOCK as usize);
        ok &= id == s2;
        sys_call((FLAG_SEND << 8) | (from >> 8), 0, 0, 0, 0, NO_BLOCK as usize);
        let (from, id, _, _, _, _) = sys_call((FLAG_RECV << 8) | 0xFF, 0, 0, 0, 0, NO_BLOCK as usize);
        ok &= id == s3;
        sys_call((FLAG_SEND << 8) | (from >> 8), 0, 0, 0, 0, NO_BLOCK as usize);
        let (from, id, _, _, _, _) = sys_call((FLAG_RECV << 8) | 0xFF, 0, 0, 0, 0, NO_BLOCK as usize);
        ok &= id == s1;
        sys_call((FLAG_SEND << 8) | (from >> 8), 0, 0, 0, 0, NO_BLOCK as usize);
        put_block(3, if ok { SUP_OK4.as_ptr() } else { SUP_FAIL4.as_ptr() });
        sys_call(((FLAG_SEND | FLAG_RECV) << 8) | UART, 1, 0, 0, 0, 3);
        // (9) Estagio 5: o shell (task U-mode) le o snapshot do kernel por
        // STAT, escreve o relatorio no bloco 3 emprestado e devolve bloco +
        // numeros. O SUP manda a UART imprimir e confere os totais.
        // Dreno antes do CREATE: com prio 4 o SUP so perde a CPU bloqueando, e
        // os workers de prio 8 precisam sair por EXIT. 1 ms e sobra; sem isso
        // o shell cai em qualquer slot livre na hora (6, 7, ...) e a saida
        // passaria a depender do escalonamento.
        sys_call((FLAG_SLEEP << 8) | 0, 1, 0, 0, 0, 0);
        let mut ok5 = true;
        let sh = sys_call(FLAG_TASK_CREATE << 8, JOB_SHELL, PRIO_WORKER, 0, 0, 0).0 >> 8;
        sys_call((FLAG_SEND << 8) | sh, 0, 0, 0, 0, 3); // empresta o bloco 3
        let (from, live, blocks, bad, _, blk) =
            sys_call((FLAG_RECV << 8) | 0xFF, 0, 0, 0, 0, NO_BLOCK as usize);
        ok5 &= (from >> 8) == sh && blk == 3 && bad == 0;
        ok5 &= live == 5 && blocks == 3; // estaticas sem a app + shell; blocos 1, 2 e 3
        sys_call(((FLAG_SEND | FLAG_RECV) << 8) | UART, 1, 0, 0, 0, 3); // ps/free na UART
        if ok5 {
            let mut at = put_str(3, 0, &SUP_S5A);
            at = put_dec(3, at, live);
            at = put_str(3, at, &SUP_S5B);
            at = put_dec(3, at, blocks);
            at = put_str(3, at, &SUP_S5C);
            write_volatile((IPC_POOL + 3 * IPC_BLOCK_SIZE + at) as *mut u8, 0);
        } else {
            put_block(3, SUP_FAIL5.as_ptr());
        }
        sys_call(((FLAG_SEND | FLAG_RECV) << 8) | UART, 1, 0, 0, 0, 3);
        // libera quem ficou esperando reply (5..15) e o kernel chega ao repouso.
        for i in 5..MAX_TASKS {
            sys_call((FLAG_SEND << 8) | i, 0, 0, 0, 0, NO_BLOCK as usize);
        }
        put_block(3, if ok { SUP_OK.as_ptr() } else { SUP_FAIL.as_ptr() });
        sys_call(((FLAG_SEND | FLAG_RECV) << 8) | UART, 1, 0, 0, 0, 3);
        sys_call(FLAG_TASK_EXIT << 8, 0, 0, 0, 0, 0);
        loop {}
    }
}
// Textos do shell: moram na pagina da tarefa, nao no `.rodata` do kernel.
// Sem NUL — `put_str` escreve exatamente `len` bytes.
#[unsafe(link_section = ".task_worker.text")]
static SH_PS: [u8; 11] = *b"[shell] ps:";
#[unsafe(link_section = ".task_worker.text")]
static SH_FREE: [u8; 15] = *b"\n[shell] free: ";
#[unsafe(link_section = ".task_worker.text")]
static SH_BLOCKS: [u8; 12] = *b"/16 blocos, ";
#[unsafe(link_section = ".task_worker.text")]
static SH_SLOTS: [u8; 11] = *b"/16 slots, ";
#[unsafe(link_section = ".task_worker.text")]
static SH_FAULTED: [u8; 9] = *b" faulted\n";

// ---------------------------------------------------------------------------
// Worker — código único das tarefas criadas em runtime
// ---------------------------------------------------------------------------

#[unsafe(link_section = ".task_worker.text")]
#[no_mangle]
pub extern "C" fn task_worker(id: usize, job: usize) -> ! {
    unsafe {
        if job == JOB_SHELL {
            // (9) shell `ps`/`free`: recebe o bloco 3 emprestado (a5 no RECV),
            // le um slot por STAT — o valor vem em a1, nao em a0 —, renderiza
            // no proprio bloco e devolve bloco + numeros ao SUP (dono da UART).
            let (_, _, _, _, _, blk) =
                sys_call((FLAG_RECV << 8) | 0xFF, 0, 0, 0, 0, NO_BLOCK as usize);
            let mut at = put_str(blk, 0, &SH_PS);
            let (mut live, mut faulted) = (0usize, 0usize);
            for i in 0..MAX_TASKS {
                let (_, r, _, _, _, _) =
                    sys_call((FLAG_STAT << 8) | i, 0, 0, 0, 0, NO_BLOCK as usize);
                let (st, pr) = (r & 0xFF, r >> 8);
                if st == 1 || st == 2 { live += 1 } else if st == 3 { faulted += 1 }
                if st != 0 && st != 4 {
                    at = put_ch(blk, at, b' ');
                    at = put_dec(blk, at, i);
                    at = put_state(blk, at, st);
                    at = put_ch(blk, at, b'/');
                    at = put_dec(blk, at, pr);
                }
            }
            let (_, tlive, blocks, tfree, _, _) =
                sys_call((FLAG_STAT << 8) | 0xFF, 0, 0, 0, 0, NO_BLOCK as usize);
            at = put_str(blk, at, &SH_FREE);
            at = put_dec(blk, at, blocks);
            at = put_str(blk, at, &SH_BLOCKS);
            at = put_dec(blk, at, tfree);
            at = put_str(blk, at, &SH_SLOTS);
            at = put_dec(blk, at, faulted);
            at = put_str(blk, at, &SH_FAULTED);
            write_volatile((IPC_POOL + blk * IPC_BLOCK_SIZE + at) as *mut u8, 0);
            // a3 = 0 quando os totais do kernel batem com a varredura slot a slot
            let bad = if tlive == live && live + faulted + tfree == MAX_TASKS { 0 } else { 1 };
            sys_call((FLAG_SEND << 8) | SUP, tlive, blocks, bad, 0, blk);
            sys_call(FLAG_TASK_EXIT << 8, 0, 0, 0, 0, NO_BLOCK as usize);
            loop {}
        }
        if job >= JOB_SLEEP_BASE {
            let ms = job - JOB_SLEEP_BASE;
            sys_call((FLAG_SLEEP << 8) | 0, ms, 0, 0, 0, 0); // dorme ms ms
            sys_call(((FLAG_SEND | FLAG_RECV) << 8) | SUP, id, job, 0, 0, NO_BLOCK as usize);
            sys_call(FLAG_TASK_EXIT << 8, 0, 0, 0, 0, 0);
            loop {}
        }
        if job == JOB_SPIN {
            loop {}
        }
        if job == JOB_YIELD {
            sys_call(FLAG_TASK_YIELD << 8, 0, 0, 0, 0, 0); // cede a vez uma vez, sem bloquear
        }
        // relata ao supervisor (id no payload) e espera o reply da rodada
        let rounds = if job == JOB_LOOP2 { 2 } else { 1 };
        for _ in 0..rounds {
            sys_call(((FLAG_SEND | FLAG_RECV) << 8) | SUP, id, job, 0, 0, NO_BLOCK as usize);
        }
        sys_call(FLAG_TASK_EXIT << 8, 0, 0, 0, 0, 0);
        loop {}
    }
}
