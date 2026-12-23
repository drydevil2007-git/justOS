# ath10k: Qualcomm Atheros Wi-Fi 5

Il driver delle schede Wi-Fi Qualcomm Atheros QCA6174 (anche nella
versione QCA6164) e QCA9377, schede Wi-Fi 5 diffuse nei portatili e nelle
schede M.2 da aggiungere (Killer 1525/1535, Dell DW1820, molte schede
PCIe economiche). **Non è provato su hardware.** Tutti i passi sono
scritti; ognuno scrive nel registro cosa ha fatto, così un avvio sulla
scheda vera dice dove si ferma.

| Chip | ID PCI | Firmware |
|---|---|---|
| QCA6174 hw3.x | `168c:003e` | `QCA6174/hw3.0/firmware-6.bin`, `QCA6174/hw3.0/board-2.bin` |
| QCA6164 hw3.x | `168c:0041` | gli stessi del QCA6174 |
| QCA9377 hw1.x | `168c:0042` | `QCA9377/hw1.0/firmware-6.bin`, `QCA9377/hw1.0/board-2.bin` |

Le revisioni hw2.x del QCA6174 (molto rare) non hanno firmware qui: il
driver lo dice nel registro e si ferma.

I passi:

1. mappa i registri (il BAR di memoria da 2 MiB);
2. resetta il chip (reset a freddo, poi a caldo: SI0, CPU, copy engine),
   lo tiene sveglio, legge l'id del chip e sceglie la cartella del
   firmware;
3. legge `firmware-6.bin` e `board-2.bin` da `system/firmware/ath10k` e li
   scompone (immagine, OTP, versione, funzioni, interfaccia WMI/HTT; solo
   la versione TLV, quella di questi chip, è accettata);
4. dice al processore della scheda le sue pipe (la configurazione dei
   copy engine e la mappa dei servizi, scritte con la finestra
   diagnostica, copy engine 7), chiede all'OTP l'id della scheda e
   sceglie i dati della scheda (per sottosistema PCI o per id dell'OTP; se
   non c'è il nome esatto, la prima del chip, con un avviso);
5. resetta di nuovo e avvia con il BMI (il caricatore della ROM, copy
   engine 0 e 1): le impostazioni di "host interest", i dati della scheda,
   l'OTP, l'immagine del firmware (caricamento veloce LZ), BMI finito;
6. riempie gli anelli di ricezione dei copy engine, accende
   l'interruzione e avvia HTC: messaggio READY, servizi HTT e WMI
   collegati (i crediti di trasmissione vanno a WMI), configurazione
   finita;
7. WMI: `SERVICE_READY`, la memoria che il firmware chiede (`INIT`, con la
   decapsulazione "native Wi-Fi"), `READY` con l'indirizzo MAC; HTT:
   versione e anello di ricezione (512 buffer da 2 KiB); la lista dei
   canali; il nostro vdev da stazione; una prima scansione passiva;
8. il thread di ricezione (l'interruzione più un giro ogni 10 ms);
9. la radio registrata con `wifi_register` (canali 1-13 e i canali a 5 GHz
   senza DFS: 36-48, 149-165).

Dopo, la stazione del kernel (`justwifi`) fa la ricerca delle reti,
l'autenticazione e WPA2/WPA3. Il firmware non ha un comando per "restare
su un canale" senza un vdev avviato: per ascoltare un canale il driver fa
una scansione passiva di quel canale (10 secondi, rifatta appena finisce),
e i beacon e le risposte arrivano come eventi `MGMT_RX`. Una probe
request del kernel diventa una scansione attiva con il suo SSID. Al primo
frame di gestione verso un access point (l'autenticazione) il driver
ferma la scansione, avvia il vdev sul canale e crea il peer; al
collegamento segna il peer associato e autorizzato e porta su il vdev;
quando il collegamento finisce disfa tutto e torna ad ascoltare.

I frame partono con HTT: la gestione con il tipo "management", i dati non
cifrati come "native Wi-Fi" (senza il campo QoS), quelli cifrati come
"raw", sempre con "senza cifratura" perché CCMP lo fa il kernel. I frame
arrivano dall'anello di ricezione HTT (dati: l'intestazione originale
viene ricostruita dal descrittore, con l'IV dei frame protetti) e dagli
eventi `MGMT_RX` (gestione).

## Limiti

- **Cifratura.** Il kernel cifra e decifra in software; Linux lo fa con
  ath10k solo con un firmware che ha la modalità raw
  (`RAW_MODE_SUPPORT`), che i firmware di QCA6174 e QCA9377 non hanno. Le
  reti aperte, la ricerca e l'handshake WPA (i cui frame EAPOL non sono
  cifrati) dovrebbero funzionare; i frame di dati cifrati potrebbero
  essere scartati dal firmware. Il registro (`radio: ... dropped, ...
  sent`) aiuta a capirlo sulla scheda vera.
- Solo velocità legacy (niente HT/VHT), niente risparmio energetico,
  niente canali DFS, niente tabelle regolatorie.
- Le altre famiglie ath10k (QCA988x, QCA99x0, QCA4019, WCN3990) usano
  altre interfacce del firmware e non sono coperte.

## Prove

`cargo test --target x86_64-unknown-linux-gnu -p ath10k --lib` prova
(senza scheda) le tabelle e i messaggi: il formato di `firmware-6.bin` e
`board-2.bin` sui file veri, la scelta dei dati della scheda, le tabelle
dei copy engine, i comandi BMI, i messaggi HTC, i comandi e gli eventi
WMI, i messaggi HTT e la ricostruzione dei frame ricevuti.

## Fonti

Registri, strutture e sequenze vengono dal driver ath10k di Linux
(`pci.c`, `ce.c`, `bmi.c`, `core.c`, `htc.c`, `htt_rx.c`, `htt_tx.c`,
`wmi-tlv.c`, `mac.c`), Copyright (c) 2005-2011 Atheros Communications
Inc., (c) 2011-2017 Qualcomm Atheros, Inc., (c) 2018-2019 The Linux
Foundation, licenza ISC. Il codice è riscritto in Rust, non copiato. Il
firmware viene da linux-firmware (vedi
`rootfs/system/firmware/ath10k/WHENCE`).
