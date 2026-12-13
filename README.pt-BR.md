> Original upstream README, kept verbatim (Brazilian Portuguese). The English [`README.md`](README.md) is authoritative for this fork: it points at the fork's release and installs through LarpCity's `mods\` folder.

# GTA VI Co-op Mod Universal (v1.4.5 — Edição Imersão Completa)

Mod Co-op Standalone em Rust para **GTA VI (build Xbox `1.0.2.1`, Title ID `7952987A`)** rodando no **LarpCity** (e emuladores compatíveis), **100% independente** (não precisa do Menyoo-DX12, compatível com DLSS Frame Generation / Streamline, FSR 3 e Intel/AMD x86-64-v3).

---

## 🤖 Prompt Pronto para a IA do seu Amigo Instalar Automaticamente

Copie e cole o bloco abaixo na IA do PC do seu amigo (Antigravity, Cursor, Claude Code, Codex, etc.):

```text
Instale e configure o mod GTA VI Co-op Universal (v1.4.5) no meu PC a partir do repositório:
https://github.com/PeagaG/gta6-coop-mod

Siga estes passos exatamente nesta ordem e com segurança total:
1. Localize automaticamente a pasta do meu emulador LarpCity onde está o `larp.exe` (ex.: `C:\Larp-Oficial\bin\larp.exe` ou outra pasta no PC). Confirme se o jogo não está aberto; se estiver, me avise para fechar antes de copiar as DLLs.
2. FAÇA PRIMEIRO UM BACKUP COMPLETO DO MEU SAVE SOLO (`data\7952987A` dentro da pasta do LarpCity, ou `%LOCALAPPDATA%\larp\data\7952987A`) em uma pasta/zip datada de backup e confirme a contagem de arquivos copiados. Nunca apague ou sobrescreva meu save original.
3. Baixe o pacote compilado mais recente da Release `v1.4.5` em:
   https://github.com/PeagaG/gta6-coop-mod/releases/latest
   (arquivo `GTA6-Coop-Mod-v1.4.5-Windows-x64.zip`).
4. Extraia o pacote e instale dentro da pasta `bin\` do meu LarpCity:
   - Se já existir um `dxgi.dll` (como Menyoo-DX12 ou OptiScaler), renomeie o existente para `dxgi_chain.dll` para chain-loading transparente.
   - Copie o `dxgi.dll` do mod para `bin\dxgi.dll`.
   - Copie `coopStuff\coop_core.dll` para `bin\coopStuff\`. O `coop.ini` e criado sozinho no primeiro boot, com os valores padrao.
5. Pergunte meu apelido (nome de jogador) e configure `name=` em `bin\coopStuff\coop.ini`, mantendo `relay=72.60.255.96:7777` e `room=vice6` (ou o código de sala que eu informar).
6. Ao finalizar, confirme todos os arquivos instalados, o caminho do backup do meu save e me diga como abrir o jogo e apertar `F5` -> `Salas` -> `Atualizar Lista de Salas Online` -> `Entrar` para jogar com a animação de transição pelo céu sem fechar o jogo.
```

---

## ✨ Recursos da v1.4.0 (Imersão Completa)

- **Carona Natural no Mesmo Carro com `Y` / `Triângulo` (Controle) ou `F` (Teclado) — SEM carro duplicado!**
  - Ao chegar a até `5 m` do carro do seu amigo, o HUD mostra `[Y / F] Entrar de Carona com <Nome>`.
  - Apertando **`Y` / `Triângulo` / `F`**, você entra direto no **banco do passageiro livre** (`set_ped_into_vehicle_direct` + `find_free_passenger_seat`) **sem arrancar seu amigo do volante**!
  - No PC do motorista, o protocolo `VCP3` identifica o assento real (`veh_seat` + `riding_slot`) e senta o boneco do amigo **no banco do carona do SEU carro real**, sem criar um segundo carro duplicado!
  - Saída limpa do veículo com ABI nativa corrigida (`BEGIN_EXIT_VEHICLE`), destravamento automático de portas e proteção na script thread para o boneco nunca tentar sair do banco sozinho.
