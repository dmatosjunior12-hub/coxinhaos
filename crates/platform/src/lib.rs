//! Fronteira de plataforma: hardware específico do sistema-alvo.
//!
//! A arquitetura fornece trap, troca de contexto e PMP/MPU. A plataforma
//! fornece boot do hardware, reconhecimento/mascaramento de IRQ e shutdown.

#![no_std]

pub trait Platform {
    /// Prepara o hardware da plataforma antes de iniciar as tarefas.
    fn init();

    /// Desarma/mascara a fonte no hardware antes de acordar o driver.
    fn ack_and_mask_irq(irq_id: u8);

    /// `ok=true` => FINISHER_PASS; `ok=false` => falha da plataforma.
    fn shutdown(ok: bool) -> !;

    /// Lê o contador de tempo (CLINT mtime, 64 bits em RV32). Monotônico.
    fn now() -> u64;

    /// Arma o comparador do timer para disparar em `deadline` (ticks).
    fn arm_at(deadline: u64);

    /// IRQ do timer da plataforma (MTI no QEMU virt).
    fn timer_irq() -> u8;

    /// Ticks por milissegundo do contador de hardware.
    const TICKS_PER_MS: u32;
}
