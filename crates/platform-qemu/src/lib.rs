//! Backend de plataforma QEMU `virt` para a arquitetura RISC-V 32.

#![no_std]

use core::ptr::{read_volatile, write_volatile};

use coxinhaos_platform::Platform;

/// UART 16550 da máquina QEMU `virt`.
pub const UART0: usize = 0x1000_0000;
pub const MTIMECMP: *mut u32 = 0x0200_4000 as *mut u32;
pub const MTIME: *const u32 = 0x0200_BFF8 as *const u32;
/// PLIC e finisher `sifive_test` da máquina QEMU `virt`.
const PLIC: usize = 0x0C00_0000;
const SIFIVE_TEST: *mut u32 = 0x0010_0000 as *mut u32;

/// IDs de interrupção de máquina usados pelo backend QEMU.
pub const IRQ_MTI: u8 = 7;
const IRQ_MEI: u8 = 11;

pub struct QemuVirt;

/// Plataforma atualmente selecionada pelo binário de referência.
pub type CurrentPlatform = QemuVirt;

impl Platform for QemuVirt {
    fn init() {
        // Anti-loop de boot: mtimecmp reseta em 0 e mtime >= 0 -> MTIP
        // ficaria grudado; desarma antes de iniciar as tarefas.
        unsafe {
            core::ptr::write_volatile(MTIMECMP.add(1), u32::MAX);
            core::ptr::write_volatile(MTIMECMP, u32::MAX);
        }
    }

    fn ack_and_mask_irq(irq: u8) {
        unsafe {
            if irq == IRQ_MTI {
                // ANTI-TEMPESTADE: desarma antes de acordar o driver e confirma
                // que a escrita chegou ao CLINT por meio do read-back.
                core::ptr::write_volatile(MTIMECMP.add(1), u32::MAX);
                core::ptr::write_volatile(MTIMECMP, u32::MAX);
                while core::ptr::read_volatile(MTIMECMP) != u32::MAX {}
            } else if irq == IRQ_MEI {
                // PLIC (contexto 0 = hart 0 M-mode): claim -> mascara a fonte
                // -> complete. Caminho não exercitado na demo atual.
                let claim = (PLIC + 0x20_0004) as *mut u32;
                let en = (PLIC + 0x2000) as *mut u32;
                let id = core::ptr::read_volatile(claim);
                if id < 32 {
                    core::ptr::write_volatile(en, core::ptr::read_volatile(en) & !(1 << id));
                }
                core::ptr::write_volatile(claim, id);
            }
        }
    }

    fn now() -> u64 {
        unsafe {
            let mt = MTIME as *const u32;
            let mut hi = read_volatile(mt.add(1));
            let mut lo = read_volatile(mt);
            let hi2 = read_volatile(mt.add(1));
            if hi2 != hi {
                hi = hi2;
                lo = read_volatile(mt);
            }
            ((hi as u64) << 32) | (lo as u64)
        }
    }

    fn arm_at(deadline: u64) {
        unsafe {
            let cmp = MTIMECMP as *mut u32;
            // CLINT em RV32: hi=MAX antes do lo evita match espurio;
            // depois escreve lo e hi do prazo absoluto.
            let nhi = (deadline >> 32) as u32;
            let nlo = deadline as u32;
            write_volatile(cmp.add(1), u32::MAX);
            write_volatile(cmp, nlo);
            write_volatile(cmp.add(1), nhi);
        }
    }

    fn timer_irq() -> u8 {
        IRQ_MTI
    }

    const TICKS_PER_MS: u32 = 10_000;

    fn shutdown(ok: bool) -> ! {
        let code = if ok { 0x5555 } else { (1 << 16) | 0x3333 };
        unsafe { core::ptr::write_volatile(SIFIVE_TEST, code) };
        loop {}
    }
}
