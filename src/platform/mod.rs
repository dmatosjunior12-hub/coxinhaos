//! Fronteira de plataforma: hardware específico do sistema-alvo.
//!
//! A arquitetura fornece trap, troca de contexto e PMP/MPU. A plataforma
//! fornece boot do hardware, reconhecimento/mascaramento de IRQ e shutdown.

pub trait Platform {
    /// Prepara o hardware da plataforma antes de iniciar as tarefas.
    fn init();

    /// Desarma/mascara a fonte no hardware antes de acordar o driver.
    fn ack_and_mask_irq(irq_id: u8);

    /// `ok=true` => FINISHER_PASS; `ok=false` => falha da plataforma.
    fn shutdown(ok: bool) -> !;
}

pub mod qemu_virt;

/// Plataforma atualmente selecionada pelo binário de referência.
pub type CurrentPlatform = qemu_virt::QemuVirt;
