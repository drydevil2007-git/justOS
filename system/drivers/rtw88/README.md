# rtw88: Realtek Wi-Fi 5 e Wi-Fi 4 (RTL8821C, RTL8822B, RTL8822C, RTL8723D; PCIe e USB)

Il driver delle schede Wi-Fi Realtek RTL8821CE (802.11ac, una antenna),
RTL8822BE e RTL8822CE (802.11ac, due antenne, 2T2R) e RTL8723DE (802.11n,
solo 2,4 GHz, una antenna), con Bluetooth sulla stessa scheda, molto diffuse nei portatili e nelle schede M.2 vendute a parte. **Non è provato su hardware.** Tutti i
passi sono scritti; ognuno scrive nel registro cosa ha fatto, così un
avvio sulla scheda vera dice dove si ferma.

| Chip | ID PCI | Firmware |
|---|---|---|
| RTL8821CE | `10ec:b821`, `10ec:c821` | `rtw88/rtw8821c_fw.bin` |
| RTL8822BE | `10ec:b822` | `rtw88/rtw8822b_fw.bin` |
| RTL8822CE | `10ec:c822`, `10ec:c82f` | `rtw88/rtw8822c_fw.bin` |
| RTL8723DE | `10ec:d723` | `rtw88/rtw8723d_fw.bin` |

**Chiavette USB.** Gli stessi chip esistono come chiavette USB, e il
driver le prende tutte (l'elenco completo degli ID è in `driver.manifest`,
lo stesso del driver di Linux):

| Chip | ID USB (alcuni) | Firmware |
|---|---|---|
| RTL8821CU / RTL8811CU | `0bda:c811`, `0bda:c820`, `0bda:b820`, `0bda:2006`, `0bda:8811`, … | `rtw88/rtw8821c_fw.bin` |
| RTL8822BU | `0bda:b812`, `0bda:b82c`, `2357:012d`, `2357:0138`, `0b05:184c`, `7392:b822`, … | `rtw88/rtw8822b_fw.bin` |
| RTL8822CU | `0bda:c82c`, `0bda:c812`, `0bda:c82e`, `0bda:d820`, `0bda:d82b` | `rtw88/rtw8822c_fw.bin` |
| RTL8723DU | `0bda:d723`, `7392:d611` | `rtw88/rtw8723d_fw.bin` |

Su USB cambia solo il trasporto, il resto dei passi è identico:

- i registri si leggono e si scrivono con richieste di controllo del
  produttore (richiesta 0x05, `wValue` = indirizzo, 1, 2 o 4 byte);
  RTL8821CU, RTL8822BU e RTL8822CU ripetono ogni accesso ai registri
  sempre accesi (0x00-0xFF, 0x1000-0x10FF) nel registro 0x4E0, come fa
  Linux;
- le sequenze di accensione e spegnimento sono le righe USB delle stesse
  tabelle, e la scheda si considera spenta anche quando `SYS_STATUS1` lo
  dice;
- la pagina delle code (`page_table`) e la mappa delle code DMA
  (`TXDMA_PQ_MAP`) dipendono da quanti endpoint bulk OUT ha la chiavetta
  (da 1 a 4); ogni frame va all'endpoint della sua coda;
- pagine riservate (il firmware), pacchetti H2C e frame partono sugli
  endpoint bulk OUT con il descrittore di trasmissione e la sua somma di
  controllo (XOR delle parole a 16 bit); un trasferimento lungo un
  multiplo di 512 byte prende un byte in più, uno che finisce su un
  pacchetto pieno un pacchetto vuoto dopo;
- il MAC aggiunge le impostazioni USB: descrittori per trasferimento,
  burst DMA della velocità del bus, aggregazione in ricezione spenta;
