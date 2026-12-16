# docs/SERVIDORES.md — Camada de servidores U-mode do CoxinhaOS

> Versão alinhada a `docs/ARQUITETURA.md` (v0.3). Descreve os servidores em **U-mode**
> (cola fina por IPC + peça externa) e a regra I9 de isolamento dos componentes externos.

---

## 1. Propósito

O kernel do CoxinhaOS (M-mode) expõe **uma única syscall** (`sys_ipc`: `SEND` / `RECV` /
`WAIT_IRQ`) e nenhum acesso privilegiado a periféricos. Toda funcionalidade de bordo que
não seja escalonamento/trap/PMP vive como **servidor U-mode**: uma tarefa isolada por PMP
NAPOT que fala só por `sys_ipc` e delega o trabalho pesado a uma **peça externa**
(biblioteca/driver de terceiros) empacotada ao lado.

Cada servidor = **cola IPC fina** (protocolo de mensagens sobre `sys_ipc`) + **peça
externa** (LVGL, LittleFS, FatFs, lwIP, QuickJS, Duktape, rádio, …). A cola roda em
U-mode; a peça externa também fica em U-mode, nunca no kernel.

---

## 2. Regra I9 (reforçada)

> **I9 — Componente externo fica em U-mode (crates/servers/* ou crates/extra/*), nunca em
> crates/kernel/arch. Só o hal-peripherals acessa MMIO de dispositivo.**

Consequências diretas:

| O que | Onde pode viver | Pode tocar MMIO? |
|---|---|---|
| Kernel + arquitetura | `crates/kernel/`, `crates/arch/` (hoje `src/kernel`, `src/arch`) | **Não** — kernel não tem janela PMP de MMIO em U-mode |
| Cola IPC de cada servidor | `crates/servers/*` | **Não** |
| Peça externa de cada servidor | `crates/extra/*` | **Não** |
| `hal-peripherals` | `crates/servers/hal-peripherals` | **Sim** — único com janela PMP de dispositivo concedida |

Nenhum servidor (e nenhuma peça externa) importa nada de `crates/kernel` ou `crates/arch`.
O inverso também vale: o kernel não importa nenhum componente externo. Se um servidor
precisa de um periférico, pede ao `hal-peripherals` por IPC — nunca faz `read_volatile`/
`write_volatile` em endereço de dispositivo por conta própria.

---

## 3. Modelo de base (de ARQUITETURA.md)

Mecanismo que todo servidor reusa, sem reimplementar:

* **Isolamento**: cada servidor é uma tarefa U-mode com PMP NAPOT pré-assado (texto RX,
  dados RW, pilha RW; opcional MMIO RW só para `hal-peripherals`). Nenhuma entrada PMP
  cobre a RAM do kernel (`0x80000000..0x80010000`) em U-mode.
* **Única syscall**: `sys_ipc(a0=(flags<<8)\|destino, a1..a4=payload, a5=bloco)`.
  `flags`: `SEND=1`, `RECV=2`, `WAIT_IRQ=4`. Status: `OK=0`, `DEAD=1`, `BAD=2`,
  `BUSY=3`, `DENIED=4`.
* **Zero-copy**: 16 blocos NAPOT de 256 B em `.ipc_pool`; a posse do bloco viaja com o
  `SEND` e volta no `ack`/`RECV`. Um bloco tem no máximo um dono vivo.
* **Capacidades estáticas**: `SEND_MASK[t]` (quem `t` pode endereçar) e
  `IRQ_MASK[t]` (quais IRQs `t` pode esperar). Sem bit → `ST_DENIED`, sem tocar estado.
* **Fault isolado**: violação de PMP mata só a tarefa culpada (`handle_task_fault`),
  libera seus blocos e acorda quem esperava reply com `ST_DEAD`. O restante segue vivo.

---

## 4. Servidores U-mode

### 4.1 hal-peripherals (UART/GPIO/SPI/I2C)

Único servidor com direito a tocar MMIO de dispositivo. Recebe uma janela PMP de
dispositivo concedida (grant PMP) no boot e expõe, por IPC, operações genéricas de
periférico:

* **UART**: `putc`/`puts` polled (igual ao console do kernel e à task 1 da demo), leitura
  de linha.
* **GPIO**: leitura/escrita de pino, direção, pull.
* **SPI**: transferência `tx/rx` com chip-select.
* **I2C**: `read`/`write` de escravo, endereço de 7 ou 10 bits.

Todo outro servidor que precise de hardware (lvgl flush/indev, net rádio, …) fala com o
`hal-peripherals` por `sys_ipc` — nunca acessa registrador de dispositivo diretamente.

### 4.2 vfs (cola IPC ↔ LittleFS / FatFs)

Cola fina sobre um sistema de arquivos externo (LittleFS para Flash/NOR, FatFs para
SD/cartão). Expõe por IPC: `open`, `read`, `write`, `close`, `stat`, `unlink`,
`mkdir`, `readdir`. Os dados do arquivo trafegam em blocos zero-copy (256 B) para não
copiar buffers entre servidor e cliente. O vfs nunca toca disco diretamente: chama a
peça externa (LittleFS/FatFs em `crates/extra/`) e traduz erros para status de IPC.

### 4.3 lvgl (cola IPC ↔ LVGL; flush/indev via hal-peripherals)

Cola fina sobre a biblioteca gráfica LVGL (`crates/extra/lvgl`). Recebe comandos de
UI por IPC (`set`, `label`, `btn`, `slider`, `tela`, `invalidate`) e traduz em chamadas
da API LVGL. Dois pontos saem do lvgl e vão pelo `hal-peripherals`:

* **flush**: envia o frame renderizado para o display (SPI/I2C) — via hal-peripherals,
  nunca MMIO direto no lvgl.
* **indev**: leitura de toque/botão/encoder (GPIO/I2C) — via hal-peripherals.

O lvgl mantém o display buffer e a árvore de objetos; a cola só espelha estado para
fora e traz eventos de entrada para dentro.

### 4.4 js-runtime (cola IPC ↔ QuickJS / Duktape + APIs KryonOS/Bruce)

Cola fina sobre um runtime JavaScript (QuickJS ou Duktape, em `crates/extra/`). Expõe
por IPC: `exec(src)`, `eval(expr)`, `call(fn, args)`. O runtime roda em U-mode e expõe
ao JS as **APIs KryonOS/Bruce** (abstrações de filesystem, rede, timer, UI) que, por
baixo, são implementadas como chamadas de IPC para os servidores correspondentes
(vfs, net, timer, lvgl). O js-runtime não acessa hardware nem MMIO.

### 4.5 net (cola IPC ↔ lwIP + rádio) — Estágio 7

Cola fina sobre a pilha lwIP mais o driver de rádio. Expõe por IPC: `socket`,
`bind`, `connect`, `send`, `recv`, `close`, `scan`, `associate`. O tráfego de pacotes
vai pelo rádio via `hal-peripherals` (SPI/I2C/UART do módulo RF). Só entra no build no
**Estágio 7**; antes disso não existe no binário.

### 4.6 store-client (cliente HTTP dos catálogos existentes) — Estágio 7

Cliente HTTP leve que consome os catálogos existentes do projeto. Expõe por IPC:
`get(url)`, `post(url, body)`, `download(url, path)`. Reusa o servidor `net` (Estágio 7)
para a camada de transporte e o `vfs` para gravar downloads no filesystem. Só entra no
build no **Estágio 7**.

---

## 5. Tabela resumo

| Servidor | Cola IPC | Peça externa | MMIO? | Localização | Estágio |
|---|---|---|---|---|---|
| `hal-peripherals` | sys_ipc (UART/GPIO/SPI/I2C) | registros do SoC (janela PMP) | **Sim** (único) | `crates/servers/hal-peripherals` | base |
| `vfs` | sys_ipc (fs ops) | LittleFS / FatFs | Não | `crates/servers/vfs` + `crates/extra/*` | base |
| `lvgl` | sys_ipc (UI) | LVGL | Não (flush/indev via hal) | `crates/servers/lvgl` + `crates/extra/lvgl` | base |
| `js-runtime` | sys_ipc (JS) | QuickJS / Duktape | Não | `crates/servers/js-runtime` + `crates/extra/*` | base |
| `net` | sys_ipc (sockets) | lwIP + rádio | Não (rádio via hal) | `crates/servers/net` + `crates/extra/lwIP` | 7 |
| `store-client` | sys_ipc (HTTP) | — (usa net + vfs) | Não | `crates/servers/store-client` | 7 |

---

## 6. Limites e armadilhas (relacionados à I9)

1. **MMIO só no hal-peripherals.** Qualquer outro servidor que tente `read_volatile`/
   `write_volatile` em endereço de dispositivo quebra a regra I9 e perde a janela PMP
   (entrada 3 = MMIO só existe no PMP do hal-peripherals). Violação de PMP → fault →
   tarefa morta, isolada.
2. **Nada de externo no kernel.** `crates/kernel` e `crates/arch` não importam LVGL,
   lwIP, LittleFS, QuickJS, Duktape, rádio, nada. O kernel conhece apenas `sys_ipc`,
   PMP NAPOT, capacidades e blocos zero-copy.
3. **Posse de bloco.** Um servidor que recebe um bloco zero-copy (`a5`) é o dono até
   devolvê-lo no ack/`RECV`. Nunca repasse um bloco que não possui → `ST_BAD`.
4. **Capacidades estáticas.** Antes de um servidor enviar para outro, precisa existir
   `grant_send(origem, destino)` (e `grant_irq` para quem espera IRQ), caso contrário
   `ST_DENIED` sem efeito colateral.
5. **Estágio 7 é opt-in.** `net` e `store-client` são compilados somente no Estágio 7;
   não referencie símbolos deles nos servidores de base.

---

## 7. Relação com a demo atual (v0.3)

A demo já roda em U-mode com 4 tarefas isoladas por PMP e uma única syscall (`sys_ipc`).
Os drivers de timer (CLINT) e UART (UART0) são os **antes de fato** do `hal-peripherals`:
MMIO direto em U-mode com janela PMP concedida (task 0 → CLINT `0x02000000`, task 1 →
UART0 `0x10000000`), e a task 2 (app) sem MMIO — exatamente o modelo que a regra I9
generaliza para todos os servidores futuros.
