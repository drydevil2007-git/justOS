# Prova del Wi-Fi su hardware reale

`make test-wifi` verifica la stazione Wi-Fi del kernel con access point simulati; non inizializza la scheda PCIe vera. I driver `iwlwifi` e `rtw8852be` hanno log per ogni fase, ma non sono ancora stati verificati su schede reali. Questa procedura raccoglie i dati che servono per capire sia un avvio riuscito sia il primo passo che si ferma.

## Schede coperte dai driver

- **Intel `iwlwifi`**: AX200, AX201, AX210 e AX211, incluse le varianti CNVi/Killer elencate in `system/drivers/iwlwifi/README.md`.
- **Realtek `rtw8852be`**: RTL8852BE, PCI `10ec:b852` e `10ec:b85b`.

Le schede Wi-Fi USB e gli altri modelli non sono coperti da questi due driver.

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

Cerca i prefissi `iwlwifi:` o `rtw8852be:`. Il completamento atteso è `stage 10: Wi-Fi radio ... registered` per Intel e `stage 20: Wi-Fi radio ... registered` per Realtek. Se il driver si ferma prima, conserva anche le righe `stage N failed` e quelle immediatamente precedenti. `wifi status` indica se è stata registrata una radio fisica; una radio simulata viene descritta come `test radio over net<N>`.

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

## 3. Dati da riportare

Apri un issue usando il modulo **Wi-Fi hardware test** e includi modello del computer, modello della scheda, versione di justOS, output di `dev <id>`, righe pertinenti di `log 200`, e l'esito di scansione, connessione, DHCP, ping e HTTPS. Indica banda, canale e sicurezza dell'access point; se la scansione non vede reti, annota anche se eri vicino al router.

Non inserire password Wi-Fi. Prima di pubblicare, oscura SSID privati, indirizzi MAC e altri dati personali dai log. Il nome del computer, vendor/device e subsystem ID della scheda sono utili per riprodurre il problema.
