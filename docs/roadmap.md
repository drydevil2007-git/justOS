# Roadmap: un justOS che si usa come Windows e macOS

L'obiettivo è «zero attrito»: chi arriva da Windows o da macOS deve trovare
le cose dove se le aspetta, senza terminale e senza configurare niente. Questo
documento dice, per ogni area, **cosa c'è oggi**, **cosa manca**, con quali
**interfacce** (chiamate di sistema, IPC, librerie) e in che **ordine** farlo.
Le stime sono oneste: alcune cose sono settimane, altre anni, una non si può
fare.

Legenda: ✅ fatto · 🟡 in parte · ⬜ da fare · ⛔ non realizzabile.

## Le basi comuni

Quasi tutto quello che segue ha bisogno di tre fondamenta che oggi mancano o
sono minime. Vanno fatte per prime.

### 1. IPC: porte di messaggi ✅

I programmi e i servizi del kernel si parlano con **porte** (sul modello
delle porte Mach di macOS e di Fuchsia, ma piccole): `kernel/src/ipc.rs`,
chiamate 31–36 in `justdk::syscall`, libreria `justrt::ipc`.

| Chiamata | Cosa fa |
|---|---|
| `PORT_CREATE(name) -> handle` | crea una porta; un nome (`just.notify`) la rende trovabile, senza nome è privata |
| `PORT_LOOKUP(name) -> handle` | un handle per inviare a una porta con nome |
| `PORT_SEND(handle, buf, len)` | mette in coda un messaggio (fino a 64 KiB, 64 in coda) |
| `PORT_RECV(handle, buf, cap, timeout, info)` | riceve da una porta propria; `info`: lunghezza, pid del mittente (garantito dal kernel), handle per la risposta |
| `PORT_CALL(handle, req, len, resp, cap)` | richiesta e risposta in una volta, con una porta di risposta privata |
| `PROC_NAME(pid, buf, cap)` | il nome di un processo (chi ha inviato un messaggio) |

Riceve solo chi ha creato la porta; inviare può chiunque ne abbia un
handle. Le porte si contano: quando il proprietario termina la porta sparisce
e chi invia riceve `Closed`; se un servizio termina senza rispondere, chi
aspettava la risposta riceve `Closed` invece di restare bloccato. Le attese
si accorgono di un Ctrl+C. Il primo servizio è `just.notify` nel kernel
(`{"title": …, "text": …}` mostra una notifica); `ports` nella shell elenca
le porte con nome, `ipc test` le prova (anche in `make test`).

Con l'identità delle app, un'app nella sandbox può creare solo porte con il
proprio nome (`<app_id>` o `<app_id>.*`); i nomi `just.*` restano al
sistema. Ancora da fare: allegare handle qualsiasi ai messaggi (oggi viaggia
solo quello della risposta).

### 2. Identità delle app e sandbox ✅

Ogni app installata ha un `app_id` (`kernel/src/sandbox.rs`, chiamate 37–39
in `justdk::syscall`, libreria `justrt::app`):

- le app native in `sys:/apps` lo prendono dalla chiave `app_id=` del loro
  `<nome>.info` (altrimenti `dev.justos.<nome>`); un programma che esegue
  codice altrui può diventare un'app con `APP_ENTER`; i processi figli
  ereditano l'app del padre. Gli id sono minuscoli e `just.` è riservato.
- file: la propria cartella `sys:/home/.apps/<app_id>` (anche la cartella di
  partenza), in sola lettura i caratteri, i certificati, i suoni e le app;
  le cartelle della home (Documenti, Immagini, Musica…) e gli altri dischi
  solo con un permesso (`files:Immagini`, `files:ram:`); tutto il resto è
  negato con `Denied`.
- il selettore di file del sistema (`PICK_FILE`, un *portale* come in Flatpak
  e nella sandbox di macOS) gira fuori dall'app: il file scelto dall'utente
  diventa accessibile all'app per il resto della sua vita, senza altri
  permessi.
- dispositivi (fotocamera, microfono, posizione), rete e notifiche: si
  chiedono al servizio `just.permissions` (`{"request": "camera"}` →
  `{"granted": …}`).

