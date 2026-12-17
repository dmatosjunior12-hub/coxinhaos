/* CoxinhaOS — QEMU virt (RV32), RAM em 0x80000000.
 *
 * Single-ELF partitioning: kernel e as 3 tarefas vivem no MESMO binario,
 * separados por particoes alinhadas em potencia de 2 (NAPOT-ready):
 *
 *   0x80000000  .text/.rodata/.data/.bss    kernel M-mode (~60 KiB)
 *   0x8000F000  .kernel_stack  4 KiB        pilha global unica do M-mode
 *   0x80010000  .task_timer.text   4 KiB   RX   driver de timer (CLINT MMIO)
 *   0x80011000  .task_timer.data   4 KiB   RW
 *   0x80012000  .task_timer.stack  4 KiB   RW
 *   0x80013000  .task_uart.text    4 KiB   RX   driver de UART (UART0 MMIO)
 *   0x80014000  .task_uart.data    4 KiB   RW
 *   0x80015000  .task_uart.stack   4 KiB   RW
 *   0x80016000  .task_app.text     4 KiB   RX   app cliente
 *   0x80017000  .task_app.data     4 KiB   RW
 *   0x80018000  .task_app.stack    4 KiB   RW
 *   0x80020000  .ipc_pool          4 KiB   = 16 blocos NAPOT de 256 B (zero-copy)
 *
 * Os enderecos espelham as consts de src/main.rs; os ASSERTs abaixo pegam
 * qualquer drift em tempo de link.
 */

OUTPUT_ARCH(riscv)
ENTRY(_start)

MEMORY
{
    RAM (rwx) : ORIGIN = 0x80000000, LENGTH = 16M
}

