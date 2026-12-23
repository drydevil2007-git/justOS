# ath11k: Qualcomm Wi-Fi 6

Il driver delle schede Wi-Fi 6 Qualcomm su PCIe QCA6390 e WCN6855
(portatili e schede M.2, anche Killer). **Non è provato su hardware**, e
nemmeno su una scheda simulata: sono provati sul PC di build solo i
messaggi (`fw.rs`, `wmi.rs`, `hal.rs`). Tutti i passi sono scritti; ognuno
scrive nel registro cosa ha fatto, così un avvio sulla scheda vera dice
dove si ferma.

| Chip | ID PCI | Firmware (`system/firmware/ath11k`) |
|---|---|---|
| QCA6390 | `17cb:1101` | `QCA6390/hw2.0/`: `amss.bin`, `board-2.bin`, `m3.bin` |
| WCN6855 hw2.0 e 2.1 | `17cb:1103` | `WCN6855/hw2.0/`: gli stessi più `regdb.bin` |

QCN9074 (`17cb:1104`) ha altri anelli e altre pipe: il driver la riconosce,
lo dice nel registro e si ferma. Le altre revisioni con id `17cb:1103`
(QCA2066, QCA6698AQ) hanno un altro firmware e sono rifiutate.

I passi:

1. mappa il BAR 0, legge la revisione, resetta la scheda, spegne ASPM e
   accende l'interruzione MSI (se non c'è, un giro ogni 10 ms);
2. MHI (`mhi.rs`): carica `amss.bin` con BHI e BHIE e aspetta che il
   firmware sia in esecuzione, con i canali dei messaggi QRTR;
3. QMI (`qmi.rs`): dà al firmware la memoria che chiede, i dati della
   scheda (scelti in `board-2.bin` per sottosistema PCI e id), il database
   dei canali e `m3.bin`;
4. accende il Wi-Fi (modo "mission" con la configurazione delle pipe);
5. anelli e copy engine (`hif.rs`), anelli dei dati (`dp.rs`), HTC con i
   servizi WMI e HTT;
6. WMI (`radio.rs`): `SERVICE_READY`, `INIT`, `READY` con l'indirizzo MAC,
   versione HTT, anelli di ricezione, lista dei canali, il vdev da
   stazione, la prima scansione passiva;
7. il thread di ricezione;
8. la radio registrata con `wifi_register` (canali 1-13, 36-48, 149-165).

Dopo, la stazione del kernel (`justwifi`) fa ricerca, autenticazione,
WPA2/WPA3 e CCMP in software. Il driver ascolta un canale con scansioni
passive, come `ath10k`; al primo frame verso un access point crea il peer
e avvia il vdev. La gestione passa da WMI, i dati dagli anelli, sempre
"raw" e senza cifratura della scheda.

## Limiti

- **Mai provato**: niente è stato confermato su una scheda.
- Solo velocità 802.11a/g, niente aggregazione, canali DFS né 6 GHz.
- La sospensione non è seguita: dopo un risveglio la radio non funziona
  fino al riavvio.
- Se il firmware si ferma, il driver lo dice e non lo riavvia.
- Il Bluetooth della scheda è un dispositivo USB a parte (`btusb`).

Le sequenze seguono il driver Linux ath11k (The Linux Foundation, Qualcomm
Innovation Center, licenza BSD-3-Clause-Clear) e i protocolli MHI e QRTR
come li parla Linux; riscritte in Rust, senza copiare codice.
