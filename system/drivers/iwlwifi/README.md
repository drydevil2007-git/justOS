# iwlwifi: Intel Wi-Fi 5, 6, 6E e 7

Il driver delle schede Wi-Fi Intel 7260, 3160, 7265, 3165, 3168, 8260, 8265, 9260, 9461, 9462, 9560 (Wi-Fi 5), AX200, AX201, AX210, AX211 e BE200 (e delle
loro varianti integrate nel chipset, CNVi: Killer 1650/1675/1690 comprese).
**Non è provato su hardware.** Tutti i passi sono scritti; ognuno scrive nel
registro cosa ha fatto, così un avvio sulla scheda vera dice dove si ferma.

| Famiglia | Chip | ID PCI | Firmware |
|---|---|---|---|
| 7000 | 7260 | `08b1`, `08b2` | `iwlwifi-7260-17.ucode` |
| 7000 | 3160 | `08b3`, `08b4` | `iwlwifi-3160-17.ucode` |
| 7000 | 7265 (passo B) | `095a`, `095b` | `iwlwifi-7265-17.ucode` |
| 7000 | 7265D, 3165 | `095a`, `095b`, `3165`, `3166` | `iwlwifi-7265D-29.ucode` |
| 7000 | 3168 | `24fb` | `iwlwifi-3168-29.ucode` |
| 8000 | 8260, 4165 | `24f3`, `24f4`, `24f5`, `24f6` | `iwlwifi-8000C-36.ucode` |
| 8000 | 8265, 8275 | `24fd` | `iwlwifi-8265-36.ucode` |
| 9000 | 9260 (th) | `2526`, `271b`, `271c` | `iwlwifi-9260-th-b0-jf-b0-46.ucode` |
| 9000 | 9560 (pu, integrata) | `30dc`, `31dc`, `9df0`, `a370` | `iwlwifi-9000-pu-b0-jf-b0-46.ucode` |
| 22000 | AX200 (cc) | `8086:2723` | `iwlwifi-cc-a0-77.ucode` |
| 22000 | AX201 (Qu, QuZ) | `02f0`, `06f0`, `34f0`, `3df0`, `4df0`, `43f0`, `a0f0` | `iwlwifi-Qu-b0/c0-hr-b0-77.ucode`, `iwlwifi-QuZ-a0-hr-b0-77.ucode` |
| 22000 | 9461, 9462, 9560 (Qu, QuZ con radio JF) | gli stessi ID dell'AX201 | `iwlwifi-Qu-b0/c0-jf-b0-77.ucode`, `iwlwifi-QuZ-a0-jf-b0-77.ucode` |
| AX210 | 9560 (so con radio JF) | gli stessi ID dell'AX211 | `iwlwifi-so-a0-jf-b0-77.ucode` (niente PNVM) |
| AX210 | AX210 (ty) | `2725` | `iwlwifi-ty-a0-gf-a0-89.ucode` + `.pnvm` |
| AX210 | AX211 (so) | `7a70`, `7af0`, `51f0`, `51f1`, `54f0`, `7f70` | `iwlwifi-so-a0-gf-a0-89.ucode` + `.pnvm` |
| Bz | BE200 (gl, Wi-Fi 7) | `272b` | `iwlwifi-gl-c0-fm-c0-92.ucode` + `.pnvm` |

La famiglia Bz usa le stesse strutture dell'AX210 (contesto gen3, TFD,
comandi MLD) ma altri bit di `GP_CNTRL` per svegliare e resettare la scheda,
l'avvio della ROM da `GP_CNTRL` (non da `UREG_CPU_INIT_RUN`), il puntatore
dell'anello di ricezione in `HBUS_TARG_WRPTR`, descrittori di completamento
da 4 byte, una tabella dei byte di 4096 voci e l'errore del firmware sul bit
5 delle cause MSI-X. Sulla BE200 il driver usa i canali a 2,4 e 5 GHz come
le altre (niente 6 GHz né 320 MHz per ora).

## Le famiglie 7000 e 8000

Usano lo stesso percorso della 9000 (`trans1.rs`, `radio1.rs`, INIT e poi
RT) con le differenze di Linux:

