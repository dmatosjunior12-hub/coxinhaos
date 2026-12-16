# CoxinhaOS — COMPONENTES (tabela de adoção)

Camada | Componente | Licença | Onde roda | Estágio | Papel
---|---|---|---|---|---
RTOS / API | FreeRTOS API (reimplementacao nossa, sem copiar codigo da FreeRTOS) | MIT | crates/freertos-shim (U-mode) | 2–3 | apps C existentes compilam contra a shim; mapeia `xTaskCreate`/`xQueueSend`/`vTaskDelay` etc. sobre `sys_ipc`
Armazenamento | LittleFS | BSD-2-clause | crates/servers/littlefs (U-mode) | 3 | sistema de arquivos em flash emulado sobre bloco do `.ipc_pool`/servidor de bloco
Armazenamento | FatFs | BSD-style | crates/servers/fatfs (U-mode) | 4 | leitura/escrita FAT em imagens de disco virtuais (servidor U-mode)
UI/Grafica | LVGL | MIT | crates/servers/lvgl (U-mode) | 5 | renderer de interface em U-mode, acessa display via servidor de framebuffer
Scripting | QuickJS | MIT | crates/servers/quickjs (U-mode) | 5 | interpretor JS isolado em U-mode, sem acesso direto a hardware
Scripting | Duktape | MIT | crates/servers/duktape (U-mode) | 5 | alternativa leve a QuickJS para embarcacao restrita
Rede | lwIP | BSD | crates/servers/lwip (U-mode) | 6 | pilha TCP/IP em U-mode sobre servidor de ethernet virtual

## Regra I9 (inviolavel)

Componente externo roda **sempre em U-mode**: `crates/servers/*` ou `crates/extra/*`, **nunca no kernel** (`src/kernel/*` nem `src/arch/*`). O kernel expõe apenas `sys_ipc` + PMP NAPOT; servidores U-mode pedem memoria/blocos via `sys_ipc` e drivers de dispositivo acessam MMIO direto pelas suas regioes PMP estaticas.

## Notas de estagio

- Estágio 2–3: `freertos-shim` permite portar apps C existentes (FreeRTOS) sem reescrever; a reimplementacao nossa evita copiar codigo da FreeRTOS (licenca limpa, sem derivada GPL).
- Estágio 3: LittleFS e FatFs vivem em servidores U-mode; o kernel nao conhece sistema de arquivos.
- Estágio 5: LVGL/QuickJS/Duktape sao servidores U-mode pesados; exigem servidor de framebuffer e alocacao de bloco maior que 256 B (ampliacao do `.ipc_pool` ou shm dedicado).
- Estágio 6: lwIP em U-mode; placa de rede virtual via QEMU `virtio-net` ou equivalente, driver de servidor, nunca no kernel.
