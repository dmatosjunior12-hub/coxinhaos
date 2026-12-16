# CoxinhaOS — Ecossistemas de Apps (v0.1)

> CoxinhaOS **não cria** formato de app, loja própria nem launcher próprio. Adota ecossistemas existentes e usa os widgets/demos do próprio LVGL como launcher, com uma colagem mínima.

---

## 1. Princípio adotado

Cada ecossistema de apps traz seu próprio formato e seu próprio runtime; o CoxinhaOS expõe apenas os serviços de sistema (display, armazenamento, GPIO, teclado, diálogo, rede) por IPC sobre LVGL/VFS/HAL/net. Nenhum serviço de loja é implementado no CoxinhaOS.

---

## 2. Ecossistemas adotados

| Ecossistema | Formato | Runtime / loader | API de serviços | Licença / restrição |
|---|---|---|---|---|
| **KryonOS** | `app.json` + `main.js` | `js-runtime` lê `app.json`+`main.js` e mapeia janela/input para LVGL | janela/input via LVGL | — |
| **Bruce** | `.js` em `/BruceJS` | JS runtime do Bruce | `require("display"\|"storage"\|"gpio"\|"keyboard"\|"dialog")` → IPC para `lvgl/vfs/hal/net` | AGPL-3.0: só **interoperar**, nunca copiar código do Bruce |
| **Tactility** | `.elf` | loader ELF posição fixa (horizonte) | IPC do kernel | — |

### 2.1 KryonOS — `app.json` + `main.js`

Um app KryonOS é um par de arquivos:

* `app.json` — metadados do app (nome, ícone, dimensões da janela, permissões).
* `main.js` — lógica do app em JavaScript.

O `js-runtime` do CoxinhaOS lê `app.json` e `main.js`, cria a janela do app e mapeia eventos de entrada (teclado/touch) para LVGL. O CoxinhaOS não interpreta nem valida o conteúdo de `app.json` além do que o `js-runtime` exige.

### 2.2 Bruce — `.js` em `/BruceJS`

Apps Bruce são arquivos `.js` colocados em `/BruceJS`. O runtime expõe ao app os módulos via `require`:

* `display` → IPC para `lvgl`
* `storage` → IPC para `vfs`
* `gpio` → IPC para `hal`
* `keyboard` → IPC para `hal` (ou lvgl, conforme o dispositivo)
* `dialog` → IPC para lvgl

**Restrição de licença (AGPL-3.0):** o CoxinhaOS só **interopera** com Bruce. Não copia, não incorpora e não deriva código do Bruce. A interoperação se limita ao protocolo de `require(...)` → IPC acima.

### 2.3 Tactility — `.elf`, loader posição fixa

Apps Tactility são binários `.elf`. O horizonte do CoxinhaOS é um loader ELF de posição fixa que carrega o `.elf` na memória e inicia a execução. A comunicação com o sistema usa a única syscall do kernel (`sys_ipc`).

---

## 3. Launcher

O launcher do CoxinhaOS **é** o conjunto de widgets e demos do próprio LVGL, com uma colagem mínima que lista e inicia os apps disponíveis nos ecossistemas acima. Não se inventa formato de app, não se cria ícone de loja e não se constrói menu próprio além do que o LVGL já oferece.

---

## 4. Motor JavaScript

* Padrão: **QuickJS** (menor, moderno).
* Alternativa: **Duktape**.

A decisão final entre QuickJS e Duktape fica para o **Estágio 5**, com um benchmark de tamanho de binário, uso de memória e velocidade de inicialização.

---

## 5. "Loja"

Não há serviço de loja próprio. A "loja" é um cliente de arquivos/HTTP que:

1. baixa apps dos catálogos existentes (**Bruce App Store**, **Tactility App Hub**);
2. grava os arquivos no **VFS** do CoxinhaOS (ex.: `/BruceJS` para Bruce).

O cliente não hospeda catálogo, não assina apps e não gerencia pagamentos.

---

## 6. Resumo das decisões não tomadas (escopo explícito)

* ❌ Não criar formato de app próprio.
* ❌ Não criar loja de apps própria.
* ❌ Não criar launcher próprio (usa LVGL + colagem mínima).
* ❌ Não decidir QuickJS vs Duktape agora (Estágio 5, com benchmark).
* ❌ Não copiar código do Bruce (AGPL-3.0, apenas interoperação via `require`).