Di base un'app non ha nessun permesso: il manifest dichiara solo che cosa
potrà chiedere. La prima volta il sistema chiede con una finestra al centro
dell'app, come su un telefono (Consenti / Solo questa volta / Non
consentire, con Non consentire scelto all'inizio ed Esc); la chiamata
aspetta la risposta. Un no vale per questa volta e la volta dopo si chiede
di nuovo; due no di fila restano finché non si cambia in Impostazioni. Le
risposte stanno in `sys:/system/permissions.json`. *Impostazioni → Privacy*
le mostra per app e per permesso, le cambia e le dimentica; dal terminale
lo fa `perms`. Senza interfaccia grafica le richieste nuove
sono negate con un suggerimento (`perms allow <app> <permesso>`). `sandbox
test` prova tutto (anche in `make test`). Disegno salva in Immagini (dopo il
permesso) e con Ctrl+Maiusc+S / Ctrl+O usa il selettore; 2048 e Serpente
tengono il record nella propria cartella.

Limiti onesti: i programmi Linux e Windows non sono nella sandbox per i
file (girano come programmi di sistema); per fotocamera e microfono hanno
un'identità (`linux.firefox-esr`, con nome e icona dal `.desktop`) e
`sandbox::device_allowed`, che vale per il microfono (PulseAudio) e la
webcam (`/dev/video0`, V4L2); per la posizione c'è il permesso ma non
ancora un driver; il file
scelto nel selettore vale solo finché l'app resta aperta.

### 3. Grafica accelerata

Oggi il desktop disegna tutto con il processore (`justgfx`), con
aggiornamenti per rettangoli sporchi e animazioni a tempo: fluido a
1024×768 e 1080p su una macchina moderna, ma il processore lavora per ogni
pixel. Driver video: `bochsvga`, `virtiogpu`, `vmsvga`, `cirrus` e il
framebuffer UEFI, tutti senza accelerazione 3D. Per i programmi che
vogliono il 3D c'è Mesa con llvmpipe (OpenGL) e lavapipe (Vulkan), che
disegnano con il processore: bastano ai programmi Windows con Direct3D o
OpenGL leggeri, non ai giochi recenti. Il kernel non attiva ancora AVX
(salva solo lo stato SSE nei cambi di thread e nei segnali), quindi
llvmpipe lavora a 128 bit.

## 1. Grafica e desktop

| Cosa | Stato |
|---|---|
| Compositore con rettangoli sporchi, sfocatura, ombre, animazioni a tempo | ✅ (via processore) |
| 60 fps nelle animazioni | 🟡 sì a risoluzioni normali; non garantito in 4K e 5K (in QEMU senza KVM, a 5120×2880: 20-24 ms in media per fotogramma, fino a 66) |
| 120 Hz, VRR | ⬜ |
| HiDPI (scala 2×) | ✅ automatica da 2560×1440, o scelta nelle Impostazioni; provata fino a 5120×2880 in QEMU (VGA con `vgamem_mb=128`, `virtio-vga`), non su un monitor 5K vero |
| Più monitor | ✅ con `virtiogpu`: principale, disposizione, *Duplica*, collegamento a caldo |
| Barra dinamica (dock, launchpad, centro di controllo con Wi-Fi e Bluetooth, blocco con PIN, volume, notifiche, musica, spegnimento) | ✅ vetro sfocato solo sopra lo sfondo; sopra le finestre è scuro opaco |
| Finestre: cornice chiara, 8 maniglie, genio nella barra, doppio clic per ingrandire, schermo intero con la barra nascosta | ✅ |
| Centro notifiche con cronologia e *Non disturbare* | ✅ |
| Ricerca globale (app, file, impostazioni, calcoli) con Ctrl+Spazio | ✅ |
| Snap delle finestre (metà, quarti, tutto schermo) da mouse e tastiera | ✅ |
| Desktop virtuali e vista d'insieme (F3) | ✅ fino a sei, con trascinamento delle finestre |
| Gesti del touchpad | 🟡 touchpad I²C di precisione (`i2chid`): tocco, due e tre dita, scorrimento anche orizzontale, trascinamento; mancano tre dita per desktop e vista d'insieme |

