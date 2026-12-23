# amdgpu

Driver per le schede AMD Radeon RX 6000 (RDNA2): Navi 21 (RX 6800, 6800 XT,
6900 XT, 6950 XT), Navi 22 (RX 6700, 6700 XT, 6750 XT), Navi 23 (RX 6600,
6600 XT, 6650 XT) e Navi 24 (RX 6400, 6500 XT); e per la grafica RDNA2 dentro
i processori: Ryzen 6000 (Rembrandt), 7000 e 9000 da tavolo (Raphael), 7020
(Mendocino) e Steam Deck (Van Gogh). Anche per le RX 5000 (RDNA1): Navi 10
(RX 5600, 5700, 5700 XT), Navi 14 (RX 5300, 5500, 5500 XT) e Navi 12 (PRO
5600M). E per le RX 7000 (RDNA3): Navi 31 (RX 7900), Navi 32 (RX 7700 XT e
7800 XT) e Navi 33 (RX 7600), con la grafica dei Ryzen 7040 e 8040 (Phoenix,
Hawk Point). E per le Vega (GCN 5): Vega 10 (RX Vega 56 e 64), Vega 12 (PRO
Vega 16 e 20) e Vega 20 (Radeon VII), con la grafica dei Ryzen 2000 e 3000
(Raven, Raven 2, Picasso) e 4000 e 5000 (Renoir, Cezanne, Lucienne, Barcelo).
Gli ID PCI delle schede vengono da
`amdgpu_drv.c` di Linux; la grafica nei processori si riconosce dalla tabella
di discovery (GC 10.3.1, 10.3.3, 10.3.6, 10.3.7, 11.0.1 e 11.0.4).

## Cosa fa

1. Riconosce la scheda e tiene lo schermo che il firmware (GOP/VBIOS) ha
   acceso, col nome vero della scheda.
2. Mappa i registri (BAR 5) e legge quanta memoria video c'è.
3. Legge la tabella di discovery (64 KiB sotto la cima della memoria video,
   tramite `MM_INDEX`/`MM_DATA`): versione e indirizzi di ogni blocco IP. Se
   non si legge usa gli indirizzi noti dei Navi 2x.
   Poi accende i monitor (vedi sotto), sulle RX 6000 senza bisogno di
   firmware.
4. Carica i firmware da `sys:/system/firmware/amdgpu/`
   (`<chip>_{sos,smc,sdma,ce,pfp,me,mec,mec2,rlc}.bin`).
5. Fa vedere la memoria video ai due hub (GC e MM) tramite l'apertura di
   sistema, se il firmware non l'ha già fatto.
6. Se il sistema operativo sicuro del PSP non è già attivo, gli passa key
   database, tabella SPL, system driver e sOS tramite il bootloader.
7. Apre il ring del PSP, imposta la regione protetta (TMR, 4 MiB) e gli
   passa i firmware nell'ordine di Linux (SMC, SDMA0, CE, PFP, ME, MEC, parti
   dell'RLC, RLC_G), poi `AUTOLOAD_RLC`: l'RLC avvia il motore grafico.
8. Avvia il motore SDMA 0 con un ring in memoria video e gli fa scrivere
   `0xdeadbeef`: se il valore arriva la GPU esegue i comandi di justOS.
9. Avvia il motore grafico e il suo ring, prova un lavoro in uno spazio di
   indirizzi suo e offre la scheda ai programmi come `/dev/dri/renderD130`
   (radv e radeonsi di Mesa), fasi 9-11 in `src/engine.rs`.

Dentro un processore cambia questo: la memoria video è un pezzo di quella del
computer; il PSP e il gestore dei consumi li ha già avviati il firmware, quindi
la fase 6 non c'è e il PSP riceve solo l'indice (`*_toc.bin`), che dice quanto
dev'essere grande la regione protetta; se il PSP l'ha già avuta per i monitor,
il driver continua con lo stesso ring. Senza tabella di discovery si ferma.

Nelle RX 5000 (GC 10.1) cambia questo: alcuni registri sono altrove
(`src/gc101.rs`), i due motori SDMA hanno ciascuno il suo firmware, la regione
protetta è grande quanto dice l'indice dentro `*_sos.bin`, e le unità di
calcolo mancanti vanno tolte da chi aspetta le risposte della cache. Le Navi 14
usano i file `*_wks.bin` per il processore dei comandi, tranne le RX 5500 più
recenti. I ritardi di campionamento dei contatori di prestazioni (SPM), che
Linux imposta, qui non ci sono: servono solo a chi misura le prestazioni.

Nelle RX 7000 e nei Ryzen 7040 e 8040 (GC 11) cambia di più (`src/gc110.rs`):

- i registri sono in gran parte altrove, e senza tabella di discovery il
  driver si ferma;
- non c'è più il processore CE; nelle schede PFP, ME e MEC sono di un tipo
  nuovo (RS64), con un codice e uno stack per ogni parte, e il driver dice loro
  da dove partire; nei Ryzen sono ancora del tipo vecchio;