- l'indirizzo MAC sta in un altro punto dell'eFuse (0x107, 0x157
  sull'RTL8822CU), le tabelle del baseband usano le condizioni USB;
- al posto dell'interruzione c'è un thread che legge l'endpoint bulk IN
  (trasferimenti fino a 32 KiB, anche con più pacchetti uno dopo l'altro,
  ciascuno allineato a 8 byte).

Molte chiavette all'inizio si presentano come un CD-ROM con il driver per
Windows (per esempio `0bda:1a2b`) e diventano Wi-Fi solo dopo un comando
di espulsione: lo manda `usbstorage` appena le vede (la tabella
`MODESWITCH`, con i dati di usb_modeswitch), e la chiavetta torna con l'id
Wi-Fi. `make test-modeswitch` lo prova con una chiavetta emulata. Manca il passaggio
facoltativo a USB 3 delle RTL8822BU/CU.

I passi:

1. mappa i registri (il BAR di memoria da 64 KiB), o su USB trova gli
   endpoint bulk della chiavetta;
2. accende la scheda (la sequenza di accensione del chip) e legge l'eFuse:
   indirizzo MAC, tipo di RFE (antenna condivisa col Bluetooth o no),
   cristallo, potenza di trasmissione per canale;
3. scompone il firmware di `system/firmware/rtw88` (DMEM, IMEM, EMEM;
   sull'RTL8723DE un'immagine sola dopo un'intestazione di 32 byte);
4. lo carica nelle pagine riservate della scheda attraverso la coda dei
   beacon, lo copia con il DMA interno (DDMA) controllando la somma, lo
   avvia e aspetta che dica di essere pronto; l'RTL8723DE, che ha la CPU
   più vecchia degli 802.11n, lo riceve invece a pagine da 4 KiB nella
   finestra 0x1000 (MCUFW_CTRL), poi la CPU riparte e il driver aspetta
   il segnale di pronto;
5. il MAC: code di trasmissione, pagine della memoria, coda H2C, tempi,
   filtro di ricezione;
6. le tabelle del baseband e della radio (dal driver di Linux, con le
   condizioni per tipo di scheda), il firmware informato del chip, la
   calibrazione I/Q fatta dal firmware; sull'RTL8822CE anche la
   calibrazione dei DAC e degli ADC, le correzioni dell'eFuse (temperatura,
   guadagno, polarizzazione) e le due antenne in ricezione;
   sull'RTL8822BE le soglie CCA e i commutatori del front-end secondo il
   tipo di RFE (2, 3 o 5, gli stessi che conosce Linux) e le due antenne
   in ricezione;
   sull'RTL8723DE la calibrazione LC della radio, il filtro contro il
   disturbo dei canali 13 e 14, la calibrazione I/Q fatta dal driver (fino
   a tre giri, finché due danno lo stesso risultato) e l'antenna data al
   Wi-Fi (vedi sotto);
7. il canale 1 e il nostro indirizzo;
8. il thread di ricezione (l'interruzione più un giro ogni 10 ms; su USB
   la lettura dell'endpoint bulk IN);
9. la radio registrata con `wifi_register` (canali 1-13 e i canali a 5 GHz
   senza DFS: 36-48, 149-165; sull'RTL8723DE solo 1-13).

**Coesistenza col Bluetooth sull'RTL8723DE.** Wi-Fi e Bluetooth usano la
stessa antenna. Il driver la imposta nel modo "solo Wi-Fi" di Linux: i
segnali di permesso (GNT_WL alto, GNT_BT basso) fissati in software, il
commutatore dell'antenna dalla parte del Wi-Fi, la tabella di coesistenza
che dà sempre la precedenza al Wi-Fi. Il Bluetooth resta acceso ma non
divide il tempo con il Wi-Fi: la divisione a tempo (TDMA) la comanda il
firmware con messaggi H2C che il driver non manda ancora.

Dopo, la stazione del kernel (`justwifi`) fa la ricerca delle reti,
l'autenticazione e WPA2/WPA3: il driver cambia canale (baseband, MAC,
radio, potenza), manda e riceve frame 802.11 grezzi. I frame partono a
velocità fisse: CCK 1M (2,4 GHz) o OFDM 6M (5 GHz) per la gestione, OFDM
24M per i dati; la cifratura CCMP la fa il kernel. Al collegamento
l'indirizzo dell'access point va in BSSID.

Mancano: i 40 e 80 MHz, il controllo della velocità, la cifratura in
hardware, la coesistenza col Bluetooth, il controllo della potenza con la
temperatura, le tabelle dei limiti di potenza, il risparmio energetico,
la DPK dell'RTL8822CE, la coesistenza a tempo col Bluetooth
sull'RTL8723DE. RTL8822BE e RTL8822CE trasmettono un solo flusso,
sull'antenna A.

Il codice è diviso così: `lib.rs`, `table8821c.rs`, `table8822b.rs` e `table8822c.rs` (registri, tabelle e
loro condizioni, eFuse, potenza, file del firmware, descrittori, pacchetti
H2C) sono una libreria provata con `make check`, anche sul file del
firmware vero; `hw.rs` (registri, accensione, anelli DMA, firmware, MAC,
canali), `r8822b.rs`, `r8822c.rs` e `r8723d.rs` (le parti proprie di
RTL8822BE, RTL8822CE e RTL8723DE), `radio.rs` (passi 7-9) e `main.rs` sono
il driver. Anche `table8723d.rs` fa parte della libreria.

Ogni passo scrive una riga `rtw88: stage N: ...` nel registro (`log` nel
terminale, o la seriale): sono le righe da mandare dopo un avvio sulla
scheda vera. Se tutto va bene l'ultima è `stage 9: Wi-Fi radio N
registered`; se un passo non riesce, la riga `stage N failed` dice cosa
aspettava e il valore del registro. Ogni attesa ha un limite di tempo.

## Licenze

- **Codice.** Registri, tabelle e sequenze vengono dal driver rtw88 di
  Linux (`mac.c`, `pci.c`, `fw.c`, `phy.c`, `efuse.c`, `rtw8821c.c`,
  `rtw8821c_table.c`, `rtw8822b.c`, `rtw8822b_table.c`, `rtw8822c.c`, `rtw8822c_table.c`,
  `rtw8723d.c`, `rtw8723d_table.c`, `rtw8723x.c`, `coex.c`),
  Copyright(c) 2018-2019 Realtek Corporation, doppia licenza
  GPL-2.0/BSD-3-Clause, usata qui come BSD-3-Clause. Le tabelle
  sono generate dal file di Linux; il resto è riscritto in Rust.
- **Firmware.** `rtw8821c_fw.bin`, `rtw8822b_fw.bin`, `rtw8822c_fw.bin` e
  `rtw8723d_fw.bin` in
  `rootfs/system/firmware/rtw88/` vengono da
  linux-firmware (`rtw88/`, sha256 in `WHENCE`), non modificati. Licenza:
  `LICENCE.rtlwifi-firmware.txt` (ridistribuibile in forma binaria, senza
  modifiche, con quell'avviso).