**Librerie e interfacce.** `justgfx` (disegno), `gui/wm.rs` (`App`,
`Window`), `gui/desktop.rs` (compositore e shell); per i programmi le
chiamate `WIN_CREATE`/`WIN_PRESENT`/`WIN_EVENT`.

**Passi.**

1. ~~**Desktop virtuali**~~ fatto: `Window::space`, la vista d'insieme
   disegna ogni finestra una volta con `Window::snapshot` e la scala.
2. ~~**HiDPI**~~ fatto: `Canvas` misura in unità con 1 o 2 pixel per unità,
   l'atlante dei caratteri esiste anche a 2× (`gen_fonts.py --sharp`), icone
   e sfondi sono ridotti dagli originali; i programmi chiedono la scala con
   `WIN_SCALE` e `WIN_PRESENT` riceve buffer a 2×. Restano scale frazionarie
   (125%, 150%) e una scala per ogni schermo.
3. ~~**Più monitor**~~ fatto: un driver con più uscite le dichiara con
   `display_heads` (le uscite e lo schermo diviso fra loro) e
   `display_changed` (un monitor collegato o staccato); `virtiogpu` lo fa
   con `GET_DISPLAY_INFO`, una sola risorsa per tutti i monitor e un
   `SET_SCANOUT` per ognuno. `dev::display` mette i monitor uno accanto
   all'altro o li duplica; la scrivania ha una lista di monitor, uno
   principale con l'orologio e il dock, e massimizza, aggancia e apre le
   finestre sul loro monitor. Restano monitor di risoluzioni diverse (e una
   scala per ognuno), disposizioni non in fila (uno sopra l'altro) e un
   driver nativo con più uscite.
4. **Accelerazione** (molti mesi): prima `virtio-gpu` con *virgl* (OpenGL
   tramite l'host, buona per le macchine virtuali), poi un driver nativo.
   Su hardware vero l'unica strada realistica è portare i driver DRM di
   Linux (i915/amdgpu: milioni di righe) dietro uno strato di compatibilità,
   oppure Mesa con un backend per justOS. È il lavoro più grande della lista.
   Scritti, da provare su schede vere: `intelgpu` (Broadwell–Raptor Lake) e
   `amdgpu` (RX Vega, RX 5000, 6000 e 7000), con le interfacce i915 e amdgpu per Mesa.
5. **Gesti**: ~~driver I²C-HID multi-touch~~ fatto (`i2cdw`, `i2chid`,
   `libs/justi2c`), con tocchi, due dita per scorrere e clickpad. Restano
   tre dita per la vista d'insieme e per cambiare desktop
   (~~scorrimento orizzontale~~ fatto).

## 2. Compatibilità con le app

| Cosa | Stato |
|---|---|
| Browser | ✅ Firefox ESR, di serie e in italiano, sullo strato Linux |
| WebGL, DRM (Widevine) | 🟡 / ⛔ WebGL in Firefox con llvmpipe, cioè disegnato dal processore |
| Negozio grafico con installazione in un clic | ✅ (`sys:/store`, pacchetti `.app`) |
| Aggiornamenti delle app in background | ✅ indice firmato Ed25519, servizio `just.updates`, sezione Aggiornamenti del Negozio |
| Permessi in stile mobile | ✅ nessuno di base; cartelle, dischi, fotocamera, microfono, posizione, rete, notifiche (`just.permissions`) |
| Pacchetti Debian (`.deb`) | ✅ con le dipendenze dall'archivio di Debian, come `apt install ./file.deb`: indice firmato (RSA ed Ed25519, chiavi di `debian-archive-keyring`), file controllati con SHA-256; `deb get <nome>` nel Terminale (`kernel/src/apt.rs`, `libs/justdeb`) |
| Programmi Linux (ELF) | ✅ statici e dinamici con la glibc di Debian, finestre Wayland, GTK 3, Firefox ESR; in italiano, con la localizzazione `it_IT.UTF-8` e le traduzioni (`kernel/src/linux`, `make test-linux`, `make test-gtk`) |
| Programmi Windows (PE) | 🟡 Wine 10 per i programmi a 64 e a 32 bit, console e finestre, di serie nell'immagine di disco (doppio clic su un `.exe`); OpenGL, Direct3D 9/10/11/12 e Vulkan disegnati dal processore (Mesa llvmpipe e lavapipe, `make test-win3d`); .NET con Wine Mono e HTML con Wine Gecko; caratteri con le misure di quelli di Windows; provati 7-Zip, PuTTY, Notepad++. AVX e AVX-512 attivi nel kernel (XSAVE); manca l'accelerazione vera, che vuole una scheda video con driver 3D; `winrun` per i programmi semplici e nel CD live |
| Android (DEX/APK) | 🟡 `dalvik`, programmi semplici anche con layout XML e risorse (`resources.arsc`); l'Android Translation Layer per le altre; driver binder e `/dev/ashmem` per il sistema Android vero (`kernel/src/linux/binder.rs`, `ashmem.rs`) |

**Il browser.** justOS non ha un motore web suo: il browser è Firefox ESR,
quello di Debian, che gira senza modifiche sullo strato Linux (librerie
condivise, thread, `mmap`, socket, finestre Wayland). Senza accelerazione
grafica disegna in software; WebGL funziona con Mesa llvmpipe, anche lui
nel processore, quindi va bene per le pagine, non per i giochi 3D.

**Widevine non si può avere**: Google lo concede solo ai produttori di
browser e sistemi con cui ha un contratto, ed è un binario chiuso per
Windows/macOS/Linux/Android. Senza, Netflix, Disney+ e simili non
riprodurranno video in alta definizione (alcuni per nulla). È un limite da
dichiarare, come per ogni sistema non commerciale.

**Negozio e aggiornamenti.** Fatto:

1. ✅ un indice remoto firmato: `make updates` scrive `index.json` (numero
   di serie, versione, URL, SHA-256 e dimensione di ogni app) e la sua
   firma Ed25519 (`justtls::ed25519`); `scripts/publish-updates.sh` lo
   pubblica sul ramo `updates` del repository. justOS rifiuta un indice con
   una firma sbagliata o un numero di serie più vecchio dell'ultimo visto;
2. ✅ il servizio `just.updates` (`kernel/src/appupdate.rs`) controlla una
   volta al giorno, scarica in background e sostituisce un'app quando è
   chiusa; le app installate da GitHub si confrontano con l'ultima release;
3. ✅ i permessi dichiarati nel manifest (`permissions=camera,files:Immagini`
   nel file `info`) sono mostrati nella pagina del Negozio, senza darli:
   l'app li chiede quando le servono; un aggiornamento che ne chiede di
   nuovi aspetta il consenso.

Manca: la firma anche per i programmi Linux e Windows (oggi solo HTTPS) e
il ritorno alla versione precedente.

**Pacchetti Debian.** Un `.deb` prende da solo quello che gli manca
dall'archivio di Debian 13 (vedi `compat.md`, "Pacchetti Debian"). Manca:
gli aggiornamenti dei pacchetti installati (un `deb upgrade`), il controllo
delle autofirme e delle revoche delle chiavi, lo `.xz` (oggi `.gz` o
l'indice non compresso: per questo `trixie-updates` e `trixie-security`,
che hanno solo lo `.xz`, si saltano), gli altri componenti (`contrib`, `non-free`) se non
aggiunti a mano, e il ritorno indietro del risolutore quando una scelta
avida porta a un vicolo cieco.
## 3. Plug and play

| Cosa | Stato |
|---|---|
| USB (UHCI, OHCI, EHCI, xHCI), tastiera, mouse, tavoletta, chiavette | ✅ |
| Dischi SATA, NVMe, virtio, schede SD | ✅ |
| Chiavette, schede e dischi di Windows: FAT12/16/32, exFAT e NTFS in lettura e scrittura (anche i file compressi e sparsi di NTFS) | ✅ provati con i volumi fatti dagli strumenti di Linux e con `fsck` su quello che scrive justOS |
| Ethernet (e1000, igb, rtl8139/8169, pcnet, virtio-net) con DHCP | ✅ |
| Audio (AC'97, HD Audio) | ✅ riproduzione, con un mixer per suoni di sistema e programmi; registrazione dall'ingresso HD Audio |
| Audio dei programmi Linux e Windows (PulseAudio) | ✅ riproduzione e registrazione (Firefox, Wine, `paplay`, `parec`), microfono con il suo permesso; mancano la memoria condivisa e gli eventi |
| Collegamento a caldo dell'audio (cuffie) | 🟡 le cuffie Bluetooth prendono il suono quando si collegano e lo ridanno alle casse quando vanno; il jack delle cuffie no |
| Adattatori USB-Ethernet | 🟡 CDC-ECM/NCM e RNDIS (`usbnet`), Realtek RTL8152/8153/8156 e ASIX AX88179 (`usblan`): provati su dispositivi emulati, da provare sui veri |
| Ethernet Atheros/Killer (`alc`), Marvell Yukon 2 (`msk`), Broadcom NetXtreme (`bge`), Aquantia AQtion (`aq`) | 🟡 provato su modelli emulati dei chip, da provare sulle schede vere |
| Macchine virtuali Hyper-V (`hyperv`): dischi, rete, tastiera e mouse | 🟡 provato su un modello in QEMU, da provare su Hyper-V |
| Wi-Fi | 🟡 stazione, WPA2/WPA3 (anche miste WPA/WPA2), WPA2/WPA3-Enterprise (PEAP, TTLS), servizio e interfaccia provati con un simulatore; i driver di Intel AX200/AX201/AX210/AX211 e della Realtek RTL8852BE sono scritti, da provare sulle schede |
| Bluetooth | 🟡 driver `btusb` (Realtek RTL8852BU con il firmware), tastiere e mouse BR/EDR e LE, cuffie e casse (A2DP con SBC); tasti e volume (AVRCP), microfono (HFP con SCO); provato su un controller emulato |
| Sospensione in RAM | ✅ S3, con tutti i driver inclusi; s2idle per i portatili senza S3 (Modern Standby) |
| Batteria e temperatura | ✅ interprete AML `justaml`, embedded controller, GPE |

**Wi-Fi.** Ogni famiglia di schede (Intel iwlwifi, Realtek, MediaTek,
Broadcom) ha un driver da decine di migliaia di righe e un firmware binario
da caricare; poi servono WPA2/WPA3 (il supplicant: handshake a 4 vie, SAE).
Piano: prima la **Realtek RTL8852BE** (Wi-Fi 6, quella del computer su
cui justOS si usa ogni giorno), poi **Intel** (AX200, AX201, AX210, AX211:
le schede della maggior parte dei portatili), poi MediaTek, sempre con il
firmware ufficiale ridistribuibile. Fatto: la stazione in Rust (`justwifi`: frame 802.11,
ricerca, reti aperte, WPA2-PSK, WPA3-SAE anche hash-to-element, PMF, CCMP,
rinnovo della chiave di gruppo, reti miste WPA/WPA2 con la chiave di gruppo
TKIP, WPA2/WPA3-Enterprise 802.1X con EAP-PEAP/MSCHAPv2 ed EAP-TTLS
(MSCHAPv2 o PAP) dentro un tunnel TLS 1.2, il certificato del server
controllato con il dominio o ricordato al primo accesso come fanno Windows e
Android: le reti di università e aziende, eduroam compresa), provata con i vettori di prova degli
standard e con un simulatore di access point (`make test-wifi`); il comando
`wifi` del terminale, il servizio `just.net` (per i programmi di sistema),
le reti in Impostazioni › Wi-Fi e nel riquadro del centro di controllo, le
reti conosciute con la connessione automatica. Il driver
`rtw8852be` carica il firmware, imposta MAC, baseband e radio con le
tabelle del file del firmware, cambia canale, riceve e trasmette e
registra la radio; non è ancora provato sulla scheda vera. Il driver
`iwlwifi` (Intel) accende la scheda, carica il firmware (con il PNVM sulle
AX210/AX211), imposta i contesti MAC, PHY e link, aggiunge le stazioni e
le code e registra la radio; anche lui da provare sulla scheda. Da fare: le
calibrazioni della radio, le tabelle della potenza di trasmissione, il
controllo della velocità del firmware, la coesistenza con il Bluetooth e
il risparmio energetico. Le password delle reti
stanno in un file di sistema che le app non leggono, cifrate con AES-GCM
sotto una chiave della macchina (`sys:/system/machine.key`, casuale): chi
copia solo `wifi.json` non le legge, ma chi legge tutto il disco sì, perché
justOS non usa il TPM e il Wi-Fi si collega prima del login, quando la
password dell'utente non c'è ancora.

**Bluetooth.** In parte: `btusb` per i controller USB (la classe
standard e i Realtek, con la patch del firmware caricata come fa `btrtl`),
nel kernel HCI, L2CAP, l'associazione (SSP, SMP Secure Connections), SDP,
GATT, HID classico e HID su GATT, l'audio A2DP (AVDTP, il codec SBC in
`justsbc`, le cuffie come uscita del mixer), AVRCP (tasti e volume
assoluto) e HFP (il microfono delle cuffie su RFCOMM e SCO); il servizio `just.bluetooth`, il comando
`bt`, *Impostazioni → Bluetooth* e il riquadro del centro di controllo.
Provato con `make test-bt` su un RTL8852BU emulato (vedi
[driver](driver.md#bluetooth)); sul chip vero e con cuffie vere va
ancora provato. Mancano altri codec (AAC, aptX, mSBC).

**Batteria e temperatura.** Fatto: justOS esegue l'AML del firmware con il
suo interprete, `justaml` (scritto da zero, provato con le tabelle di sette
portatili veri e di QEMU), e da lì legge batteria, alimentatore, coperchio
e temperature; gli eventi arrivano dai GPE e dall'embedded controller.
Vedi [architettura](architettura.md#acpi-e-aml).

**Sospensione.** Fatto: S3 dal menu, dal tasto di sospensione, dal
coperchio e con `suspend` nel Terminale; il risveglio passa dal vettore
della FACS al trampolino dei processori secondari, poi `_WAK`, PCI,
interruzioni, processori e dispositivi. Ogni driver incluso ha i suoi
hook (`power_hooks`, vedi [driver](driver.md#sospensione)); al risveglio
c'è la schermata di blocco. Provata in QEMU su PIIX4, Q35 e UEFI, con
due processori, con ogni disco, scheda di rete, controller USB, scheda
audio, lettore SD e schermo che QEMU emula. Fatta anche s2idle (i portatili
recenti senza S3): dispositivi fermi, schermo nero, `_DSM` del Modern
Standby, processori in MWAIT, risveglio dal tasto di accensione, dal
coperchio, dalla tastiera PS/2 o dalla sveglia; provata in QEMU con
tutti e tre. Mancano: la prova su portatili veri, il risveglio dai
pulsanti GPIO dei computer ACPI ridotti (GED), la retroilluminazione
spenta (oggi lo schermo è solo nero) e lo stato dei dispositivi PCI che
il firmware non ripristina da sé (`_PS0`/`_PS3`, D3cold).

## 4. File manager e ricerca

| Cosa | Stato |
|---|---|
| File: risorse, cartelle, apertura con l'app giusta, rinomina, Cestino | ✅ |
| Anteprime (miniature di immagini) | ✅ nelle Foto e in File (QOI, PNG, JPEG, GIF), fatte da un thread a parte |
| Schede | ✅ Ctrl+T, Ctrl+W, Ctrl+Tab |
| Trascinamento tra finestre | ✅ File, Terminale, Editor, dock (Cestino e app), programmi con `WIN_DROPS` |
| Selezione multipla | ✅ Ctrl+clic, Maiusc+clic, Ctrl+A |
| Ricerca globale istantanea | ✅ per nome, per la home |
| Ricerca nel contenuto dei file | ✅ file di testo della home in Ctrl+Spazio, con la riga trovata, un po' per fotogramma |

**Passi.**

1. ~~**Schede in File**~~ fatto.
2. ~~**Anteprime**~~ fatto per le immagini: in File le miniature le fa un
   thread (`gui/thumbs.rs`) che legge il file a pezzi, lo decodifica e lo
   rimpicciolisce per media delle aree; una cache di 8 MiB le tiene per
   percorso, dimensione e data. Manca: la prima pagina dei testi, *Quick
   Look* con la barra spaziatrice.
3. ~~**Trascinamento**~~ fatto: i file trascinati fuori da File li porta il
   desktop (`gui/dnd.rs`), con l'icona sotto il puntatore; la finestra sotto
   li riceve (`App::drop_files`) e illumina dove andrebbero. Dentro un
   volume si spostano, verso un altro si copiano; Ctrl o Alt copia sempre,
   Maiusc sposta sempre; un nome già usato diventa «foto 2.qoi»; una
   cartella non va mai dentro sé stessa. Sul Terminale si scrivono i
   percorsi, sull'Editor si apre il file, sull'icona del Cestino si
   cestinano, su quella di un'app si aprono con lei. I programmi creano la
   finestra con `WIN_DROPS`, ricevono `WIN_EV_DROP` e leggono i percorsi
   con `WIN_DROPPED`: la sandbox lascia leggere (non scrivere) i file
   rilasciati. Prova automatica: `dnd test`. Manca: trascinare *verso* File
   da un programma, e il rettangolo di selezione.
4. **Indice** (1 mese): un servizio che tiene un indice dei nomi e delle
   parole dei file di testo, aggiornato dal file system (JustFS segnala le
   scritture a un osservatore: nuova chiamata `WATCH(path)`); la ricerca di
   Ctrl+Spazio lo interroga invece di leggere la home. Intanto la ricerca
   nel contenuto legge i file di testo mentre la si usa, qualche
   millisecondo per fotogramma, e tiene i testi letti finché è aperta.

## 5. Aggiornamenti e sicurezza

| Cosa | Stato |
|---|---|
| Avviso di una nuova versione (release di GitHub) | ✅ |
| Aggiornamento atomico con ritorno indietro | ✅ due slot di sistema, prova e conferma, ritorno automatico (`make test-update`) |
| Password con sale e 20 000 passaggi di SHA-256, blocco automatico | ✅ |
| Richieste di permesso (fotocamera, microfono, cartelle) | ✅ |
| Avvio sicuro (Secure Boot) | ✅ shim firmato da Microsoft, chiave di justOS registrata con MokManager, kernel e driver di avvio firmati Ed25519 ([avvio sicuro](avvio-sicuro.md), `make test-secureboot`); il volume di sistema non è ancora verificato |

**Aggiornamenti atomici A/B.** Fatto (vedi
[architettura](architettura.md#aggiornamenti-del-sistema-ab)): il kernel e
il pacchetto di avvio con tutti i driver del sistema stanno in due slot
nella partizione EFI (`JUSTOS/SLOTA.BIN`, `SLOTB.BIN`), `JUSTOS/BOOT.CTL`
dice quale avviare.

1. L'aggiornamento arriva dall'indice firmato (`make updates` vi mette
   l'immagine di slot) e si scrive nello slot inattivo. Il sistema lo
   rilegge e ne verifica lo SHA-256.
2. Lo slot nuovo diventa attivo con due tentativi, che JustBoot (BIOS e
   UEFI) consuma uno per avvio.
3. Il sistema nuovo, se gira per 15 secondi, si dichiara buono. Un panic
   durante la prova riavvia la macchina; con i tentativi finiti JustBoot
   torna all'altro slot, che lo segnala.

Info sistema installa, chiede il riavvio, annulla e torna alla versione
precedente; dal terminale c'è `sysupdate`. Restano da fare:

- l'immagine delta, per scaricare solo le differenze;
- i file di sistema di `sys:` (`rootfs`) dentro lo slot (oggi si aggiornano
  le app e il kernel con i driver, non i file come sfondi e font);
- gli snapshot del file system, che richiedono il copy-on-write in JustFS.

**Installare accanto a Windows** (fatto, da provare su un PC vero).
`install-system <disco> --alongside <codice>` installa justOS nello
spazio libero di un disco GPT senza cancellare nulla; provato su Actions
con OVMF e un disco GPT finto «di Windows» (partizione EFI FAT32 vera con
`\EFI\MICROSFT\BOOT\BOOTMGFW.EFI`, una partizione NTFS, spazio libero),
in `scripts/test-install.sh`, fase 7.

1. *Spazio libero.* `install-system list` mostra, per i dischi GPT, lo
   spazio libero più grande; lo si fa in Windows con «Gestione disco →
   Riduci volume». justOS non ridimensiona NTFS: un errore lì costa i file
   dell'utente.
2. *Partizione nuova.* Il volume di sistema si scrive e si verifica nello
   spazio libero prima che una partizione lo nomini; poi una voce JustFS
   (tipo `justOS-JustFS-1`, nome «justOS») nella GPT, prima nella copia
   alla fine del disco poi nella principale, con i CRC32; entrambe si
   controllano prima di toccare qualcosa e si rileggono dopo.
3. *Avvio.* Il loader va in `\EFI\JUSTOS\BOOTX64.EFI` della partizione
   EFI che c'è già, BOOT.CTL e gli slot in `\JUSTOS\` come su un disco
   tutto di justOS (servono circa 50 MB, in cluster consecutivi perché gli
   aggiornamenti scrivono gli slot per settori). Le modifiche alla FAT32
   si preparano in memoria: se non c'è posto non si scrive nulla. Si
   scrivono prima le FAT poi le cartelle; i file di Windows non si toccano.
4. *Voce di avvio.* Il loader UEFI passa al kernel la tabella di sistema
   (BootInfo versione 2); il kernel chiama `GetVariable`/`SetVariable` dei
   servizi runtime con una tabella delle pagine sua che mappa la memoria
   bassa 1:1, e aggiunge `Boot####` «justOS» in fondo a `BootOrder`:
   Windows resta il primo, justOS si sceglie dal menu di avvio del firmware
   (F12/F8/Esc). `efi` elenca le voci, `efi next <voce>` sceglie quella del
   prossimo avvio una volta sola.
5. *Disco giusto all'avvio.* L'MBR protettivo della GPT riceve la firma del
   disco e la tabella di avvio di justOS (il settore di BOOT.CTL, per gli
   aggiornamenti) in byte del codice di avvio, che un firmware UEFI non
   esegue mai: il kernel riconosce il disco e monta `sys:` come sempre.

6. *Installatore grafico.* Sui dischi GPT con abbastanza spazio libero
   (avviato in UEFI), dopo il disco compare «Come installare justOS?»:
   accanto a quello che c'è (consigliato) o su tutto il disco. Accanto,
   la conferma non chiede la casella perché non si cancella niente;
   finita l'installazione `BootNext` fa partire justOS al riavvio.
7. *Tornare a Windows.* Se il firmware ha una voce «Windows», il menu del
   logo ha «Riavvia in Windows» (con `BootNext`, una volta sola).

8. *Da lì su un altro disco.* Un disco accanto a Windows non parte dal
   caricatore BIOS di justOS: l'MBR e lo stage 2 vanno in
   `\JUSTOS\LOADERS.BIN` della partizione EFI, da dove l'installatore li
   prende per installare justOS altrove (provato nella fase 7).

**Permessi.** Fatto (vedi «Identità delle app e sandbox»): quando un'app
apre una cartella fuori dalla sua, il kernel sospende la chiamata e mostra
al centro dell'app «Consentire a Disegno di accedere alla cartella
Immagini?» con Consenti / Solo questa volta / Non consentire; nessun
permesso è dato in anticipo, due no di fila restano; la risposta resta in
`sys:/system/permissions.json`, il servizio `just.permissions` risponde per
fotocamera, microfono, posizione, rete e notifiche, *Impostazioni →
Privacy* elenca per app e per permesso, cambia e revoca; il Negozio mostra
i permessi dichiarati nel manifest di ogni app.

## Ordine consigliato

| Fase | Contenuto | Durata indicativa |
|---|---|---|
| 1 | ✅ IPC a porte, identità delle app, desktop virtuali, schede in File | fatto |
| 2 | ✅ sandbox, permessi, aggiornamenti delle app, trascinamento | fatto |
| 3 | ✅ interprete AML, batteria, temperatura, sospensione | fatto |
| 4 | ✅ aggiornamenti A/B, HiDPI; indice dei file | 2–3 mesi |
| 5 | strato Linux completo (Firefox gira già) | 6–12 mesi |
| 6 | Wi-Fi (RTL8852BE; stazione e interfaccia fatte), Bluetooth HID e audio | 6–9 mesi |
| 7 | accelerazione grafica (virgl, poi hardware vero) | 12 mesi e oltre |

Ognuna è utilizzabile appena finita: niente aspetta l'ultima.
