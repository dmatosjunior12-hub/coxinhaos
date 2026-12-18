//! CoxinhaOS — fronteira de portabilidade (interface de arquitetura).
//!
//! Define os tipos compartilhados por núcleo e backend de CPU:
//! `TrapFrame`, `ArchPmpConfig` (NAPOT em `const fn`), `TaskControlBlock`,
//! `Op`, `State` e o `trait Architecture`. Nenhum `asm!` nem CSR aqui: todo
//! acesso privilegiado fica no backend concreto (`crates/arch-riscv`).

#![no_std]

use core::mem::{offset_of, size_of};

/// Índices de registrador (ABI RISC-V, usados pelo kernel para indexar `regs`).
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

/// Continuação de 1 byte: o que a tarefa está esperando.
#[derive(Clone, Copy, PartialEq)]
pub enum Op { None, RecvReply(u8), Sleep(u8) }

/// Estado de uma tarefa.
#[derive(Clone, Copy, PartialEq)]
pub enum State { Free, Ready, Blocked, Faulted, Dead }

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

/// TCB. Layout `#[repr(C)]` casado com o asm: `tf` em 0 (mscratch aponta
/// para cá em U-mode) e `arch` em 132 (`pmpaddr0..7` em 132..164,
/// `pmpcfg0/1` em 164/168).
#[repr(C)]
pub struct TaskControlBlock {
    pub tf: TrapFrame,
    pub arch: ArchPmpConfig,
    pub op: Op,
    pub state: State,
    pub mbox_valid: bool,
    pub mbox_from: u8,
    pub mbox_block: u8,
    pub mbox: [usize; 4],
}

impl TaskControlBlock {
    pub const fn new() -> Self {
        Self { tf: TrapFrame::NEW, arch: ArchPmpConfig::EMPTY, op: Op::None,
               state: State::Free, mbox_valid: false, mbox_from: 0, mbox_block: 0, mbox: [0; 4] }
    }
}

/// Layout do TCB e contrato com o asm: se alguém reordenar campos, o BUILD
/// quebra aqui em vez do silício.
const _: () = {
    assert!(offset_of!(TaskControlBlock, tf) == 0);
    assert!(offset_of!(TaskControlBlock, arch) == 132);
    assert!(offset_of!(TrapFrame, pc) == 128);
    assert!(size_of::<ArchPmpConfig>() == 40);
};

/// Contrato mínimo de uma arquitetura. Nada além disso vaza para o kernel.
pub trait Architecture {
    /// Vetor de traps (`mtvec`), `mie` e estado privilegiado de boot.
    fn init_cpu();

    /// Instala o PMP/MPU pré-assado, restaura o `TrapFrame` e executa
    /// `mret` para User Mode. Nunca retorna.
    fn context_switch_to(tcb: &TaskControlBlock) -> !;

    /// Transfere a permissão PMP/MPU de um bloco alinhado de 256 B do
    /// `.ipc_pool` entre tarefas (`None` = revogado de todos). `tcbs` é a
    /// tabela de TCBs do kernel (a posse é movida entre as entradas 4..7).
    /// Devolve false se a tarefa destino não tem slot livre — o chamador não
    /// muda a tabela de posse nesse caso.
    fn set_ipc_block_owner(tcbs: &mut [TaskControlBlock], block_id: usize, owner: Option<usize>) -> bool;

    /// `wfi` em M-mode (o scheduler dorme aqui quando não há tarefa pronta).
    fn wait_for_interrupt();

    /// Há interrupção pendente e habilitada? (`mip & mie`; o kernel roda com
    /// `MIE=0` e faz poll, então IRQ nunca pega código Rust de surpresa.)
    fn pending_irq() -> Option<u8>;
}