- il PSP riceve anche il firmware dello scheduler (MES), che l'avvio pretende
  ma che justOS non usa, e quello dell'IMU, che accende il motore grafico; nei
  Ryzen è il gestore dei consumi che glielo chiede;
- sulle RX 7900 e 7600 il firmware del gestore dei consumi va caricato prima
  di chiedere la regione protetta;
- l'hub della memoria del motore grafico si prepara solo dopo l'avvio;
- i firmware sono `gc_11_0_*.bin`, `sdma_6_0_*.bin` e `smu_13_0_*.bin`.

I Ryzen AI 9 (Strix Point, GC 11.5.0, Radeon 880M e 890M) sono come i Ryzen
7040, con l'hub della memoria quattro registri più avanti, i valori iniziali
delle schede e i loro firmware (`gc_11_5_0_*.bin`, `sdma_6_1_0.bin`). Gli altri
Ryzen AI (GC 11.5.1 e 11.5.2) no: i sorgenti da cui viene questo codice (Linux
6.8) non li conoscono.

Non sono offerti ai programmi GDS e OA (il transform feedback di Mesa
probabilmente li vuole: non verificato), le code compute e MES e l'opzione
`CONFORMANT_TRUNC_COORD`. Le velocità dichiarate sono quelle nominali.

Nelle Vega e nei Ryzen da 2000 a 5000 (GC 9) cambia questo (`src/gc090.rs`):

- solo i Ryzen 4000 e 5000 hanno la tabella di discovery; per gli altri gli
  indirizzi dei blocchi sono quelli di Linux, e la dimensione del motore
  grafico viene da `*_gpu_info.bin` o, sulla Radeon VII, dal BIOS video;
- il PSP non avvia niente da solo: il driver ferma l'RLC, gli dà lo stato
  iniziale e lo riavvia, poi avvia il processore dei comandi;
- il motore SDMA ha registri suoi e passa dall'hub MM, non da quello grafico;
- nei Ryzen il PSP non vuole nessun indice, e il driver chiede al gestore dei
  consumi di accendere l'SDMA e di non spegnere il motore grafico;
- su Vega 10 e 12 il firmware del gestore dei consumi si carica solo se non
  gira già;
- i tempi li conta l'RLC col clock di riferimento del BIOS video (27 MHz sulle
  schede, 25 MHz sui Ryzen 2000 e 3000), non a 100 MHz.

Le tabelle delle pagine sono sempre semplici, a 4 livelli: Linux su GC 9 ne usa
di più compatte, quindi qui le traduzioni possono costare un po' di più. I
Vega 20 per i server (MI50, MI60) sono trattati come la Radeon VII; più schede
unite tra loro (XGMI) no. Mancano le stesse cose delle RX 7000.

## I monitor

`src/heads.rs` dà al kernel le uscite, le misure e la disposizione dei
monitor; `src/dcn.rs` e `src/dcn_out.rs` guidano il motore video, `src/dce.rs`
la parte che le schede con DCE hanno diversa.

| Motore | Schede |
| --- | --- |
| DCE 6 | HD 7700, 7800 e 7900, R7 240, 250 e 265, R9 270 e 280 (Cape Verde, Pitcairn, Tahiti, Oland) |
| DCE 8 | R7 260, 260X, 360 (Bonaire), R9 290, 390 (Hawaii), grafica dei processori Kaveri, Kabini e Mullins |
| DCE 10.0 | R9 285, 380, 380X (Tonga), R9 Fury, Nano (Fiji) |
| DCE 11.0 | Grafica dei processori Carrizo, Bristol Ridge e Stoney |
| DCE 11.2 | RX 400 e 500 (Polaris 10, 11, 12), grafica Vega M dei Core Kaby Lake-G |
| DCE 12.0, 12.1 | RX Vega 56 e 64, Radeon VII (Vega 10, 12, 20) |
| DCN 1.0 | Ryzen 2000 e 3000 con grafica Vega (Raven, Picasso) |
| DCN 2.0 | RX 5000 (Navi 10, 12, 14) |
| DCN 2.1 | Ryzen 4000 e 5000 con grafica Vega (Renoir, Cezanne) |
| DCN 3.0.0, 3.0.2, 3.0.3 | RX 6000 |
| DCN 3.0.1 | Van Gogh |
| DCN 3.1.2 – 3.1.6 | Ryzen 6000 e 7000 con grafica integrata (Rembrandt, Phoenix, Raphael, Mendocino) |
| DCN 3.2.0, 3.2.1 | RX 7000 (Navi 31, 32, 33) |
| DCN 3.5.0 | Ryzen AI 9 (Strix Point) |

- Le uscite e i programmi che accendono i trasmettitori vengono dal BIOS
  video (byte-code ATOM, `src/atom.rs`), cercato nella tabella ACPI `VFCT`,
  all'inizio della memoria video e nella memoria flash della scheda.
- HDMI e DVI (anche HDMI 2.0 a 600 MHz con SCDC), DisplayPort con
  addestramento del collegamento, schermi eDP; EDID via I2C e AUX.
