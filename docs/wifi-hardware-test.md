# Prova del Wi-Fi su hardware reale

`make test-wifi` verifica la stazione Wi-Fi del kernel con access point simulati; non inizializza la scheda PCIe vera. I driver `iwlwifi`, `rtw88`, `rtw8852be`, `mt7921e`, `ath10k`, `ath11k` e `brcmfmac` hanno log per ogni fase, ma non sono ancora stati verificati su schede reali. Questa procedura raccoglie i dati che servono per capire sia un avvio riuscito sia il primo passo che si ferma.

## Schede coperte dai driver

- **Intel `iwlwifi`**: AX200, AX201, AX210, AX211 e BE200, incluse le varianti CNVi/Killer elencate in `system/drivers/iwlwifi/README.md`; e, con il firmware vecchio (`radio1.rs`), 7260, 3160, 7265, 3165, 3168, 8260, 8265, 9260 e 9560. Gli ID sono in `system/drivers/iwlwifi/driver.manifest`.
- **Realtek `rtw8852be`**: RTL8852BE, PCI `10ec:b852` e `10ec:b85b`; RTL8852CE, `10ec:c852`; RTL8852AE, `10ec:8852` e `10ec:a85a`.
- **Realtek `rtw88`**: RTL8821CE (`10ec:b821`, `10ec:c821`), RTL8822BE (`10ec:b822`), RTL8822CE (`10ec:c822`, `10ec:c82f`) e RTL8723DE (`10ec:d723`); chiavette USB RTL8821CU/RTL8811CU, RTL8822BU, RTL8822CU e RTL8723DU (gli ID sono in `system/drivers/rtw88/driver.manifest`). Una chiavetta che si presenta come CD-ROM (`0bda:1a2b`) viene espulsa da `usbstorage` e dovrebbe tornare come scheda Wi-Fi (provato solo su una chiavetta emulata, `make test-modeswitch`): riporta se non succede.
- **MediaTek `mt7921e`**: MT7921 (`14c3:7961`, `14c3:0608`), MT7922 (`14c3:7922`, `14c3:0616`), MT7920 (`14c3:7920`) e MT7925 (`14c3:7925`, `14c3:0717`); chiavette USB MT7921U (`0e8d:7961`, `3574:6211`, `0846:9060`, `0846:9065`, `35bc:0107`) e MT7925U (`0e8d:7925`, `0846:9050`, `0846:9072`).
- **Qualcomm Atheros `ath10k`**: QCA6174 e QCA6164 (`168c:003e`, `168c:0041`) e QCA9377 (`168c:0042`).
- **Qualcomm `ath11k`**: QCA6390 (`17cb:1101`) e WCN6855 (`17cb:1103`). A differenza degli altri non ha girato nemmeno su un modello: è probabile che si fermi a una delle prime fasi, e la riga con il motivo è il dato che serve.
- **Broadcom `brcmfmac`**: BCM43602 (MacBook Pro 2015), 4350, 4356, 4358, 43570, 4366, 4371 (`14e4:`, id nel README del driver). Ha girato solo con una scheda simulata; il firmware vero non è mai stato avviato, quindi le fasi 2 e 3 sono le prime da guardare.

Gli altri modelli non sono coperti. QCN9074 (`17cb:1104`) è riconosciuta e rifiutata.

Limiti noti, da non segnalare come guasti: i driver trasmettono solo alle velocità 802.11a/b/g, al più 54 Mb/s nominali (niente velocità Wi-Fi 4/5/6), niente canali DFS né 6 GHz; `rtw8852be` non fa le calibrazioni della radio e non carica le tabelle della potenza, quindi portata e segnale possono essere scarsi; `ath10k` può non far passare i dati cifrati se il firmware non ha la modalità raw. Nessun driver Wi-Fi segue la sospensione: `suspend check` lo dice e il computer non si sospende.

## 1. Avvio e identificazione

Avvia la versione corrente di justOS, preferibilmente da un supporto live, e apri il Terminale. Registra versione e dispositivi:

```text
sysinfo
dev
drv
```

Individua nella lista `dev` la scheda Wi-Fi e usa il suo numero al posto di `<id>`:

```text
dev <id>
```

Il dettaglio mostra vendor/device PCI, subsystem, revisione e driver associato. Poi copia le righe Wi-Fi dal registro:

```text
log 200
```

Cerca i prefissi `iwlwifi:`, `rtw88:`, `rtw8852be:`, `mt7921e:`, `ath10k:`, `ath11k:` o `brcmfmac:`. Il completamento atteso è `stage 6: Wi-Fi radio ... registered` per `brcmfmac`, `stage 10: Wi-Fi radio ... registered` per Intel e `stage 20: Wi-Fi radio ... registered` per `rtw8852be`, `stage 9: Wi-Fi radio ... registered` per `rtw88`, `mt7921e` e `ath10k`, `stage 8: Wi-Fi radio ... registered` per `ath11k`. Se il driver si ferma prima, conserva anche le righe `stage N failed` e quelle immediatamente precedenti. `wifi status` indica se è stata registrata una radio fisica; una radio simulata viene descritta come `test radio over net<N>`.

Altre righe utili da riportare:

- `the firmware or the card failed; the radio is off until the computer restarts` (Intel): il firmware si è fermato. Il driver non lo riavvia: riporta le righe precedenti e riavvia.
- `could not start the device`: il driver ha rinunciato; la scheda viene fermata e non scrive più in memoria.
- La riga `radio: … frames received, … sent (… reported failed)` esce ogni minuto: copiane due o tre durante la prova.

Se il computer ha due radio (per esempio la scheda interna e una chiavetta), prova anche con entrambe: nel registro ognuna deve avere la sua riga `Wi-Fi radio … registered`. `wifi status` ne mostra una sola, quella in uso.

## 2. Prova di scansione e connessione

Per il primo tentativo usa una rete visibile che controlli, idealmente 2,4 GHz con WPA2-Personal/AES. Registra il risultato di:

```text
wifi status
wifi scan
```

Se la rete appare, collegati usando la sua password solo nel Terminale di justOS:

```text
wifi connect <SSID> <password>
wifi status
net
```

`wifi status` riporta canale, segnale, sicurezza, indirizzo assegnato e gateway. Usa il gateway mostrato lì per verificare la connettività locale; poi prova DNS e HTTPS:

```text
ping <gateway> 3
fetch https://example.com/
```

Annota se ogni comando riesce, fallisce o non è stato provato. Se il test iniziale riesce, un secondo tentativo su 5 GHz può usare un canale non-DFS supportato (36–48 o 149–165). I canali DFS e i 6 GHz sono fuori dal supporto descritto dai driver.

Per la stabilità, lascia la connessione attiva almeno 15 minuti e scarica un file di qualche decina di MB. Poi prova `wifi disconnect` e una nuova connessione, una password sbagliata seguita da quella giusta, e l'access point spento e riacceso.

## 3. Dati da riportare

Apri un issue usando il modulo **Wi-Fi hardware test** e includi modello del computer, modello della scheda, versione di justOS, output di `dev <id>`, righe pertinenti di `log 200`, e l'esito di scansione, connessione, DHCP, ping e HTTPS. Indica banda, canale e sicurezza dell'access point; se la scansione non vede reti, annota anche se eri vicino al router.

Non inserire password Wi-Fi. Prima di pubblicare, oscura SSID privati, indirizzi MAC e altri dati personali dai log. Il nome del computer, vendor/device e subsystem ID della scheda sono utili per riprodurre il problema.
