//! CoxinhaOS — backend RISC-V 32 (RV32IMAC, M-mode + U-mode, PMP NAPOT).
//!
//! TODO o `asm!` e o acesso a CSR do sistema moram aqui. O kernel enxerga
//! apenas `trait Architecture`.
//!
//! ## Trap sem pilha de kernel por tarefa
//!
//! * `mscratch` tem disciplina fixa: **0 enquanto o kernel roda** e o
//!   ponteiro do TCB ativo enquanto uma tarefa roda em U-mode. O vetor faz
//!   `csrrw sp, mscratch, sp` e testa `sp == 0`: zero significa trap vindo
//!   do M-mode (sem TCB; vai para o caminho fatal), senão o `sp` é o TCB e
//!   os 31 GPRs + `mepc` são gravados no `TrapFrame` DENTRO dele.
//! * O kernel roda com `MIE=0` (nunca é preemptido); IRQ pendente é vista
//!   por poll de `mip & mie` no laço de despacho, ou por trap vindo do
//!   U-mode (preempção real: o `mret` devolve `MIE=1`).
//! * `mepc += 4` no `ecall` de U-mode (mcause == 8): sem isso a tarefa
//!   reexecutaria o mesmo `ecall` para sempre.
//! * Sem tarefa pronta, o kernel dorme em `wfi` (M-mode, tickless); o
//!   `wfi` acorda com `mip & mie != 0` e o poll seguinte captura a IRQ.
//!   Antes de acordar o driver, `ack_and_mask_irq` grava `u64::MAX` em
//!   `mtimecmp` e relê o registro (read-back) — anti-tempestade.

use super::{ArchPmpConfig, Architecture, PMP_ENTRIES, PMP_R, PMP_W};
use crate::kernel::{self, TaskControlBlock, IPC_BLOCK_SIZE, IPC_BLOCKS, MAX_TASKS};

/// UART 16550 (QEMU virt) — MMIO direto do driver de UART em U-mode.
pub const UART0: usize = 0x1000_0000;
/// CLINT (QEMU virt): mtimecmp do hart 0 em 0x0200_4000 (u64), mtime 0x0200_BFF8.
pub const MTIMECMP: *mut u32 = 0x0200_4000 as *mut u32;
pub const MTIME: *const u32 = 0x0200_BFF8 as *const u32;
/// PLIC e sifive_test (shutdown limpo).
pub const PLIC: usize = 0x0C00_0000;
const SIFIVE_TEST: *mut u32 = 0x0010_0000 as *mut u32;
/// Causas de interrupção de máquina (mcause & 0x7fffffff) = IDs usados no WAIT_IRQ.
pub const IRQ_MTI: u8 = 7;
pub const IRQ_MEI: u8 = 11;

/// NAPOT dos 16 blocos de 256 B do `.ipc_pool`, assado em tempo de compilação.
const BLOCK_NAPOT: [u32; IPC_BLOCKS] = {
    let mut a = [0u32; IPC_BLOCKS];
    let mut i = 0;
    while i < IPC_BLOCKS {
        a[i] = ArchPmpConfig::napot(crate::IPC_POOL + i * IPC_BLOCK_SIZE, IPC_BLOCK_SIZE);
        i += 1;
    }
    a
};

core::arch::global_asm!(
    r#"
    # ============ vetor de trap (mtvec DIRECT) ============
    # Invariante: mscratch == 0 no kernel (M-mode); mscratch == &TCB em U-mode.
    .section .text.trap, "ax"
    .balign 4
    .global _trap_vector
_trap_vector:
    csrrw sp, mscratch, sp        # U: sp=&TCB, mscratch=sp do usuario; M: sp=0
    beqz  sp, 1f                  # trap vindo do M-mode: nao mexe em TCB algum
    .irp n, 1,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
        sw x\n, 4*\n(sp)
    .endr
    csrr  t0, mscratch
    sw    t0,  8(sp)              # regs[2] (x2) = sp do usuario
    csrr  t0, mepc
    sw    t0, 128(sp)             # tf.pc = mepc
    csrw  mscratch, zero          # kernel roda com mscratch=0 (disciplina)
1:
    csrr  a0, mcause
    csrr  a1, mtval
    csrr  a2, mstatus
    srli  a2, a2, 11
    andi  a2, a2, 3               # a2 = MPP (0 = veio do U-mode, 3 = M-mode)
    la    sp, _kernel_stack_top   # pilha global unica do M-mode
    call  coxinha_trap
2:  j     2b

    # ====== troca de contexto: a0 = *const TCB (tf em 0, pmp em 132) ======
    .global _arch_switch_to
    .balign 4
_arch_switch_to:
    .irp n, 0,1,2,3,4,5,6,7
        lw t0, 132+4*\n(a0)
        csrw pmpaddr\n, t0
    .endr
    lw    t0, 164(a0)
    csrw  pmpcfg0, t0
    lw    t0, 168(a0)
    csrw  pmpcfg1, t0
    csrw  mscratch, a0            # proximo trap de U-mode cai direto neste TCB
    li    t0, 0x80                # MPIE=1, MPP=U (0), MIE=0
    csrw  mstatus, t0
    lw    t0, 128(a0)
    csrw  mepc, t0
    lw    sp, 8(a0)
    .irp n, 1,3,4,5,6,7,8,9,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
        lw x\n, 4*\n(a0)
    .endr
    lw    a0, 40(a0)              # a0 por ultimo (base == destino e valido)
    mret
"#
);