- Più monitor su una presa DisplayPort (MST, `src/hub.rs`): un hub, un dock o
  una fila di monitor, fino a quattro per presa e quante sono le pipe in
  tutto, ognuno col suo suono. I messaggi per l'hub sono quelli di
  `intelgpu` (`mst.rs`). Un hub con un monitor solo resta un collegamento
  normale. Provato solo con un hub finto.
- Finché la disposizione chiesta è quella del firmware non si tocca niente;
  poi il desktop sta in un framebuffer del driver (64 o 96 MiB).
- Le schede fino alle Vega, Raven e Picasso non hanno la tabella di discovery: si
  riconoscono dal numero PCI. Prima delle Vega il BIOS video ha le tabelle dei
  connettori, dei pin e dei clock nel formato vecchio, che il driver legge a
  parte. Con DCE anche i tempi del monitor li imposta un programma
  del BIOS video, come in Linux. I DPP di Raven e Picasso restano a metà di DISPCLK sopra i 400 MHz, se il
  firmware non ne usa già uno a clock pieno: un monitor 4K a 60 Hz può
  ricevere una misura più bassa.
- Con DCE 6, 8, 10.0 e 11.0 i trasmettitori non hanno un PLL loro: ce ne sono tre
  (due con 11.0, Kabini e Mullins) per tutte le uscite, e i divisori li calcola il driver
  (`src/dce_pll.rs`). Due monitor con lo stesso clock ne dividono uno; se i
  PLL finiscono, il monitor in più resta spento e il registro lo dice. L'HDMI
  arriva a 300 MHz (4K a 30 Hz).
- Da DCN 3.1 in poi i trasmettitori li guida un microcontrollore (DMUB,
  `src/dmub.rs`). Il suo firmware lo può caricare solo il PSP, quindi anche su
  queste schede il driver apre il ring del PSP (sulle RX 7000 avviando prima
  il sOS, se dorme) e gli passa l'indice (TOC), la regione protetta e il
  firmware `*_dmcub.bin`. Succede all'avvio, anche se la disposizione resta
  quella del firmware. Se manca un file non si tocca niente e il registro
  dice quale.
- Le porte USB-C di queste schede vanno come DisplayPort se l'adattatore è
  in quella modalità. Niente USB4 né Thunderbolt. Con i firmware DMUB
  4.0.0 – 4.0.10 su DCN 3.1.2 e 3.1.4 non si sa quante linee ha la porta.
- Su DCN 3.5 il microcontrollore potrebbe addormentare da solo il motore
  video (IPS): il driver glielo vieta, quindi si consuma un po' di più. Il
  clock di riferimento dei DisplayPort è quello che il BIOS video dichiara;
  Linux lo chiede anche all'SMU.
- I registri di `src/dcn_regs.rs` sono generati da `gen/dcn_regs.py` a
  partire dalle intestazioni di Linux (licenza MIT).

I test usano una scheda finta che rifiuta i registri sconosciuti e un BIOS
finto: dicono che la sequenza è quella voluta, non che un monitor si accenda.
Con `AMDGPU_FIRMWARE=<cartella>` leggono anche i file di firmware veri.

Ogni passo scrive `amdgpu stage N` nel registro di sistema (`log save` lo
copia su una chiavetta).

## Cosa manca

- Le code compute e SDMA per i programmi, gli interrupt (IH), il reset, la
  gestione dei consumi, il video.
- Il motore grafico delle altre generazioni AMD, e di quelle che
  conosce lo spegnimento tra un lavoro e l'altro (GFXOFF).
- I monitor delle schede prima di GCN (HD 6000 e precedenti), con DCN 3.5.1 e
  3.6 (gli altri Ryzen AI) e con DCN 4 (RX 9000): lì resta lo schermo del
  firmware. I registri di questi motori non sono nelle fonti usate (Linux
  6.8).
- Il suono sui monitor accesi dal firmware e, su alcune grafiche integrate,
  il risveglio della funzione audio quando dorme.
- DisplayPort DSC, HDR, frequenze sopra quelle che i clock del firmware
  reggono; un secondo adattatore AMD tiene lo schermo del firmware.

## Le altre schede AMD

Tutte le altre schede video AMD (GCN più vecchie, RDNA4 / RX 9000 e le
grafiche degli altri Ryzen AI) sono prese dalla regola `pci-vendor 1002 03`: il driver
legge la generazione dalla tabella di discovery, tiene lo schermo del firmware col nome giusto e
accende i monitor se conosce il motore video, ma non avvia il motore grafico.

Non è ancora stato provato su hardware.

## Struttura

- `src/hw.rs` (libreria `amd_gpu`, testata sul computer di sviluppo): tabella
  dei chip, registri, parsing della discovery e dei firmware, comandi PSP,
  pacchetti SDMA.
- `src/atom.rs`, `src/dcn*.rs`, `src/dmub.rs` (stessa libreria): BIOS video e monitor.
- `src/main.rs`: il driver, con le fasi sopra; `src/heads.rs`: i monitor per
  il kernel; `src/engine.rs`: il motore grafico.
