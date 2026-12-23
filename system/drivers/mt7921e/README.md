# mt7921e: MediaTek Wi-Fi 6, 6E e 7

Il driver delle schede Wi-Fi MediaTek MT7921 (AMD RZ608), MT7922 (AMD
RZ616), MT7920 e MT7925 (Wi-Fi 7, AMD RZ717), molto diffuse nei portatili
AMD e nelle schede madri recenti. **Non è provato su hardware.** Tutti i passi sono scritti; ognuno
scrive nel registro cosa ha fatto, così un avvio sulla scheda vera dice
dove si ferma.

| Chip | ID PCI | Firmware |
|---|---|---|
| MT7921 (RZ608) | `14c3:7961`, `14c3:0608` | `WIFI_MT7961_patch_mcu_1_2_hdr.bin`, `WIFI_RAM_CODE_MT7961_1.bin` |
| MT7922 (RZ616) | `14c3:7922`, `14c3:0616` | `WIFI_MT7922_patch_mcu_1_1_hdr.bin`, `WIFI_RAM_CODE_MT7922_1.bin` |
| MT7920 | `14c3:7920` (o `7961` con il bit di strapping) | `WIFI_MT7961_patch_mcu_1a_2_hdr.bin`, `WIFI_RAM_CODE_MT7961_1a.bin` |
| MT7925 (RZ717) | `14c3:7925`, `14c3:0717` | `mt7925/WIFI_MT7925_PATCH_MCU_1_1_hdr.bin`, `mt7925/WIFI_RAM_CODE_MT7925_1_1.bin` |

I passi:

1. mappa i registri (il primo BAR di memoria, 1 MiB; il resto dello spazio
   della scheda si raggiunge con la finestra L1);
2. prende la scheda dal suo firmware (proprietà del driver), legge l'id del
   chip, resetta il sottosistema Wi-Fi, prepara e avvia gli anelli DMA
   (dati, comandi, download del firmware; eventi, rapporti, frame ricevuti);
3. sceglie la patch della ROM e il codice RAM da `system/firmware/mediatek`
   e li scompone (sezioni e regioni, indirizzi, modi di cifratura);
4. carica la patch (con il semaforo del firmware) e il codice RAM, lo
   avvia e aspetta che dica di essere pronto;
5. legge l'indirizzo MAC (la capacità della scheda, `GET_NIC_CAPAB`);
6. la calibrazione dall'eFuse e le impostazioni del MAC (frame 802.11 così
   come arrivano, lunghezza massima, tabella delle stazioni pulita);
7. accende il MAC e la radio (e il LED), dice i canali, il percorso di
   ricezione, il nostro dispositivo, il filtro aperto a tutte le reti;
