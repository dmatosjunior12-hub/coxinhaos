//! CoxinhaOS — fronteira de portabilidade.
//!
//! Nada aqui contém `asm!` nem acesso a CSR: só o contrato que cada
//! arquitetura (RISC-V 32, Cortex-M, Xtensa…) precisa cumprir. Tudo o que é
//! específico de CPU mora em `riscv32.rs`.
//!
//! ## ABI Zero-Translation (sem `struct Message`)
//!
//! `sys_ipc` fala direto pelos registradores salvos no `TrapFrame`:
//!
//! ```text
//! entrada:  a0 = (flags << 8) | destino       a5 = bloco zero-copy (0..15 | 0xFF)
//!           a1..a4 = 4 palavras de payload
//! saída:    a0 = (remetente << 8) | status    a5 = bloco zero-copy recebido
//!           a1..a4 = payload recebido
//! ```

use crate::kernel::TaskControlBlock;

pub const A0: usize = 10;
pub const A1: usize = 11;
pub const A2: usize = 12;
pub const A3: usize = 13;
pub const A4: usize = 14;
pub const A5: usize = 15;
pub const SP: usize = 2;

/// Bits de permissão PMP/MPU (R/W/X).
pub const PMP_R: u8 = 0b001;
pub const PMP_W: u8 = 0b010;
pub const PMP_X: u8 = 0b100;
/// Campo A (bits 3-4) = NAPOT.
const PMP_NAPOT: u8 = 0b11 << 3;

/// 8 entradas por tarefa: 0=texto RX, 1=dados RW, 2=pilha RW, 3=MMIO RW,
/// 4..7 = blocos IPC zero-copy (posse móvel). Sobram 8 entradas de hardware.
pub const PMP_ENTRIES: usize = 8;

/// Instantâneo de registradores de uma tarefa. Vive DENTRO do TCB ativo:
/// não existe pilha privilegiada por tarefa.
///
/// `regs[i]` = registrador `x_i` (inclui `regs[2]` = sp do usuário) e
/// `pc` = `mepc`. Layout `#[repr(C)]` casado com o `_trap_vector`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct TrapFrame {
    pub regs: [usize; 32],
    pub pc: usize,
}

impl TrapFrame {
    pub const NEW: Self = Self { regs: [0; 32], pc: 0 };
}

/// Configuração PMP/MPU pré-assada em tempo de compilação (`const fn`).
///
/// Cada TCB carrega a sua; na troca de contexto o kernel apenas despeja
/// `addr[]`/`cfg[]` nos CSRs — zero cálculo NAPOT em runtime.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ArchPmpConfig {
    /// Valores NAPOT já codificados para pmpaddr0..7.
    pub addr: [u32; PMP_ENTRIES],
    /// pmpcfg0 (entradas 0..3) e pmpcfg1 (entradas 4..7), RV32.
    pub cfg: [u32; 2],
}

impl ArchPmpConfig {
    pub const EMPTY: Self = Self { addr: [0; PMP_ENTRIES], cfg: [0; 2] };

    /// Codificação NAPOT validada em COMPILE-TIME. Região torta (tamanho não
    /// potência de 2, base desalinhada) quebra o build aqui, não o silício.
    pub const fn napot(base: usize, size: usize) -> u32 {
        assert!(size >= 8, "NAPOT: tamanho minimo 8 bytes");
        assert!(size.is_power_of_two(), "NAPOT: tamanho deve ser potencia de 2");
        assert!(base & (size - 1) == 0, "NAPOT: base deve estar alinhada ao tamanho");
        ((base as u32) >> 2) | (((size as u32) >> 3) - 1)
    }

    /// Configura a entrada `idx` como NAPOT com permissões `perm`.
    pub const fn region(mut self, idx: usize, base: usize, size: usize, perm: u8) -> Self {
        assert!(idx < PMP_ENTRIES, "PMP: indice fora das 8 entradas");
        self.put(idx, Self::napot(base, size), perm);
        self
    }

    /// Escrita crua de uma entrada (usada também na posse de blocos IPC).
    pub const fn put(&mut self, idx: usize, addr: u32, perm: u8) {
        self.addr[idx] = addr;
        let shift = (idx & 3) * 8;
        let byte = ((PMP_NAPOT | (perm & 0b111)) as u32) << shift;
        let w = idx >> 2;
        self.cfg[w] = (self.cfg[w] & !(0xFF << shift)) | byte;
    }

    /// Desliga a entrada (A=OFF): a região deixa de casar em U-mode.
    pub const fn clear(&mut self, idx: usize) {
        self.addr[idx] = 0;
        let shift = (idx & 3) * 8;
        let w = idx >> 2;
        self.cfg[w] &= !(0xFF << shift);
    }
}

/// Contrato mínimo de uma arquitetura. Nada além disso vaza para o kernel.
pub trait Architecture {
    /// Vetor de traps (`mtvec`), `mie` e estado privilegiado de boot.
    fn init_cpu();

    /// Instala o PMP/MPU pré-assado, restaura o `TrapFrame` e executa
    /// `mret` para User Mode. Nunca retorna.
    fn context_switch_to(tcb: &TaskControlBlock) -> !;

    /// Transfere a permissão PMP/MPU de um bloco alinhado de 256 B do
    /// `.ipc_pool` entre tarefas (`None` = revogado de todos). Devolve false
    /// se a tarefa destino não tem slot livre — o chamador não deve mudar
    /// a tabela de posse nesse caso.
    fn set_ipc_block_owner(block_id: usize, owner: Option<usize>) -> bool;

    /// Desarma/mascara a fonte da interrupção NO HARDWARE antes de acordar
    /// o driver (anti-tempestade de IRQs).
    fn ack_and_mask_irq(irq_id: u8);

    /// `wfi` em M-mode (o scheduler dorme aqui quando não há tarefa pronta).
    fn wait_for_interrupt();

    /// Há interrupção pendente e habilitada? (`mip & mie`; o kernel roda
    /// com MIE=0 e faz poll, então IRQ nunca pega código Rust de surpresa.)
    fn pending_irq() -> Option<u8>;

    /// Desliga a plataforma: `ok=true` => FINISHER_PASS (exit 0),
    /// `ok=false` => FINISHER_FAIL (exit != 0, pânico do kernel).
    fn shutdown(ok: bool) -> !;
}

pub mod riscv32;
