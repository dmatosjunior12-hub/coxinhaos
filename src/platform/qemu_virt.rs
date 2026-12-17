//! Backend de plataforma QEMU `virt` para a arquitetura RISC-V 32.

use super::Platform;

/// UART 16550 da máquina QEMU `virt`.
pub const UART0: usize = 0x1000_0000;
/// CLINT da máquina QEMU `virt`, hart 0.
pub const CLINT: usize = 0x0200_0000;
pub const MTIMECMP: *mut u32 = 0x0200_4000 as *mut u32;
pub const MTIME: *const u32 = 0x0200_BFF8 as *const u32;
/// PLIC e finisher `sifive_test` da máquina QEMU `virt`.
const PLIC: usize = 0x0C00_0000;
const SIFIVE_TEST: *mut u32 = 0x0010_0000 as *mut u32;

/// IDs de interrupção de máquina usados pelo backend QEMU.
pub const IRQ_MTI: u8 = 7;
const IRQ_MEI: u8 = 11;

/// Timebase do CLINT `virt`: 10 MHz.
pub const TICKS_PER_MS: u32 = 10_000;

pub struct QemuVirt;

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

    fn shutdown(ok: bool) -> ! {
        let code = if ok { 0x5555 } else { (1 << 16) | 0x3333 };
        unsafe { core::ptr::write_volatile(SIFIVE_TEST, code) };
        loop {}
    }
}