8. il thread di ricezione (l'interruzione più un giro ogni 10 ms);
9. la radio registrata con `wifi_register` (canali 1-13 e i canali a 5 GHz
   senza DFS: 36-48, 149-165).

Dopo, la stazione del kernel (`justwifi`) fa la ricerca delle reti,
l'autenticazione e WPA2/WPA3: il driver cambia canale (`CHANNEL_SWITCH`),
manda e riceve frame 802.11 grezzi. Al primo frame di gestione verso un
access point dà al firmware il suo BSS e la sua stazione; all'associazione
li segna come collegati con l'AID; quando il collegamento finisce li
toglie. I frame partono a velocità fisse: CCK 1M (2,4 GHz) o OFDM 6M
(5 GHz) per la gestione, OFDM 24M per i dati; la cifratura CCMP la fa il
kernel.

## MT7925

L'MT7925 parla "connac3", diverso dalle altre: un'altra mappa dei
registri (BAR da 2 MiB, finestra L1 a `0x130000` con il registro di remap
a `0x155024`), solo comandi unificati (`UNI`), intestazioni degli eventi da
44 byte, altri descrittori di trasmissione e ricezione, altri anelli
(comandi sull'anello 15, niente anello WA). Quale delle due famiglie si
decide dall'ID PCI, prima di leggere l'id del chip. I passi sono gli
stessi, con queste differenze:

- passo 4: niente `SWDEF_MODE` né `TOP_LPCR`; la proprietà passa di nuovo
  da `CONN_ON_LPCTL`, poi L0s spento;
- passo 5: l'indirizzo MAC da `CHIP_CONFIG` (TLV della capacità);
- passo 6: la calibrazione con `EFUSE_CTRL`; nelle impostazioni del MAC
  anche la tabella delle velocità fisse (CCK e OFDM, indici 11-22);
- passo 7: i canali (`SET_DOMAIN_INFO`), la soglia RTS, il nostro
  dispositivo e il suo BSS, il filtro di ricezione (`BAND_CONFIG`);
- il canale: l'MT7925 non ha `CHANNEL_SWITCH`. Il driver chiede il canale
  per 4 secondi (`ROC`, remain on channel), aspetta il permesso del
  firmware, e il thread lo richiede prima che scada; dopo l'associazione
  il canale lo tiene il BSS (TLV `RLM`) e le richieste finiscono;
- BSS e stazione con le TLV della 7925 (basic, sicurezza, velocità, QoS,
  MLD, slot; per la stazione PHY, velocità, stato, MLD, traduzione
  dell'intestazione);
- i frame di gestione e quelli di gruppo partono alla velocità base fissa
  (CCK 1M o OFDM 6M); i dati unicast alla velocità scelta dal firmware,
  tra quelle legacy dell'access point.

Mancano: la ricerca fatta dal firmware, la cifratura in hardware, il
controllo della velocità sull'MT7921 (velocità fisse), HT/VHT/HE/EHT, il
multi-link, il risparmio energetico, i canali DFS, i 6 GHz, le tabelle
regolatorie (CLC).

Il codice è diviso così: `fw.rs` (la mappa dei registri, i file del
firmware, i messaggi MCU, i descrittori di trasmissione e ricezione) è una
libreria provata con `make check`, anche sui file del firmware veri;
`dev.rs` (registri, anelli, comandi, caricamento del firmware), `radio.rs`
(passi 7-9) e `main.rs` sono il driver.

Ogni passo scrive una riga `mt7921e: stage N: ...` nel registro (`log` nel
terminale, o la seriale): sono le righe da mandare dopo un avvio sulla
scheda vera. Se tutto va bene l'ultima è `stage 9: Wi-Fi radio N
registered`; se un passo non riesce, la riga `stage N failed` dice cosa
aspettava e il valore del registro. Ogni attesa ha un limite di tempo.

## Chiavette USB (MT7921U, MT7925U)

Lo stesso driver gestisce le chiavette USB `0e8d:7961`, `3574:6211`,
`0846:9060`, `0846:9065`, `35bc:0107` (MT7921U) e `0e8d:7925`,
`0846:9050`, `0846:9072` (MT7925U), con lo stesso firmware delle schede.
Al posto della BAR i registri si leggono e scrivono con richieste vendor
(`0x63`/`0x66`, e `0x01`/`0x02` per quelli del blocco USB); al posto degli
anelli DMA ci sono gli endpoint bulk: due IN (dati ed eventi, risposte) e
sei OUT (comandi, BE, BK, VI, VO, HCCA). Ogni messaggio ha un'intestazione
di 4 byte con la lunghezza e 4 byte a zero in coda; i frame partono con un
descrittore di 64 byte. Non c'è interrupt: il worker legge gli endpoint
ogni 10 ms. All'avvio il driver accende la chiavetta (richiesta `0x04`),
reimposta il sottosistema Wi-Fi se il firmware gira già, configura il DMA
USB e carica il firmware con il bit `FW_DL_EN` acceso. Codice da
`mt792x_usb.c`, `mt7921/usb.c`, `mt7925/usb.c` e `usb.c` di mt76.

## Licenze

- **Codice.** Registri, strutture e sequenze vengono dal driver mt76 di
  Linux (`mt7921/pci.c`, `mt7921/pci_mcu.c`, `mt7921/init.c`,
  `mt7921/mcu.c`, `mt7921/main.c`, `mt792x_*.c`, `mt76_connac_mcu.c`,
  `mt76_connac_mac.c`, `dma.c`; per l'MT7925 `mt7925/pci.c`,
  `mt7925/pci_mac.c`, `mt7925/init.c`, `mt7925/mcu.c`, `mt7925/main.c`,
  `mt7925/mac.c`, `mt76_connac3_mac.h`), Copyright (C) 2016-2024 MediaTek
  Inc. e altri, licenza ISC. Il codice è riscritto in Rust, nessuna riga copiata.
- **Firmware.** I file di `rootfs/system/firmware/mediatek` vengono da
  linux-firmware (`mediatek/` e `mediatek/mt7925/`, sha256 in `WHENCE`),
  non modificati.
  Licenza: `LICENCE.mediatek` (ridistribuibile in forma binaria, senza
  modifiche, con quell'avviso).
