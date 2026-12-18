//! CoxinhaOS — interface única de comunicação (`sys_ipc`).
//!
//! Define, em um único lugar, as constantes da syscall única: flags, estados
//! de retorno, geometria do pool zero-copy e endereço do pool. Todas as
//! camadas (kernel, arquitetura, plataforma, BSP) leem daqui.
//!
//! Não há `struct Message`: a passagem é por registradores (`a0..a5`), direto
//! do `TrapFrame` — ABI zero-translation.

#![no_std]

/// Flags de `a0` (alto byte) — `SEND=1`, `RECV=2`, tarefas, relógio, sono, estatística.
pub const FLAG_SEND: usize = 1;
pub const FLAG_RECV: usize = 2;
pub const FLAG_TASK_CREATE: usize = 8;
pub const FLAG_TASK_EXIT: usize = 16;
pub const FLAG_TASK_KILL: usize = 32;
pub const FLAG_TASK_YIELD: usize = 64;
pub const FLAG_CLOCK: usize = 128;
pub const FLAG_SLEEP: usize = 256;
pub const FLAG_STAT: usize = 512;

/// Status de retorno (baixo byte de `a0`).
pub const ST_OK: usize = 0;
pub const ST_DEAD: usize = 1;
pub const ST_BAD: usize = 2;
pub const ST_BUSY: usize = 3;
pub const ST_DENIED: usize = 4;

/// Pool zero-copy: endereço base e geometria dos blocos (NAPOT, 256 B cada).
pub const IPC_POOL: usize = 0x8003_0000;
pub const IPC_BLOCK_SIZE: usize = 256;
pub const IPC_BLOCKS: usize = 16;

/// Nenhum bloco envolvido na chamada.
pub const NO_BLOCK: u8 = 0xFF;
/// Sem dono de bloco.
pub const NO_OWNER: u8 = 0xFF;
/// RECV de qualquer remetente.
pub const ANY: u8 = 0xFF;

/// Marca de "caixa de entrada cheia" devolvida em `a3`.
pub const MBOX_TAG: usize = 0x4D42;

/*
ABI de `sys_ipc` (zero-translation, por registradores):

    entrada:  a0 = (flags << 8) | destino     a5 = bloco (0..15 | 0xFF = nenhum)
              a1..a4 = 4 palavras de payload
    saída:    a0 = (remetente << 8) | status  a5 = bloco recebido
              a1..a4 = payload recebido

    flags: SEND=1 RECV=2 TASK_CREATE=8 TASK_EXIT=16 TASK_KILL=32 TASK_YIELD=64
           CLOCK=128 SLEEP=256 STAT=512
    status: OK=0 DEAD=1 BAD=2 BUSY=3 DENIED=4
*/