- **Nametags 3D Flutuantes sobre a Cabeça do Amigo (`GET_SCREEN_COORD_FROM_WORLD_COORD`):**
  - Exibe nome real + distância (`Lucia • 12m`, `[CARONA]`, `[CARRO]`, `[CAIDO - F11/Y]`) flutuando exatamente acima da cabeça de cada parceiro (oculta automaticamente fora da tela, em cutscenes e quando o jogo perde foco).
- **Combate, Tiros Reais & Viaturas da Polícia Replicadas:**
  - Tiros reais sincronizados (`CoopEvent::Shot` + `WorldProbe` raycast de física), fazendo o parceiro mirar/atirar na direção certa e aplicando dano real nos NPCs/policiais no Host!
  - **Viaturas da Polícia (com sirene ligada!) e Veículos próximos do Host** agora são replicados ao vivo no Cliente (além dos até 24 NPCs/Policiais a pé).
- **Reaproveitamento do Parceiro da História + Proteção de Cutscenes & Clima/Hora Exatos:**
  - Reaproveita automaticamente a Lucia/Jason da história se já estiver na cena (evitando duas Lucias duplicadas).
  - Detecta `IS_CUTSCENE_ACTIVE` e telas de loading/fade para pausar teleporte/clima/nametags e nunca quebrar cutscenes.
  - Sincronia exata de relógio (`h:m:s`) e mistura de clima (`GET_CURR_WEATHER_STATE` + `SET_CURR_WEATHER_STATE`) direto pela script thread.
- **Suporte Nativo a Controle Xbox (XInput) / PlayStation 5 e 4 (DualSense / DualShock 4 via HID do LarpCity) + Teclado:**
  - Abra o Menu Co-op com `F5` e navegue pelo controle (`D-Pad` navega, `A / Cruz` confirma, `B / Bola` fecha), além de `Y` (Carona / Reanimar), `X` (Pegar Bolsa no Chão) e `LB + D-Pad Esq/Dir` (Xingar / Cumprimentar).
- **Bolsas de Dinheiro, Espólios, Joias & Coleta Real Compartilhada (`object_pool` + inventário):**
  - Qualquer bolsa, arma, joia ou espólio dropado no chão perto de você é replicado no chão do amigo e desaparece dos dois mundos ao ser coletado com **`E` / `X`** (creditando dinheiro e itens reais com notificação oficial do GTA VI).
  - **Bolsa de Assalto nas Costas (`Duffel Bag` 3D)** sincronizada ao vivo + opções no menu `Dupla` para dropar Bolsa de Dinheiro (`$5.000`) ou Joias/Ouro (`$2.500`).
- **Transição Cinematográfica no Céu (`sky_cam.rs`) + Menu Visual (`F5`) 100% Nítido:**
  - Ao entrar numa sala pelo menu `F5 → Salas`, a câmera sobe em 3 saltos para as nuvens, voa até o Host enquanto sincroniza protagonista (`Jason ↔ Lucia`), clima, hora, estrelas e NPCs, e desce direto ao lado do amigo **sem fechar o jogo**.
  - Janelas Win32 sólidas compactas (zero `WS_EX_LAYERED` sobre a tela do jogo, zero transparência/CMD bug, zero hook em DX12/Streamline → DLSS Frame Generation intacto).
- **Sistema de Revive com Ragdoll Real (`F11` / `Y`), Voz & Xingamentos com Resposta de NPCs, Anti-Slow-Motion (`1.0x`) e 3 Assaltos Co-op em Free Roam.**

---

## 🎮 Controles Rápidos (Teclado e Controle Xbox / PlayStation)