extern "C" {
    fn _arch_switch_to(tcb: usize) -> !;
}

pub struct Riscv32;

impl Architecture for Riscv32 {
    fn init_cpu() {
        unsafe {
            core::arch::asm!(
                "la t0, _trap_vector",
                "csrw mtvec, t0",
                "csrw mscratch, zero",
                "li t0, 0x80",          // mie.MTIE
                "csrw mie, t0",
                "li t0, 2",             // TM: U-mode pode ler rdtime
                "csrw mcounteren, t0",
                "csrc mstatus, 0x8",    // MIE=0: kernel Rust nunca e preemptido
                out("t0") _,
            );
            // N6: scounteren.so existe em implementacoes COM S-mode (misa.S,
            // bit 18). Num nucleo M/U puro o csrw scounteren e instrucao ilegal
            // em M-mode -> fatal. So escreve se misa.S == 1 (QEMU virt tem).
            let misa: usize;
            core::arch::asm!("csrr {}, misa", out(reg) misa);
            if misa & (1 << 18) != 0 {
                core::arch::asm!("li t0, 2", "csrw scounteren, t0", out("t0") _);
            }
            // Anti-loop de boot: mtimecmp reseta em 0 e mtime >= 0 -> MTIP
            // ficaria grudado; desarma antes de qualquer coisa.
            core::ptr::write_volatile(MTIMECMP.add(1), u32::MAX);
            core::ptr::write_volatile(MTIMECMP, u32::MAX);
        }
    }

    fn context_switch_to(tcb: &TaskControlBlock) -> ! {
        unsafe { _arch_switch_to(tcb as *const TaskControlBlock as usize) }
    }

    /// Move a posse PMP de um bloco. Retorna false (sem tocar em nada) se a
    /// tarefa destino nao tem slot livre — nada de posse "sem PMP".
    fn set_ipc_block_owner(block_id: usize, owner: Option<usize>) -> bool {
        let nap = BLOCK_NAPOT[block_id];
        if let Some(t) = owner {
            // destino precisa de slot livre ANTES de qualquer mutacao (M2)
            let free = kernel::with_tcb(t, |tc| (4..PMP_ENTRIES).any(|s| tc.arch.addr[s] == 0));
            if !free {
                return false;
            }
        }
        for i in 0..MAX_TASKS {
            kernel::with_tcb(i, |tc| {
                for s in 4..PMP_ENTRIES {
                    if tc.arch.addr[s] == nap {
                        tc.arch.clear(s);
                    }
                }
            });
        }
        if let Some(t) = owner {
            return kernel::with_tcb(t, |tc| {
                for s in 4..PMP_ENTRIES {
                    if tc.arch.addr[s] == 0 {
                        tc.arch.put(s, nap, PMP_R | PMP_W);
                        return true;
                    }
                }
                false
            });
        }
        true
    }

    fn ack_and_mask_irq(irq: u8) {
        unsafe {
            if irq == IRQ_MTI {
                // ANTI-TEMPESTADE: mtimecmp = u64::MAX ANTES de acordar o
                // driver; read-back garante que o disarm chegou ao CLINT.
                core::ptr::write_volatile(MTIMECMP.add(1), u32::MAX);
                core::ptr::write_volatile(MTIMECMP, u32::MAX);
                while core::ptr::read_volatile(MTIMECMP) != u32::MAX {}
            } else if irq == IRQ_MEI {
                // PLIC (contexto 0 = hart0 M-mode): claim -> mascara a fonte
                // -> complete. Caminho nao exercitado na demo (so MTI).
                let claim = (PLIC + 0x20_0004) as *mut u32;
                let en = (PLIC + 0x2000) as *mut u32;
                let id = core::ptr::read_volatile(claim);
                if id < 32 {
                    core::ptr::write_volatile(en, core::ptr::read_volatile(en) & !(1 << id));
                }
                core::ptr::write_volatile(claim, id); // complete = mesma porta do claim
            }
        }
    }

    fn wait_for_interrupt() {
        unsafe { core::arch::asm!("wfi") }
    }

    fn pending_irq() -> Option<u8> {
        let (mip, mie): (usize, usize);
        unsafe {
            core::arch::asm!(
                "csrr {0}, mip",
                "csrr {1}, mie",
                out(reg) mip,
                out(reg) mie,
                options(nomem, nostack),
            );
        }
        let pend = mip & mie;
        if pend == 0 { None } else { Some(pend.trailing_zeros() as u8) }
    }

    /// `ok=false` => FINISHER_FAIL (exit code != 0 no QEMU): CI enxerga pânico.
    fn shutdown(ok: bool) -> ! {
        let code = if ok { 0x5555 } else { (1 << 16) | 0x3333 };
        unsafe { core::ptr::write_volatile(SIFIVE_TEST, code) };
        loop {}
    }
}