- solo MSI (niente MSI-X) e la DMA di ricezione a coda singola
  (`FH_RSCSR`, `FH_RCSR_CONFIG`, 256 buffer da 4 KiB);
- l'accensione passa dall'APMG: sulla 7000 il clock della DMA, il bit
  L1_ACT_DIS (tolto quando parte lo scheduler), l'interrupt del rfkill e,
  su 7260 e 3160, il forzare l'oscillatore; `RADIO_SI` in `HW_IF_CONFIG`;
- sulla 7000 il caricamento non scrive lo stato del loader: l'intestazione
  della CPU2 va in `LMPM_CPU2_HDR` e il reset si toglie con `CSR_RESET`;
  la 8000 carica come la 9000;
- la 7000 tiene sveglio il MAC mentre un comando è in volo;
- la ricezione usa `REPLY_RX_PHY_CMD` (canale ed energia) seguito da
  `REPLY_RX_MPDU_CMD` (il frame senza FCS);
- l'indirizzo MAC: sulla 7000 dalla sezione HW della NVM
  (`NVM_ACCESS_CMD`), sulla 8000 dalla sezione MAC_OVERRIDE o, se è quella
  riservata, dai registri WFMP;
- sulla 7000 l'immagine INIT riceve la coesistenza Bluetooth prima della
  NVM; niente paging né tipo di stazione (li ha solo la 8000).

Manca il workaround del cristallo della 7260 (lp_xtal): Linux lo esegue
solo quando spegne la scheda, non serve tra INIT e RT.

## La famiglia 9000 (9260, 9560)

Le 9260 e 9560 hanno il trasporto più vecchio (`trans1.rs`, `radio1.rs`):
niente informazioni di contesto, il driver copia lui le sezioni del
firmware nella scheda con il canale DMA di servizio (blocchi da 128 KiB,
CPU1 e CPU2), imposta la DMA di ricezione multi-coda e, dopo ALIVE, lo
scheduler (la sua memoria, le tabelle dei byte in dword, la coda dei
comandi sulla FIFO 7). Il firmware 46 non parla l'API MLD: si usano i
comandi classici (`MAC_CONTEXT`, `PHY_CONTEXT`, `BINDING`, `ADD_STA`,
`SCD_QUEUE_CFG`, `TIME_EVENT`, `TX_CMD` versione 6).

Ogni avvio carica due immagini: **INIT**, che calibra la radio
(`PHY_CONFIGURATION`) e manda i risultati (`CALIB_RES_NOTIF_PHY_DB`) fino
a INIT_COMPLETE; poi la scheda si ferma e si riaccende, e l'immagine
**RT** riceve la memoria di paging (`FW_PAGING_BLOCK_CMD`), i risultati
della calibrazione (`PHY_DB`), le antenne, la coesistenza Bluetooth e DQA.
La stazione ausiliaria usa la coda 1; l'access point la 5 (gestione) e la
10 (dati), con un evento di tempo che tiene la radio sul suo canale fino
all'associazione.

Il firmware non è dentro il driver: sta in `system/firmware/iwlwifi` (il
kernel lo legge con `firmware`), e il driver sceglie il file dalla
revisione del MAC (`HW_REV`) e della radio (`HW_RF_ID`).

I passi:

1. mappa i registri (il primo BAR di memoria) e sceglie MSI-X o MSI;
2. legge le revisioni del MAC e della radio (con il MAC sveglio);
3. sceglie e scompone il firmware: sezioni LMAC, UMAC e di paging, il
   caricatore IML (AX210), le capacità, le versioni dei comandi. Serve un
   firmware che parli l'API **MLD** (il 77 per la famiglia 22000, l'89 per
   l'AX210, il 92 per la BE200): l'unica scritta;
4. accende e resetta la scheda (APM, persistenza, power gating delle
   integrate, interruzioni instradate);
5. scrive le informazioni di contesto (gen2 per la 22000; per l'AX210 lo
   scratch periferico, la pagina di informazioni e l'IML), l'anello di
   ricezione e la coda dei comandi, avvia le CPU della scheda e aspetta
   **ALIVE**;
6. sull'AX210 dà al firmware il **PNVM** (le impostazioni della radio per
   lo SKU che ALIVE ha detto);