| Teclado | Controle (Xbox / PS) | Ação |
| :--- | :--- | :--- |
| **`F5`** | — (só teclado: `LB + RB` é comando do próprio jogo) | Abrir / Fechar Menu Co-op (`D-Pad`/`Analógico Esq` movem, `LB`/`RB` ou `L1`/`R1` trocam abas, `A`/`Cruz` confirma, `B`/`Bola` fecha) |
| **`Home`** | **`LB + View/Back`** | **Ocultar / Exibir todo o Overlay** (pílula HUD, menu e nametags 3D) |
| **`F`** | **`Y`** / **`Triângulo`** | **Carona Natural:** entrar/sair do banco do passageiro do carro do amigo (`<= 5 m`) |
| **`E`** | **`X`** / **`Quadrado`** | Pegar Bolsa de Dinheiro / Espólio / Joias dropadas no chão |
| **`F11`** | **`Y`** (perto de caído) | Reanimar parceiro caído / Aceitar troca `Jason ↔ Lucia` |
| **`Ctrl + F11`** | Menu `Dupla` | Pedir troca coordenada `Jason ↔ Lucia` |
| **`PageUp`** | **`LB + D-Pad Esq`** | Xingar / Insultar com voz real (NPC próximo responde xingando de volta!) |
| **`PageDown`** | **`LB + D-Pad Dir`** | Cumprimentar com voz real (NPC próximo responde!) |
| **`Ctrl + F8`** | — | Diagnóstico: salva `coopStuff\veh_dump_N.txt` com os dados do carro atual (para mapear cor/plotagem) |
| **`F12`** | Menu `Dupla` | Entrar de carona no carro do parceiro ou ir até ele (teleporte) |
| **`End`** | Menu `Salas` | Pausar / Reativar Co-op (voltar ao modo solo) |
| **`Insert`** | — | Hot-Reload ao vivo de `coop_core.dll` |

---

## 🛠️ Compilar do Código-Fonte

```powershell
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --workspace
```

As DLLs compiladas saem em `target\release\dxgi.dll` e `target\release\coop_core.dll`.

> **Aviso Legal:** Este repositório contém **apenas código-fonte autoral em Rust e scripts auxiliares**. Nenhum arquivo, executável, asset ou dado do jogo está incluído.

---

## 🍴 Build do fork (`ras-rap/gta6-coop-mod`)

Este fork existe para ter um binário compilado a partir do código-fonte da `main`, sem depender do pacote da release original.

- Build: Rust `1.98.1` (`rust-toolchain.toml`), alvo `x86_64-pc-windows-msvc`, `target-cpu=x86-64-v3`, CRT estático, `cargo build --release --workspace`.
- `.cargo/config.toml` corrigido: o original fixava `C:\Users\paulo\...\rust-lld.exe` e as libs do `.xwin-splat` no disco `D:`, caminhos que só existem na máquina do autor.
- `cargo test --workspace` passa antes do empacotamento.
- Pacote `GTA6-Coop-Mod-v1.4.10-Windows-x64-fork.zip` com o mesmo layout da release original.

### Instalação pela pasta `mods\` (alternativa ao `bin\dxgi.dll`)

O LarpCity carrega todo `.dll`/`.asi` de `<raiz-do-larp>\mods`, `<pasta-do-exe>\mods` e `%LOCALAPPDATA%\larp\mods`. O proxy deste mod não precisa ser a `dxgi.dll` real do processo, então:

```
mods\dxgi.dll
mods\coopStuff\coop_core.dll
mods\coopStuff\coop.ini    (criado no primeiro boot)
```

O `coopStuff` é procurado ao lado da DLL carregada, nunca em `bin\`. Não instale nas duas pastas ao mesmo tempo: seriam dois hooks `main_tick` e dois núcleos. Esta rota não foi testada pelo autor original; confira `mods\coopStuff\coop_proxy.log` procurando `game_base detectado` e `hook main_tick instalado`.
