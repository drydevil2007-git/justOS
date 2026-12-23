# brcmfmac: Broadcom/Infineon Wi-Fi FullMAC

Il driver delle schede Wi-Fi Broadcom su PCIe che hanno la stazione nel
firmware: MacBook Pro 2015 (BCM43602), schede M.2 e da scrivania ac.
**Non è provato su hardware.** È provato con una scheda simulata scritta
apposta (`tools/qemu/brcm.c`, casi `bcm43602` e `bcm43602-v7` di
`scripts/test-drivers.sh`): rete aperta, WPA2, rete nascosta, espulsione
dall'access point e riconnessione, protocolli 5 e 7. Il firmware vero lì
non gira: il modello risponde come dice il driver Linux, letto dalla
stessa mano.

| Chip | ID PCI `14e4:` | Firmware (`system/firmware/brcm/brcmfmac…-pcie.bin`) |
|---|---|---|
| BCM43602 | `43ba 43bb 43bc aa52` | `43602` |
| BCM4350 | `43a3` | `4350`, `4350c2` |
| BCM4356 | `43ec` | `4356` e `.clm_blob` |
| BCM43570 | `43d9` | `43570` e `.clm_blob` |
| BCM4358 | `43e9` | `4358` |
| BCM4366, 43664 | `43c3 43c4 43c5` | `4366b`, `4366c` |
| BCM4371 | `440d` | `4371` |

Se la scheda non ha le sue impostazioni in memoria si può aggiungere il
file `brcmfmac…-pcie.txt` del suo costruttore (NVRAM).

I passi, ognuno con la sua riga nel registro:

1. riconosce il chip e i suoi core (`pcie.rs`, `chip.rs`);
2. resetta il chip, carica firmware e impostazioni, avvia il processore;
3. gli anelli dei messaggi (`rings.rs`, `msg.rs`);
4. tabella dei paesi, eventi, modalità stazione (`radio.rs`);
5. il thread di ricezione, con MSI o un giro ogni 10 ms;
6. la radio registrata con `wifi_register` e `WIFI_FULLMAC`.

La stazione del kernel resta padrona della password e dello scambio delle
chiavi. `conv.rs` e `radio.rs` traducono: le sue richieste diventano
comandi (`escan`, `join`, `wsec_key`), gli eventi diventano i frame che
aspetta. La cifratura la fa la scheda.

## Limiti

- **Mai provato** su una scheda vera.
- Niente WPA3 né reti che impongono la protezione dei frame di gestione.
- Canali 1-13, 36-48, 149-165, scelti a 20 MHz: la larghezza del
  collegamento la decide il firmware.
- La sospensione non è seguita: dopo un risveglio la radio non funziona
  fino al riavvio.
- Se il firmware si ferma, il driver lo dice e non lo riavvia.
- Senza firmware distribuibile, quindi non possibili: BCM4354, 4359, 4365,
  e i chip Apple (4355, 4364, 4377, 4378, 4387). BCM4352, 4360 e 43142
  hanno solo il driver chiuso `wl`. BCM4313, 43224, 43225 e i più vecchi
  non hanno la stazione nel firmware: servirebbe un altro driver.

Le sequenze seguono il driver Linux brcmfmac (Broadcom Corporation,
licenza ISC); riscritte in Rust, senza copiare codice.