7. legge l'indirizzo MAC (quello dell'OEM se valido, altrimenti l'OTP);
8. i comandi di inizio: configurazione estesa, NVM fatto (e l'attesa di
   INIT_COMPLETE), antenne, coesistenza Bluetooth, latenza del SoC, DQA,
   alimentazione sempre accesa, dominio regolatorio (MCC "ZZ");
9. i contesti MAC, PHY e link (canale 1) e la stazione ausiliaria con la
   sua coda, per le richieste di probe della ricerca;
10. il thread di ricezione (l'interruzione più un giro ogni 10 ms) e la
    radio registrata con `wifi_register` (canali 1-13 e i canali a 5 GHz
    senza DFS: 36-48, 149-165).

Dopo, la stazione del kernel (`justwifi`) fa la ricerca delle reti,
l'autenticazione e WPA2/WPA3: il driver cambia canale (`PHY_CONTEXT`),
manda e riceve frame 802.11 grezzi. Al primo frame di gestione verso un
access point aggiunge la sua stazione (id 0) con una coda per la gestione
(TID 15) e una per i dati (TID 0), e chiede al firmware di restare sul
canale (`SESSION_PROTECTION`); all'associazione dà l'AID al contesto MAC;
quando il collegamento finisce toglie stazione e code. I frame partono con
la cifratura del firmware spenta (CCMP lo fa il kernel) e a velocità fisse:
CCK 1M (2,4 GHz) o OFDM 6M (5 GHz) per la gestione, OFDM 12M per i dati.

Mancano: la ricerca fatta dal firmware, la cifratura in hardware, il
controllo della velocità, il risparmio energetico, i canali DFS, i 6 GHz,
le tabelle della potenza ridotta (SAR), il debug del firmware.

Il codice è diviso così: `fw.rs` (il file del firmware, il PNVM, i chip),
`ctxt.rs` (le informazioni di contesto), `cmd.rs` (i comandi al firmware),
`rx.rs` e `tx.rs` (pacchetti ricevuti, comandi di trasmissione, TFD)
formano una libreria provata con `make check`, anche sui file del firmware
veri; `trans.rs` (registri, accensione, anelli, code, interruzioni),
`radio.rs` (passi 8-10) e `main.rs` sono il driver.

Ogni passo scrive una riga `iwlwifi: stage N: ...` nel registro (`log` nel
terminale, o la seriale): sono le righe da mandare dopo un avvio sulla
scheda vera. Se tutto va bene l'ultima è `stage 10: Wi-Fi radio N
registered`; se un passo non riesce, la riga `stage N failed` dice cosa
aspettava e il valore del registro. Ogni attesa ha un limite di tempo:
l'avvio non si blocca. Dopo, ogni minuto, una riga `radio:` con i frame
ricevuti e mandati e gli errori del firmware.

## Licenze

- **Codice.** Registri, strutture e sequenze vengono dal driver iwlwifi di
  Linux (`pcie/trans.c`, `pcie/trans-gen2.c`, `pcie/rx.c`, `pcie/tx-gen2.c`,
  `pcie/ctxt-info.c`, `pcie/ctxt-info-gen3.c`, `iwl-csr.h`, `iwl-prph.h`,
  `iwl-fh.h`, `fw/pnvm.c`, `fw/api/*.h`, `mvm/fw.c`, `mvm/mld-*.c`,
  `mvm/tx.c`, `mvm/rxmq.c`), Copyright(C) 2003-2024 Intel Corporation, con
  licenza "GPL-2.0 OR BSD-3-Clause": justOS li usa con la BSD-3-Clause. Il
  codice è riscritto in Rust, nessuna riga copiata.
- **Firmware.** I file di `rootfs/system/firmware/iwlwifi` vengono da
  linux-firmware (`intel/iwlwifi/`, versione e sha256 in `WHENCE`), non
  modificati. Licenza: `LICENCE.iwlwifi_firmware` (ridistribuibile in forma
  binaria e senza modifiche, con quell'avviso; vietato il reverse
  engineering).