SECTIONS
{
    /* ---------- kernel (0x80000000..0x8000F000) ---------- */
    .text 0x80000000 :
    {
        KEEP(*(.text.entry))
        KEEP(*(.text.trap))
        *(.text .text.*)
    } > RAM

    .rodata : ALIGN(8)
    {
        *(.rodata .rodata.* .srodata .srodata.*)
    } > RAM

    .data : ALIGN(4)
    {
        *(.data .data.* .sdata .sdata.*)
        *(.got .got.* .data.rel.ro .data.rel.ro.*)
    } > RAM

    .bss (NOLOAD) : ALIGN(4)
    {
        __bss_start = .;
        *(.bss .bss.* .sbss .sbss.* COMMON)
        . = ALIGN(4);
        __bss_end = .;
    } > RAM

    _kernel_end = .;
    ASSERT(_kernel_end <= 0x8000F000, "janela do kernel (0x80000000..0x8000F000) estourou")

    /* ---------- pilha global unica do M-mode: 4 KiB ---------- */
    .kernel_stack 0x8000F000 (NOLOAD) :
    {
        _kernel_stack_bottom = .;
        . = . + 0x1000;
        _kernel_stack_top = .;
    } > RAM
    ASSERT(_kernel_stack_top == 0x80010000, "kernel_stack deve terminar em 0x80010000")

    /* ---------- Task 0: driver de timer ---------- */
    .task_timer.text 0x80010000 : { KEEP(*(.task_timer.text*)) } > RAM
    ASSERT(SIZEOF(.task_timer.text) <= 4096, ".task_timer.text > 4 KiB")
    .task_timer.data 0x80011000 : { KEEP(*(.task_timer.data*)) } > RAM
    ASSERT(SIZEOF(.task_timer.data) <= 4096, ".task_timer.data > 4 KiB")
    .task_timer.stack 0x80012000 (NOLOAD) : { . = . + 4096; } > RAM

    /* ---------- Task 1: driver de UART ---------- */
    .task_uart.text 0x80013000 : { KEEP(*(.task_uart.text*)) } > RAM
    ASSERT(SIZEOF(.task_uart.text) <= 4096, ".task_uart.text > 4 KiB")
    .task_uart.data 0x80014000 : { KEEP(*(.task_uart.data*)) } > RAM
    ASSERT(SIZEOF(.task_uart.data) <= 4096, ".task_uart.data > 4 KiB")
    .task_uart.stack 0x80015000 (NOLOAD) : { . = . + 4096; } > RAM

    /* ---------- Task 2: app cliente ---------- */
    .task_app.text 0x80016000 : { KEEP(*(.task_app.text*)) } > RAM
    ASSERT(SIZEOF(.task_app.text) <= 4096, ".task_app.text > 4 KiB")
    .task_app.data 0x80017000 : { KEEP(*(.task_app.data*)) } > RAM
    ASSERT(SIZEOF(.task_app.data) <= 4096, ".task_app.data > 4 KiB")
    .task_app.stack 0x80018000 (NOLOAD) : { . = . + 4096; } > RAM

    /* ---------- Task 3: teste de preempcao (t0 vivo sob MTIP) ---------- */
    .task_test.text 0x80019000 : { KEEP(*(.task_test.text*)) } > RAM
    ASSERT(SIZEOF(.task_test.text) <= 4096, ".task_test.text > 4 KiB")
    .task_test.data 0x8001A000 : { KEEP(*(.task_test.data*)) } > RAM
    ASSERT(SIZEOF(.task_test.data) <= 4096, ".task_test.data > 4 KiB")
    .task_test.stack 0x8001B000 (NOLOAD) : { . = . + 4096; } > RAM

    /* ---------- Estagio 1: supervisor + worker + pool de pilhas ---------- */
    .task_sup.text 0x8001C000 : { KEEP(*(.task_sup.text*)) } > RAM
    ASSERT(SIZEOF(.task_sup.text) <= 4096, ".task_sup.text > 4 KiB")
    .task_sup.data 0x8001D000 : { KEEP(*(.task_sup.data*)) } > RAM
    ASSERT(SIZEOF(.task_sup.data) <= 4096, ".task_sup.data > 4 KiB")
    .task_sup.stack 0x8001E000 (NOLOAD) : { . = . + 4096; } > RAM
    .task_worker.text 0x8001F000 : { KEEP(*(.task_worker.text*)) } > RAM
    ASSERT(SIZEOF(.task_worker.text) <= 4096, ".task_worker.text > 4 KiB")
    /* 16 pilhas de 4 KiB, uma por id: slot 0 = id 0 .. slot 15 = id 15 */
    .task_stacks 0x80020000 (NOLOAD) : { . = . + 0x10000; } > RAM
    ASSERT(SIZEOF(.task_stacks) == 0x10000, ".task_stacks precisa ter 64 KiB")

    /* ---------- .ipc_pool: 16 blocos alinhados de 256 B ---------- */
    .ipc_pool 0x80030000 (NOLOAD) : { . = . + 4096; } > RAM
    ASSERT(SIZEOF(.ipc_pool) == 4096, ".ipc_pool precisa ter exatamente 4 KiB")

    /* as tarefas precisam cair nas SUAS particoes de codigo */
    ASSERT(task_timer >= 0x80010000 && task_timer < 0x80011000, "task_timer fora da particao")
    ASSERT(task_uart  >= 0x80013000 && task_uart  < 0x80014000, "task_uart fora da particao")
    ASSERT(task_app   >= 0x80016000 && task_app   < 0x80017000, "task_app fora da particao")
    ASSERT(task_test  >= 0x80019000 && task_test  < 0x8001A000, "task_test fora da particao")
    /* B6: TODA secao de tarefa precisa caber na SUA pagina (nada de vazar
       para a pagina da vizinha por falta de posicao explicita). */
    ASSERT(ADDR(.task_timer.text) == 0x80010000 && ADDR(.task_uart.text) == 0x80013000, "enderecos de .task_*.text mudaram")
    ASSERT(ADDR(.task_app.text) == 0x80016000 && ADDR(.task_test.text) == 0x80019000, "enderecos de .task_*.text mudaram")
    ASSERT(ADDR(.task_sup.text) == 0x8001C000 && ADDR(.task_worker.text) == 0x8001F000, "enderecos do Estagio 1 mudaram")
    ASSERT(ADDR(.task_stacks) == 0x80020000 && ADDR(.ipc_pool) == 0x80030000, "pool de pilhas/ipc_pool mudaram")

    /DISCARD/ : { *(.eh_frame .eh_frame.*) *(.comment) *(.riscv.attributes) }
}
