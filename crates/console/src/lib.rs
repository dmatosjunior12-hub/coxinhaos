//! Console do kernel (M-mode): UART0 polled. Reporta fault, preempcao, fim.

#![no_std]

use core::ptr::{read_volatile, write_volatile};

use coxinhaos_platform_qemu::UART0;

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
